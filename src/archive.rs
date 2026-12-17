//! Unpacks a module archive (`.tar.gz`/`.tgz` or `.zip`) into an empty staging directory, never
//! writing outside it ("zip slip"):
//!
//! - an entry's path is relative, `/`-separated, without `..`, a drive or a `\`, and every
//!   component is a portable file name ([`crate::paths::component_problem`]: no Windows device
//!   name, no trailing dot or space). `paths::validate_entry` holds a manifest's `entry` to the
//!   same rules, but also refuses `.` and empty components, which an archive's names have
//!   (`./bin/`);
//! - no entry is written through a link or over an existing file (parents are checked one
//!   component at a time, files are created new);
//! - a symlink's target is relative, its `..` components come first (`../../lib/x`, never
//!   `a/../x`) and don't climb above the archive from the link's own directory (Unix only: an
//!   archive with a symlink is refused on Windows). With `..` only as a leading run, and every
//!   parent a real directory, no chain of links can leave: a `..` after a component that is
//!   itself a link (`p -> ..`, then `p/../x`) would climb from where `p` points, not from `p`;
//! - hard links, devices and FIFOs are refused;
//! - modes keep only the exec bits (`0o755` or `0o644`: no setuid, no world-writable files).
//!
//! The archive itself was checked against its signed SHA-256 before it gets here: these rules
//! are the second line, for a release that was built wrong.

use crate::error::{Error, Result};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    TarGz,
    Zip,
}

impl Kind {
    /// The kind `file` is, by its name.
    pub fn of(file: &str) -> Result<Kind> {
        if file.ends_with(".tar.gz") || file.ends_with(".tgz") {
            Ok(Kind::TarGz)
        } else if file.ends_with(".zip") {
            Ok(Kind::Zip)
        } else {
            Err(Error::invalid(format!("{file} is neither a .tar.gz nor a .zip")))
        }
    }
}

fn refuse(name: &str, why: &str) -> Error {
    Error::invalid(format!("the archive's entry {name:?} {why}"))
}

/// The components of entry `name`; empty for the archive's root (`./`).
fn components(name: &str) -> Result<Vec<String>> {
    if name.starts_with('/') {
        return Err(refuse(name, "is absolute"));
    }
    if name.contains('\\') || name.contains(':') {
        return Err(refuse(name, "is not a plain relative path"));
    }
    let mut out = Vec::new();
    for c in name.split('/') {
        match c {
            "" | "." => {}
            ".." => return Err(refuse(name, "leaves the archive")),
            c => {
                if let Some(why) = crate::paths::component_problem(c) {
                    return Err(refuse(name, &format!("has a component that {why}")));
                }
                out.push(c.to_owned());
            }
        }
    }
    Ok(out)
}

/// `dest` joined with `parts`, every directory on the way made (and none of them a link).
fn make_dirs(dest: &Path, parts: &[String], name: &str) -> Result<PathBuf> {
    let mut p = dest.to_path_buf();
    for c in parts {
        p.push(c);
        match fs::symlink_metadata(&p) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Err(refuse(name, "passes through a link or a file")),
            Err(_) => fs::create_dir(&p).map_err(|e| Error::io(p.display(), &e))?,
        }
    }
    Ok(p)
}

