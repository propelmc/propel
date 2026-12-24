//! The Linux VM, made with Lima, that runtimes before 0.4 ran in on macOS. Later ones neither use nor remove
//! it, and what is in it is nowhere else. While it is there, `install`, `update` and `uninstall --all` say
//! so. They look for it themselves: the `propel` that brought the later runtime may have been one that said
//! nothing. The commands that stop it and delete it are the runtime's to say (its `doctor`).

use crate::ctx::{Ctx, Os};
use crate::state::Installed;
use semver::Version;
use std::path::PathBuf;

/// What to do with it.
pub const DOCS: &str =
    "https://github.com/propelmc/engine/blob/main/docs/developing.md#the-lima-vm-of-earlier-versions";

/// Whether the runtime `version` runs in it on `os`.
pub fn runs(os: Os, version: &str) -> bool {
    os == Os::Macos && Version::parse(version).is_ok_and(|v| (v.major, v.minor) < (0, 4))
}

/// The one in `<root>`, and whether `state`'s runtime still runs in it.
fn find(ctx: &Ctx, state: &Installed) -> Option<(PathBuf, bool)> {
    let os = ctx.platform.os;
    let vm = ctx.root.lima().join("propel-vm");
    let used = state.engine.as_ref().is_some_and(|e| runs(os, &e.active));
    (os == Os::Macos && vm.is_dir()).then_some((vm, used))
}

/// What there is to say of it before `state`'s runtime is removed, whose uninstall deletes it.
pub fn goes(ctx: &Ctx, state: &Installed) -> Option<String> {
    let (vm, _) = find(ctx, state).filter(|(_, used)| *used)?;
    Some(format!(
        "The Linux VM in {} goes with the runtime, and the worlds in its volumes are nowhere else. To save one first: {DOCS}",
        vm.display()
    ))
}

/// What there is to say of it, unless `state`'s runtime still runs in it.
pub fn left(ctx: &Ctx, state: &Installed) -> Option<String> {
    let (vm, _) = find(ctx, state).filter(|(_, used)| !used)?;
    Some(format!(
        "The Linux VM of earlier versions is still in {}. Propel doesn't use it any more, but servers may still run in it, and its worlds and snapshots are nowhere else. To stop it, save a world or delete it: {DOCS}",
        vm.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{TestEnv, installed};

    #[test]
    fn runtimes_before_0_4_ran_in_it() {
        for (version, vm) in [
            ("0.2.0", true),
            ("0.3.1", true),
            ("0.4.0-rc.1", false),
            ("0.4.0", false),
            ("1.0.0", false),
            ("dev", false),
        ] {
            assert_eq!(runs(Os::Macos, version), vm, "{version}");
            assert!(!runs(Os::Linux, version) && !runs(Os::Windows, version));
        }
    }

    #[test]
    fn it_is_said_once_nothing_uses_it() {
        for (os, runtime, said) in [
            (Os::Macos, Some("0.4.0"), true),
            (Os::Macos, None, true),
            (Os::Macos, Some("0.3.1"), false),
            (Os::Linux, Some("0.4.0"), false),
        ] {
            let t = TestEnv::new().with_os(os);
            let (ctx, state) = (t.ctx(), installed(runtime, &[]));
            assert_eq!((left(&ctx, &state), goes(&ctx, &state)), (None, None));
            let vm = ctx.root.lima().join("propel-vm");
            std::fs::create_dir_all(&vm).unwrap();
            let l = left(&ctx, &state);
            assert_eq!(l.is_some(), said, "{os:?} {runtime:?}");
            // The one that a runtime uses goes with that: said before.
            let g = goes(&ctx, &state);
            assert_eq!(g.is_some(), runtime == Some("0.3.1"), "{os:?} {runtime:?}");
            assert!(g.is_none_or(|g| g.contains(&vm.display().to_string()) && g.ends_with(DOCS)));
            // What deletes it is only there where all is said of it.
            if let Some(l) = l {
                assert!(l.contains(&vm.display().to_string()) && l.ends_with(DOCS), "{l}");
                assert!(!l.contains("limactl"), "{l}");
            }
        }
    }
}