fn write_file(dest: &Path, parts: &[String], name: &str, data: &mut dyn Read, mode: u32) -> Result<()> {
    let (file, dirs) = parts
        .split_last()
        .ok_or_else(|| refuse(name, "is a file without a name"))?;
    let path = make_dirs(dest, dirs, name)?.join(file);
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| refuse(name, &format!("can't be written: {e}")))?;
    std::io::copy(data, &mut f).map_err(|e| refuse(name, &format!("can't be read: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
        fs::set_permissions(&path, fs::Permissions::from_mode(mode))
            .map_err(|e| Error::io(path.display(), &e))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

/// Checks that `target`, resolved from the directory of the link at `parts`, stays inside:
/// relative, its `..` a leading run no longer than the link's depth.
fn check_link(parts: &[String], target: &str, name: &str) -> Result<()> {
    let outside = || refuse(name, &format!("links to {target:?}, outside the archive"));
    if target.is_empty() || target.starts_with('/') || target.contains('\\') || target.contains(':') {
        return Err(outside());
    }
    let mut depth = parts.len().saturating_sub(1);
    let mut descended = false;
    for c in target.split('/') {
        match c {
            "" | "." => {}
            ".." if descended => {
                return Err(refuse(
                    name,
                    &format!("links to {target:?}, which climbs back after descending"),
                ));
            }
            ".." if depth == 0 => return Err(outside()),
            ".." => depth -= 1,
            _ => descended = true,
        }
    }
    Ok(())
}

fn write_link(dest: &Path, parts: &[String], name: &str, target: &str) -> Result<()> {
    check_link(parts, target, name)?;
    let (link, dirs) = parts
        .split_last()
        .ok_or_else(|| refuse(name, "is a link without a name"))?;
    let path = make_dirs(dest, dirs, name)?.join(link);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, &path).map_err(|e| refuse(name, &format!("can't be created: {e}")))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Err(refuse(name, "is a symlink, which Windows installs don't support"))
    }
}

/// Unpacks `archive` into the empty directory `dest`.
pub fn extract(archive: &Path, kind: Kind, dest: &Path) -> Result<()> {
    let file = fs::File::open(archive).map_err(|e| Error::io(archive.display(), &e))?;
    match kind {
        Kind::TarGz => extract_tar(file, dest),
        Kind::Zip => extract_zip(file, dest),
    }
}

fn extract_tar(file: fs::File, dest: &Path) -> Result<()> {
    use tar::EntryType;
    let broken = |e: std::io::Error| Error::invalid(format!("the archive is broken: {e}"));
    let mut a = tar::Archive::new(flate2::read::GzDecoder::new(file));
    for entry in a.entries().map_err(broken)? {
        let mut entry = entry.map_err(broken)?;
        let name = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let kind = entry.header().entry_type();
        if matches!(
            kind,
            EntryType::XGlobalHeader | EntryType::XHeader | EntryType::GNULongName | EntryType::GNULongLink
        ) {
            continue;
        }
        let parts = components(&name)?;
        match kind {
            EntryType::Directory => {
                make_dirs(dest, &parts, &name)?;
            }
            EntryType::Regular | EntryType::Continuous => {
                let mode = entry.header().mode().unwrap_or(0o644);
                write_file(dest, &parts, &name, &mut entry, mode)?;
            }
            EntryType::Symlink => {
                let target = entry
                    .link_name_bytes()
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default();
                write_link(dest, &parts, &name, &target)?;
            }
            EntryType::Link => return Err(refuse(&name, "is a hard link")),
            _ => return Err(refuse(&name, "is not a file, a directory or a symlink")),
        }
    }
    Ok(())
}

fn extract_zip(file: fs::File, dest: &Path) -> Result<()> {
    let broken = |e: zip::result::ZipError| Error::invalid(format!("the archive is broken: {e}"));
    let mut z = zip::ZipArchive::new(file).map_err(broken)?;
    for i in 0..z.len() {
        let mut f = z.by_index(i).map_err(broken)?;
        let name = String::from_utf8_lossy(f.name_raw()).into_owned();
        let parts = components(&name)?;
        if f.is_symlink() {
            let mut target = String::new();
            f.read_to_string(&mut target)
                .map_err(|e| refuse(&name, &e.to_string()))?;
            write_link(dest, &parts, &name, &target)?;
        } else if f.is_dir() {
            make_dirs(dest, &parts, &name)?;
        } else if f.is_file() {
            let mode = f.unix_mode().unwrap_or(0o644);
            write_file(dest, &parts, &name, &mut f, mode)?;
        } else {
            return Err(refuse(&name, "is not a file, a directory or a symlink"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{Entry, tar_gz, zip_file};

    fn unpack(kind: Kind, bytes: &[u8]) -> (tempfile::TempDir, Result<()>) {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        fs::write(&a, bytes).unwrap();
        let out = d.path().join("x");
        fs::create_dir(&out).unwrap();
        let r = extract(&a, kind, &out);
        (d, r)
    }

    fn good() -> Vec<Entry> {
        vec![
            Entry::Dir("./"),
            Entry::Dir("bin/"),
            Entry::File("bin/propel-dev", b"#!/bin/sh\necho dev\n", 0o4777),
            Entry::File("lib/propel-dev.jar", b"jar", 0o666),
            Entry::File("./runtime/release", b"JAVA_VERSION=21", 0o644),
        ]
    }

    #[test]
    fn kinds() {
        assert_eq!(Kind::of("a.tar.gz").unwrap(), Kind::TarGz);
        assert_eq!(Kind::of("a.tgz").unwrap(), Kind::TarGz);
        assert_eq!(Kind::of("a.zip").unwrap(), Kind::Zip);
        assert!(Kind::of("a.rar").is_err());
    }

    #[test]
    fn unpacks_tar_and_zip() {
        for (kind, bytes) in [(Kind::TarGz, tar_gz(&good())), (Kind::Zip, zip_file(&good()))] {
            let (d, r) = unpack(kind, &bytes);
            r.unwrap();
            let x = d.path().join("x");
            assert_eq!(
                fs::read(x.join("bin/propel-dev")).unwrap(),
                b"#!/bin/sh\necho dev\n"
            );
            assert_eq!(fs::read(x.join("lib/propel-dev.jar")).unwrap(), b"jar");
            assert!(x.join("runtime/release").is_file());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = |p: &str| fs::metadata(x.join(p)).unwrap().permissions().mode() & 0o7777;
                assert_eq!(mode("bin/propel-dev"), 0o755, "{kind:?}");
                assert_eq!(mode("lib/propel-dev.jar"), 0o644, "{kind:?}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn keeps_links_inside() {
        let entries = vec![
            Entry::File("lib/real", b"x", 0o644),
            Entry::Symlink("bin/alias", "../lib/real"),
            Entry::Symlink("here", "lib/./real"),
            Entry::Symlink("a/b/up", "../../lib/real"),
            Entry::Symlink("a/b/root", "./../.."),
        ];
        for (kind, bytes) in [(Kind::TarGz, tar_gz(&entries)), (Kind::Zip, zip_file(&entries))] {
            let (d, r) = unpack(kind, &bytes);
            r.unwrap();
            assert_eq!(fs::read(d.path().join("x/bin/alias")).unwrap(), b"x");
            assert_eq!(fs::read(d.path().join("x/here")).unwrap(), b"x");
            assert_eq!(fs::read(d.path().join("x/a/b/up")).unwrap(), b"x");
            assert_eq!(fs::read(d.path().join("x/a/b/root/lib/real")).unwrap(), b"x");
        }
    }

    #[test]
    fn refuses_slips() {
        let cases: Vec<(Vec<Entry>, &str)> = vec![
            (vec![Entry::File("../evil", b"x", 0o644)], "leaves the archive"),
            (
                vec![Entry::File("a/../../evil", b"x", 0o644)],
                "leaves the archive",
            ),
            (vec![Entry::File("/etc/evil", b"x", 0o644)], "is absolute"),
            (
                vec![Entry::File("a\\..\\evil", b"x", 0o644)],
                "not a plain relative path",
            ),
            (
                vec![Entry::File("C:/evil", b"x", 0o644)],
                "not a plain relative path",
            ),
            (vec![Entry::Symlink("up", "../outside")], "outside the archive"),
            (vec![Entry::Symlink("abs", "/etc/passwd")], "outside the archive"),
            (
                vec![Entry::Symlink("a/b/deep", "../../../x")],
                "outside the archive",
            ),
            (vec![Entry::Symlink("empty", "")], "outside the archive"),
            // A chain: `a/p` is the archive's root, so `a/p/..` is its parent.
            (
                vec![
                    Entry::Dir("a/"),
                    Entry::Symlink("a/p", ".."),
                    Entry::Symlink("esc", "a/p/../SECRET"),
                ],
                if cfg!(unix) { "climbs back" } else { "Windows" },
            ),
            (
                vec![
                    Entry::Dir("a/"),
                    Entry::Symlink("a/p", ".."),
                    Entry::Symlink("bin/run", "../a/p/../SECRET"),
                ],
                if cfg!(unix) { "climbs back" } else { "Windows" },
            ),
            (vec![Entry::Symlink("x", "lib/../real")], "climbs back"),
            (vec![Entry::File("bin/NUL", b"x", 0o644)], "device name"),
            (vec![Entry::File("bin/x.", b"x", 0o644)], "dot or a space"),
            // A link to a directory, then a file through it.
            (
                vec![Entry::Symlink("lnk", "."), Entry::File("lnk/x", b"x", 0o644)],
                if cfg!(unix) {
                    "passes through a link"
                } else {
                    "Windows"
                },
            ),
            // The same file twice.
            (
                vec![Entry::File("dup", b"1", 0o644), Entry::File("dup", b"2", 0o644)],
                "can't be written",
            ),
            (
                vec![Entry::File("f", b"1", 0o644), Entry::File("f/x", b"2", 0o644)],
                "passes through",
            ),
        ];
        for (entries, why) in cases {
            let mut kinds = vec![(Kind::TarGz, tar_gz(&entries))];
            // A zip can't even hold the same name twice.
            if why != "can't be written" {
                kinds.push((Kind::Zip, zip_file(&entries)));
            }
            for (kind, bytes) in kinds {
                let (d, r) = unpack(kind, &bytes);
                let e = r.expect_err(why);
                assert_eq!(e.code, "invalid_argument");
                assert!(e.message.contains(why), "{kind:?} {why}: {}", e.message);
                assert!(!d.path().join("evil").exists());
            }
        }
    }

    #[test]
    fn refuses_hard_links_and_devices() {
        let (_d, r) = unpack(Kind::TarGz, &tar_gz(&[Entry::Hardlink("h", "x")]));
        assert!(r.unwrap_err().message.contains("hard link"));
        let (_d, r) = unpack(Kind::TarGz, &tar_gz(&[Entry::Fifo("p")]));
        assert!(r.unwrap_err().message.contains("not a file"));
    }

    #[test]
    fn refuses_broken_archives() {
        let (_d, r) = unpack(Kind::TarGz, b"not gzip");
        assert!(r.unwrap_err().message.contains("broken"));
        let (_d, r) = unpack(Kind::Zip, b"not zip");
        assert!(r.unwrap_err().message.contains("broken"));
        let d = tempfile::tempdir().unwrap();
        assert!(extract(&d.path().join("missing"), Kind::Zip, d.path()).is_err());
        // A file entry naming only the root.
        assert!(write_file(d.path(), &[], "./", &mut &b""[..], 0).is_err());
        assert!(write_link(d.path(), &[], "./", "x").is_err());
    }
}
