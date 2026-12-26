//! Test fixtures: a local HTTP release server ([`Server`]), a real minisign key pair
//! ([`Keys`]), tar.gz and zip archives (malicious ones too, [`Entry`]), a scripted process
//! runner ([`FakeRunner`]), scripted answers ([`ScriptedPrompt`]), and [`TestEnv`], which ties
//! them to a temp `<root>` and runs `propel` in-process: a module it hands over to is recorded
//! ([`Handoff`]), never `exec`ed over the test harness, and its sysroot is this user's own
//! ([`Ctx::system_uid`]).

use crate::ctx::{Ctx, Env, Os, Platform};
use crate::paths::Root;
use crate::process::{Cmd, Output, Runner};
use crate::ui::{Prompt, Sink};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub fn sha256(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

// ---- HTTP ----------------------------------------------------------------------------------

#[derive(Clone)]
enum Route {
    Body(Vec<u8>),
    Redirect(String),
    Status(u16),
    Truncated(u64, Vec<u8>),
}

/// A local HTTP server with fixed routes; every other path is 404. Dropping it closes its port.
pub struct Server {
    base: String,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    log: Arc<Mutex<Vec<String>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        // Wakes the accept loop, which sees `stop` and drops the listener.
        let _ = TcpStream::connect(self.base.trim_start_matches("http://"));
    }
}

impl Server {
    pub fn start() -> Server {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::default();
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let stop: Arc<std::sync::atomic::AtomicBool> = Arc::default();
        let (r, g, b, st) = (routes.clone(), log.clone(), base.clone(), stop.clone());
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                if st.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                let (r, g, b) = (r.clone(), g.clone(), b.clone());
                std::thread::spawn(move || serve(s, &r, &g, &b));
            }
        });
        Server {
            base,
            routes,
            log,
            stop,
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn route(&self, path: &str, r: Route) {
        self.routes.lock().unwrap().insert(path.to_owned(), r);
    }

    pub fn put(&self, path: &str, body: Vec<u8>) {
        self.route(path, Route::Body(body));
    }

    pub fn redirect(&self, from: &str, to: &str) {
        self.route(from, Route::Redirect(to.to_owned()));
    }

    pub fn status(&self, path: &str, code: u16) {
        self.route(path, Route::Status(code));
    }

    pub fn remove(&self, path: &str) {
        self.routes.lock().unwrap().remove(path);
    }

    /// Promises `len` bytes and sends `body` (shorter).
    pub fn truncated(&self, path: &str, len: u64, body: Vec<u8>) {
        self.route(path, Route::Truncated(len, body));
    }

    pub fn requests(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    /// `asset` of release `v<version>` of `repo`.
    pub fn publish(&self, repo: &str, version: &str, asset: &str, body: Vec<u8>) {
        self.put(&format!("/{repo}/releases/download/v{version}/{asset}"), body);
    }

    /// Makes `v<version>` the latest release of `repo` for `assets` (a redirect, as GitHub's).
    pub fn latest(&self, repo: &str, version: &str, assets: &[&str]) {
        for a in assets {
            self.redirect(
                &format!("/{repo}/releases/latest/download/{a}"),
                &format!("/{repo}/releases/download/v{version}/{a}"),
            );
        }
    }

    /// A signed manifest `asset` in release `version`, the latest one when `latest`; its trusted
    /// comment is `<product> v<version> <asset>`, as the release workflows sign it (the product
    /// is the repository's name: `propel-dev`, `propel-box`, `propel`, but `propel-engine` for
    /// `propelmc/engine`).
    pub fn publish_signed(
        &self,
        keys: &Keys,
        repo: &str,
        version: &str,
        asset: &str,
        body: Vec<u8>,
        latest: bool,
    ) {
        let name = repo.rsplit_once('/').map_or(repo, |(_, n)| n);
        let product = if name == "engine" { "propel-engine" } else { name };
        let sig = keys.sign_as(&body, &format!("{product} v{version} {asset}"));
        self.publish(repo, version, asset, body);
        self.publish(repo, version, &format!("{asset}.minisig"), sig.into_bytes());
        if latest {
            self.latest(repo, version, &[asset, &format!("{asset}.minisig")]);
        }
    }
}

fn serve(s: TcpStream, routes: &Mutex<HashMap<String, Route>>, log: &Mutex<Vec<String>>, base: &str) {
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut line = String::new();
    if r.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
            break;
        }
    }
    log.lock().unwrap().push(path.clone());
    let route = routes.lock().unwrap().get(&path).cloned();
    let mut s = s;
    let head = |code: u16, extra: &str, len: u64| {
        format!("HTTP/1.1 {code} X\r\nContent-Length: {len}\r\nConnection: close\r\n{extra}\r\n")
    };
    let _ = match route {
        Some(Route::Body(b)) => s
            .write_all(head(200, "", b.len() as u64).as_bytes())
            .and_then(|()| s.write_all(&b)),
        Some(Route::Redirect(to)) => {
            s.write_all(head(302, &format!("Location: {base}{to}\r\n"), 0).as_bytes())
        }
        Some(Route::Status(c)) => s.write_all(head(c, "", 0).as_bytes()),
        Some(Route::Truncated(len, b)) => s
            .write_all(head(200, "", len).as_bytes())
            .and_then(|()| s.write_all(&b)),
        None => s.write_all(head(404, "", 0).as_bytes()),
    };
    let _ = s.flush();
}

// ---- minisign ------------------------------------------------------------------------------

/// A minisign key pair (no password).
pub struct Keys {
    sk: minisign::SecretKey,
    pk: minisign::PublicKey,
    /// The public key as a `minisign.pub` file.
    pub public: String,
}

impl Keys {
    pub fn generate() -> Keys {
        let kp = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
        let public = kp.pk.to_box().unwrap().into_string();
        Keys {
            sk: kp.sk,
            pk: kp.pk,
            public,
        }
    }

    /// A prehashed signature of `body`, as `minisign -S` makes.
    pub fn sign(&self, body: &[u8]) -> String {
        self.sign_as(body, "test signature")
    }

    /// A prehashed signature of `body` with the trusted comment `trusted` (`minisign -t`).
    pub fn sign_as(&self, body: &[u8], trusted: &str) -> String {
        minisign::sign(Some(&self.pk), &self.sk, body, Some(trusted), Some("test"))
            .unwrap()
            .into_string()
    }

    /// A legacy (not prehashed) signature, which `propel` refuses: the same signature lines
    /// with the algorithm marked `Ed` instead of `ED`.
    pub fn sign_legacy(&self, body: &[u8]) -> String {
        use base64::Engine as _;
        let s = self.sign(body);
        let mut lines: Vec<String> = s.lines().map(str::to_owned).collect();
        let mut raw = base64::engine::general_purpose::STANDARD
            .decode(&lines[1])
            .unwrap();
        raw[1] = b'd';
        lines[1] = base64::engine::general_purpose::STANDARD.encode(raw);
        lines.join("\n") + "\n"
    }
}

// ---- archives ------------------------------------------------------------------------------

/// An archive entry; names are written verbatim (`../x` included).
#[derive(Debug, Clone, Copy)]
pub enum Entry {
    Dir(&'static str),
    File(&'static str, &'static [u8], u32),
    Symlink(&'static str, &'static str),
    Hardlink(&'static str, &'static str),
    Fifo(&'static str),
}

fn raw_header(name: &str, kind: tar::EntryType, size: u64, mode: u32, link: &str) -> tar::Header {
    let mut h = tar::Header::new_old();
    {
        let old = h.as_old_mut();
        old.name[..name.len()].copy_from_slice(name.as_bytes());
        old.linkname[..link.len()].copy_from_slice(link.as_bytes());
    }
    h.set_entry_type(kind);
    h.set_size(size);
    h.set_mode(mode);
    h.set_cksum();
    h
}

pub fn tar_gz(entries: &[Entry]) -> Vec<u8> {
    use tar::EntryType as T;
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut b = tar::Builder::new(gz);
    for e in entries {
        let (h, data): (tar::Header, &[u8]) = match *e {
            Entry::Dir(n) => (raw_header(n, T::Directory, 0, 0o755, ""), b""),
            Entry::File(n, d, m) => (raw_header(n, T::Regular, d.len() as u64, m, ""), d),
            Entry::Symlink(n, t) => (raw_header(n, T::Symlink, 0, 0o777, t), b""),
            Entry::Hardlink(n, t) => (raw_header(n, T::Link, 0, 0o644, t), b""),
            Entry::Fifo(n) => (raw_header(n, T::Fifo, 0, 0o644, ""), b""),
        };
        b.append(&h, data).unwrap();
    }
    b.into_inner().unwrap().finish().unwrap()
}

pub fn zip_file(entries: &[Entry]) -> Vec<u8> {
    use zip::write::SimpleFileOptions;
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for e in entries {
        match *e {
            Entry::Dir(n) => z.add_directory(n, opts).unwrap(),
            Entry::File(n, d, m) => {
                z.start_file(n, opts.unix_permissions(m)).unwrap();
                z.write_all(d).unwrap();
            }
            Entry::Symlink(n, t) => z.add_symlink(n, t, opts).unwrap(),
            Entry::Hardlink(..) | Entry::Fifo(..) => panic!("zip has no {e:?}"),
        }
    }
    z.finish().unwrap().into_inner()
}

// ---- processes -----------------------------------------------------------------------------

type Pred = Box<dyn Fn(&Cmd) -> bool + Send + Sync>;
type Resp = Box<dyn Fn(&Cmd) -> Output + Send + Sync>;

/// Scripted processes: the latest matching rule answers; anything unscripted exits 127.
#[derive(Default)]
pub struct FakeRunner {
    rules: Mutex<Vec<(Pred, Resp)>>,
    calls: Mutex<Vec<Cmd>>,
    spawn_fail: Mutex<Vec<PathBuf>>,
}

/// `cmd`'s arguments to the engine: past `sudo <engine>` when run through sudo.
pub fn engine_args(cmd: &Cmd) -> Vec<String> {
    let args: Vec<String> = cmd
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if is_sudo(cmd) {
        args.iter().skip_while(|a| *a == "--").skip(1).cloned().collect()
    } else {
        args
    }
}

pub fn is_sudo(cmd: &Cmd) -> bool {
    cmd.program.file_stem().is_some_and(|s| s == "sudo")
}

/// The engine binary `cmd` runs.
pub fn engine_path(cmd: &Cmd) -> PathBuf {
    if is_sudo(cmd) {
        PathBuf::from(cmd.args.iter().find(|a| *a != "--").expect("sudo runs a program"))
    } else {
        cmd.program.clone()
    }
}

impl FakeRunner {
    pub fn on(
        &self,
        pred: impl Fn(&Cmd) -> bool + Send + Sync + 'static,
        resp: impl Fn(&Cmd) -> Output + Send + Sync + 'static,
    ) {
        self.rules.lock().unwrap().push((Box::new(pred), Box::new(resp)));
    }

    /// Answers the engine subcommand `sub` (whatever binary runs it).
    pub fn on_engine(&self, sub: &'static str, resp: impl Fn(&Cmd) -> Output + Send + Sync + 'static) {
        self.on(
            move |c| {
                let a = engine_args(c);
                a.first().is_some_and(|f| f == sub) && engine_path(c).file_stem().is_some_and(|s| s != "sudo")
            },
            resp,
        );
    }

    pub fn calls(&self) -> Vec<Cmd> {
        self.calls.lock().unwrap().clone()
    }

    /// The engine subcommands run so far (`setup`, `version`, …), with `sudo` marked.
    pub fn engine_calls(&self) -> Vec<String> {
        self.calls()
            .iter()
            .map(|c| {
                let a = engine_args(c).join(" ");
                if is_sudo(c) { format!("sudo {a}") } else { a }
            })
            .collect()
    }

    pub fn fail_spawn(&self, program: &str) {
        self.spawn_fail.lock().unwrap().push(PathBuf::from(program));
    }
}

impl Runner for Arc<FakeRunner> {
    fn run(&self, cmd: &Cmd, progress: &mut dyn FnMut(&str)) -> std::io::Result<Output> {
        self.calls.lock().unwrap().push(cmd.clone());
        if self.spawn_fail.lock().unwrap().contains(&cmd.program) {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no such file"));
        }
        let rules = self.rules.lock().unwrap();
        let o = rules.iter().rev().find(|(p, _)| p(cmd)).map_or_else(
            || Output::failed(127, format!("not scripted: {}", cmd.display())),
            |(_, r)| r(cmd),
        );
        drop(rules);
        for l in String::from_utf8_lossy(&o.stderr).lines() {
            progress(l);
        }
        Ok(o)
    }
}

/// Scripted answers, in order; `None` (or none left) means the question can't be asked.
#[derive(Default)]
pub struct ScriptedPrompt {
    answers: Mutex<VecDeque<Option<bool>>>,
    asked: Mutex<Vec<String>>,
}

impl ScriptedPrompt {
    pub fn answer(&self, a: Option<bool>) {
        self.answers.lock().unwrap().push_back(a);
    }

    pub fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl Prompt for Arc<ScriptedPrompt> {
    fn confirm(&self, question: &str, _default: bool) -> Option<bool> {
        self.asked.lock().unwrap().push(question.to_owned());
        self.answers.lock().unwrap().pop_front().flatten()
    }
}

// ---- the environment -----------------------------------------------------------------------

/// What `propel` printed and returned.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub code: u8,
    pub out: String,
    pub err: String,
}

impl Outcome {
    /// The answer with `--json`: one object, on one line.
    pub fn json(&self) -> serde_json::Value {
        assert_eq!(self.out.matches('\n').count(), 1, "{self:?}");
        serde_json::from_str(self.out.trim()).unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {self:?}"))
    }

    /// The error body: stderr's last line (`--json` progress lines come before it).
    pub fn err_json(&self) -> serde_json::Value {
        let last = self.err.trim().lines().last().unwrap_or("");
        serde_json::from_str(last).unwrap_or_else(|e| panic!("stderr is not JSON ({e}): {self:?}"))
    }
}

/// A module handoff an in-process run made instead of `exec`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handoff {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// Every variable it sets (`Some`) or removes (`None`).
    pub env: Vec<(OsString, Option<OsString>)>,
}

/// What an in-process run's `exec` returns: it "fails", so `run` comes back.
pub const EXEC_RECORDED: &str = "exec recorded by the test";

pub struct TestEnv {
    pub dir: tempfile::TempDir,
    pub runner: Arc<FakeRunner>,
    pub handoffs: Arc<Mutex<Vec<Handoff>>>,
    pub prompt: Arc<ScriptedPrompt>,
    pub server: Server,
    pub keys: Keys,
    pub platform: Platform,
    pub env: Env,
    pub euid: Option<u32>,
    pub interactive: bool,
    pub tty: bool,
    pub ci: bool,
    pub version: String,
}

impl Default for TestEnv {
    fn default() -> TestEnv {
        TestEnv::new()
    }
}

impl TestEnv {
    /// Linux x86_64, not root, an empty `PATH` directory of its own, a release server.
    pub fn new() -> TestEnv {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("path")).unwrap();
        std::fs::create_dir_all(dir.path().join("sys")).unwrap();
        let env = Env::from_pairs([
            ("PATH", dir.path().join("path").into_os_string()),
            ("HOME", dir.path().join("home").into_os_string()),
        ]);
        TestEnv {
            runner: Arc::default(),
            prompt: Arc::default(),
            server: Server::start(),
            keys: Keys::generate(),
            platform: Platform {
                os: Os::Linux,
                arch: "x86_64".into(),
            },
            env,
            euid: Some(1000),
            interactive: false,
            tty: false,
            ci: false,
            version: "0.1.0".into(),
            handoffs: Arc::default(),
            dir,
        }
    }

    pub fn with_os(mut self, os: Os) -> TestEnv {
        self.platform = Platform {
            os,
            arch: if os == Os::Macos { "aarch64" } else { "x86_64" }.into(),
        };
        self
    }

    pub fn root(&self) -> Root {
        Root::new(self.dir.path().join("root"))
    }

    pub fn sysroot(&self) -> PathBuf {
        self.dir.path().join("sys")
    }

    /// `HOME`.
    pub fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    pub fn path_dir(&self) -> PathBuf {
        self.dir.path().join("path")
    }

    /// An executable `name` in the `PATH` directory (empty script).
    pub fn fake_tool(&self, name: &str) -> PathBuf {
        let n = if self.platform.os == Os::Windows {
            format!("{name}.exe")
        } else {
            name.to_owned()
        };
        let p = self.path_dir().join(n);
        write_exe(&p, "#!/bin/sh\nexit 0\n");
        p
    }

    pub fn ctx(&self) -> Ctx {
        Ctx {
            platform: self.platform.clone(),
            env: self.env.clone(),
            root: self.root(),
            exe: Some(self.root().bin().join(self.platform.exe("propel"))),
            euid: self.euid,
            releases: self.server.url(""),
            pubkey: self.keys.public.clone(),
            sysroot: self.sysroot(),
            system_uid: this_uid(),
            version: self.version.clone(),
            color: false,
            color_err: false,
            tty: self.tty,
            interactive: self.interactive,
            ci: self.ci,
            module_timeout: Duration::from_secs(10),
            runner: Box::new(self.runner.clone()),
            prompt: Box::new(self.prompt.clone()),
            exec: {
                let handoffs = self.handoffs.clone();
                Box::new(move |c| {
                    handoffs.lock().unwrap().push(Handoff {
                        program: PathBuf::from(c.get_program()),
                        args: c.get_args().map(OsString::from).collect(),
                        env: c
                            .get_envs()
                            .map(|(k, v)| (k.to_owned(), v.map(OsString::from)))
                            .collect(),
                    });
                    std::io::Error::other(EXEC_RECORDED)
                })
            },
        }
    }

    /// The module handoffs in-process runs made.
    pub fn handoffs(&self) -> Vec<Handoff> {
        self.handoffs.lock().unwrap().clone()
    }

    /// Runs `propel args...` in-process.
    pub fn run(&self, args: &[&str]) -> Outcome {
        let out = Arc::new(Mutex::new(Vec::new()));
        let err = Arc::new(Mutex::new(Vec::new()));
        let (o, e): (Sink, Sink) = (out.clone(), err.clone());
        let argv: Vec<OsString> = std::iter::once("propel")
            .chain(args.iter().copied())
            .map(OsString::from)
            .collect();
        let code = crate::run(&self.ctx(), argv, &o, &e);
        let text = |b: &Arc<Mutex<Vec<u8>>>| String::from_utf8(b.lock().unwrap().clone()).unwrap();
        Outcome {
            code,
            out: text(&out),
            err: text(&err),
        }
    }

    pub fn state(&self) -> crate::state::Installed {
        crate::state::load(&self.root()).unwrap()
    }

    pub fn save_state(&self, s: &crate::state::Installed) {
        crate::state::save(&self.root(), s, &self.version).unwrap();
    }

    // ---- releases ----

    /// Publishes engine `version` (API `api`) for every target; its binaries' content names it.
    pub fn publish_engine(&self, version: &str, api: u32, latest: bool) {
        let bin = format!("#!/bin/sh\necho engine {version}\n").into_bytes();
        let targets: serde_json::Map<String, serde_json::Value> = ENGINE_TARGETS
            .iter()
            .map(|t| {
                let file = if t.contains("windows") {
                    format!("propel-engine-{t}.exe")
                } else {
                    format!("propel-engine-{t}")
                };
                self.server
                    .publish(crate::manifest::ENGINE_REPO, version, &file, bin.clone());
                (
                    (*t).to_owned(),
                    serde_json::json!({ "file": file, "sha256": sha256(&bin) }),
                )
            })
            .collect();
        let m = serde_json::json!({
            "schema_version": 1, "version": version, "build_id": format!("build-{version}"),
            "api": api, "targets": targets,
        });
        self.server.publish_signed(
            &self.keys,
            crate::manifest::ENGINE_REPO,
            version,
            "engine.json",
            serde_json::to_vec(&m).unwrap(),
            latest,
        );
    }

    /// Publishes module `name` `version` needing engine `(api, min)`, a `.tar.gz` for Unix
    /// targets and a `.zip` with a `.cmd` entry for Windows.
    pub fn publish_module(&self, name: &str, version: &str, api: u32, min: &str, latest: bool) {
        let repo = crate::manifest::known(name).unwrap().repo;
        let entry: &'static str = Box::leak(format!("bin/propel-{name}").into_boxed_str());
        let cmd_entry: &'static str = Box::leak(format!("bin/propel-{name}.cmd").into_boxed_str());
        let script: &'static [u8] = Box::leak(
            format!("#!/bin/sh\necho {name} {version} \"$@\"\n")
                .into_bytes()
                .into_boxed_slice(),
        );
        let tgz = tar_gz(&[
            Entry::File(entry, script, 0o755),
            Entry::File("lib/app.jar", b"jar", 0o644),
        ]);
        let zip = zip_file(&[Entry::File(cmd_entry, b"@echo off\r\necho dev\r\n", 0o755)]);
        let mut targets = serde_json::Map::new();
        for t in MODULE_TARGETS {
            let (file, bytes, entry) = if t.contains("windows") {
                (format!("propel-{name}-{version}-{t}.zip"), &zip, Some(cmd_entry))
            } else {
                (format!("propel-{name}-{version}-{t}.tar.gz"), &tgz, None)
            };
            self.server.publish(repo, version, &file, bytes.clone());
            let mut v = serde_json::json!({ "file": file, "sha256": sha256(bytes) });
            if let Some(e) = entry {
                v["entry"] = e.into();
            }
            targets.insert((*t).to_owned(), v);
        }
        let m = serde_json::json!({
            "schema_version": 1, "name": name, "version": version,
            "summary": format!("The {name} module"), "entry": entry, "doctor": true,
            "engine": { "api": api, "min": min }, "targets": targets,
        });
        self.server.publish_signed(
            &self.keys,
            repo,
            version,
            "module.json",
            serde_json::to_vec(&m).unwrap(),
            latest,
        );
    }

    /// Publishes front door `version`.
    pub fn publish_cli(&self, version: &str, latest: bool) {
        let bin = format!("propel {version}").into_bytes();
        let targets: serde_json::Map<String, serde_json::Value> = ENGINE_TARGETS
            .iter()
            .map(|t| {
                let file = if t.contains("windows") {
                    format!("propel-{t}.exe")
                } else {
                    format!("propel-{t}")
                };
                self.server
                    .publish(crate::manifest::CLI_REPO, version, &file, bin.clone());
                (
                    (*t).to_owned(),
                    serde_json::json!({ "file": file, "sha256": sha256(&bin) }),
                )
            })
            .collect();
        let m = serde_json::json!({ "schema_version": 1, "version": version, "targets": targets });
        self.server.publish_signed(
            &self.keys,
            crate::manifest::CLI_REPO,
            version,
            "cli.json",
            serde_json::to_vec(&m).unwrap(),
            latest,
        );
    }

    /// Whether the engine runs in a VM, as `vm config` tells.
    pub fn engine_vm(&self, vm: bool) {
        self.runner.on_engine("vm", move |_| vm_config(vm));
    }

    /// An engine that answers every machine-CLI command successfully: `version` reports the
    /// version its directory names, `connect --no-start` an asleep daemon.
    pub fn engine_ok(&self) {
        self.runner.on_engine("version", |c| {
            let v = version_of(&engine_path(c));
            Output::ok(format!(
                r#"{{"version":"{v}","build_id":"build-{v}","api":1,"agent_sha256":"x"}}"#
            ))
        });
        self.runner.on_engine("connect", |c| {
            let v = version_of(&engine_path(c));
            Output::ok(format!(
                r#"{{"api":1,"running":false,"endpoint":"unix:/run/propel/propel.sock","token_file":null,"engine":{{"version":"{v}","build_id":"build-{v}"}},"backend":null,"features":[]}}"#
            ))
        });
        // Those before 0.4 ran in one on macOS.
        self.runner
            .on_engine("vm", |c| vm_config(version_of(&engine_path(c)).as_str() < "0.4"));
        let (os, sysroot) = (self.platform.os, self.sysroot());
        self.runner.on_engine("setup", move |c| {
            // Like the real one: on Linux, a root-owned copy and an enabled socket.
            if os == Os::Linux {
                install_system_engine(&sysroot, &version_of(&engine_path(c)));
            }
            Output {
                code: Some(0),
                stdout: br#"{"schema":"propel.setup/v1","system":{"restart_pending":false}}"#.to_vec(),
                stderr: b"Downloading assets\xe2\x80\xa6\n".to_vec(),
                ..Output::default()
            }
        });
        self.runner.on_engine("uninstall", |_| {
            Output::ok(r#"{"schema":"propel.uninstall/v1","vm":null,"units":[],"removed":[],"purged":[]}"#)
        });
        self.runner.on_engine("doctor", |_| {
            Output::ok(r#"{"schema":"propel.doctor/v1","ok":true,"checks":[{"id":"kvm","title":"KVM","status":"pass","summary":"usable"}]}"#)
        });
        self.runner.on(
            |c| c.program.file_name().is_some_and(|n| n == "sudo") && c.args == ["-v"],
            |_| Output::ok(""),
        );
    }
}

/// What `vm config` answers on an engine that runs in a VM, and on one that doesn't.
fn vm_config(vm: bool) -> Output {
    if vm {
        return Output::ok(r#"{"name":"propel-vm","status":"running"}"#);
    }
    let e = r#"{"error":{"code":"env_unsupported","message":"`propel-engine vm` is Windows only"}}"#;
    Output::failed(8, e)
}

/// An engine's version: its `#version` line, else the directory it is in
/// (`<root>/engine/<version>/propel-engine`).
pub fn version_of(engine: &Path) -> String {
    let text = std::fs::read_to_string(engine).unwrap_or_default();
    if let Some(v) = text.lines().find_map(|l| l.strip_prefix("#version ")) {
        return v.to_owned();
    }
    engine
        .parent()
        .and_then(Path::file_name)
        .map_or_else(|| "0.0.0".to_owned(), |n| n.to_string_lossy().into_owned())
}

pub const ENGINE_TARGETS: [&str; 4] = [
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
];

pub const MODULE_TARGETS: [&str; 4] = [
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
];

/// What Linux setup leaves behind: the system copy (reporting `version`) and the enabled socket.
pub fn install_system_engine(sysroot: &Path, version: &str) -> PathBuf {
    let sys = sysroot.join("usr/local/lib/propel/propel-engine");
    write_exe(&sys, &format!("#!/bin/sh\n#version {version}\n"));
    // Writable by its owner alone, whatever the umask (`Ctx::trusted_system_file`).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&sys, sys.parent().unwrap()] {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let sock = sysroot.join("etc/systemd/system/sockets.target.wants/propel.socket");
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    std::fs::write(&sock, "").unwrap();
    sys
}

/// The uid that owns the files tests create (what a fake sysroot's "root" is).
pub fn this_uid() -> u32 {
    #[cfg(unix)]
    // SAFETY: geteuid has no preconditions and can't fail.
    let uid = unsafe { libc::geteuid() };
    #[cfg(not(unix))]
    let uid = 0;
    uid
}

/// Writes an executable file.
pub fn write_exe(p: &Path, content: &str) {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(p, content).unwrap();
    crate::fsx::make_executable(p).unwrap();
}

/// An installed-module record for `installed.json` fixtures.
pub fn module_state(version: &str, summary: &str) -> crate::state::ModuleState {
    crate::state::ModuleState {
        version: version.to_owned(),
        summary: summary.to_owned(),
        entry: "bin/propel-dev".to_owned(),
        doctor: true,
        engine: crate::state::EngineReq {
            api: 1,
            min: "0.2.0".to_owned(),
            extra: serde_json::Map::new(),
        },
        installed_at: "2026-12-17T15:00:00Z".to_owned(),
        extra: serde_json::Map::new(),
    }
}

/// A state with engine `engine` (API 1) and modules `modules` (each `0.1.0`, needing `0.2.0`).
pub fn installed(engine: Option<&str>, modules: &[&str]) -> crate::state::Installed {
    crate::state::Installed {
        engine: engine.map(|e| crate::state::EngineState::new(e, 1)),
        modules: modules
            .iter()
            .map(|m| ((*m).to_owned(), module_state("0.1.0", "A module")))
            .collect(),
        ..Default::default()
    }
}

impl TestEnv {
    /// The Linux service set up with engine `version`: the root-owned copy (answering
    /// `version --json` with it) and `propel.socket` enabled.
    pub fn system_engine(&self, version: &str) -> PathBuf {
        let sys = install_system_engine(&self.sysroot(), version);
        let p = sys.clone();
        self.runner.on(
            move |c| engine_path(c) == p && engine_args(c).first().is_some_and(|a| a == "version"),
            |c| {
                let v = version_of(&engine_path(c));
                Output::ok(format!(r#"{{"version":"{v}","build_id":"build-{v}","api":1}}"#))
            },
        );
        sys
    }

    /// The managed engine `version` on disk, recorded active and provisioned.
    pub fn managed_engine(&self, version: &str) -> crate::state::EngineState {
        write_exe(&self.root().engine_exe(version, &self.platform), "#!/bin/sh\n");
        let mut e = crate::state::EngineState::new(version, 1);
        e.provisioned = Some(version.to_owned());
        e.linux_system_installed = self.platform.os == Os::Linux;
        e
    }

    /// Module `name` `version` installed on disk and in the state.
    pub fn installed_module(&self, s: &mut crate::state::Installed, name: &str, version: &str, min: &str) {
        let mut m = module_state(version, &format!("The {name} module"));
        m.entry = format!("bin/propel-{name}");
        m.engine.min = min.to_owned();
        write_exe(
            &self.root().module_version_dir(name, version).join(&m.entry),
            "#!/bin/sh\n",
        );
        s.modules.insert(name.to_owned(), m);
    }

    /// A runtime 0.4.0 with Dev and Box installed, awake with `servers` and `snapshots` in it, as `ls` and
    /// `snapshots ls` print them.
    pub fn awake(&self, servers: serde_json::Value, snapshots: serde_json::Value) {
        let mut s = installed(Some("0.4.0"), &["box", "dev"]);
        s.engine = Some(self.managed_engine("0.4.0"));
        self.save_state(&s);
        self.runner.on_engine("connect", |_| {
            Output::ok(
                r#"{"api":1,"running":true,"endpoint":"unix:/r/propel.sock","engine":{"version":"0.4.0","build_id":"b"}}"#,
            )
        });
        self.runner
            .on_engine("ls", move |_| Output::ok(servers.to_string()));
        self.runner.on_engine("kill", |c| {
            let id = &engine_args(c)[1];
            Output::ok(serde_json::json!([{ "id": id, "state": "gone" }]).to_string())
        });
        self.runner.on_engine("snapshots", move |c| {
            Output::ok(match engine_args(c)[1].as_str() {
                "ls" => snapshots.to_string(),
                "rm" => r#"{"removed":"x","freed_bytes":1048576}"#.to_owned(),
                _ => r#"{"removed":[],"freed_bytes":0,"details":[]}"#.to_owned(),
            })
        });
    }

    /// That runtime, asleep.
    pub fn asleep(&self) {
        self.awake(serde_json::json!([]), serde_json::json!([]));
        self.runner.on_engine("connect", |_| {
            Output::ok(
                r#"{"api":1,"running":false,"endpoint":"unix:/r/propel.sock","engine":{"version":"0.4.0","build_id":"b"}}"#,
            )
        });
    }

    /// That runtime, answering nothing until its time is out.
    pub fn hanging(&self) {
        self.awake(serde_json::json!([]), serde_json::json!([]));
        self.runner.on_engine("connect", |c| {
            assert!(c.timeout.is_some(), "waits for a runtime that hangs");
            Output {
                timed_out: true,
                ..Output::default()
            }
        });
    }
}

/// Holds a session's lock, as `propel dev` does, until it is dropped.
pub struct Locked {
    /// Another process: who holds a lock isn't told of one's own.
    #[cfg(unix)]
    pub pid: libc::pid_t,
    #[cfg(not(unix))]
    pub pid: u32,
    #[cfg(not(unix))]
    _file: std::fs::File,
}

#[cfg(unix)]
impl Locked {
    pub fn new(file: &Path) -> Locked {
        use std::os::unix::ffi::OsStrExt;
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let path = std::ffi::CString::new(file.as_os_str().as_bytes()).unwrap();
        let mut ready = [0; 2];
        // SAFETY: after `fork` the child only calls what a signal handler may, and never returns. It keeps no
        // file that another test has open, and ends by itself if nobody ends it.
        unsafe {
            let mut l: libc::flock = std::mem::zeroed();
            l.l_type = libc::F_WRLCK as _;
            l.l_whence = libc::SEEK_SET as _;
            assert_eq!(libc::pipe(ready.as_mut_ptr()), 0);
            let pid = libc::fork();
            assert!(pid >= 0, "fork");
            if pid == 0 {
                for fd in (0..1024).filter(|fd| *fd != ready[1]) {
                    libc::close(fd);
                }
                libc::alarm(120);
                let f = libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CREAT, 0o600);
                if libc::fcntl(f, libc::F_SETLK, &raw mut l) == 0 {
                    libc::write(ready[1], c"x".as_ptr().cast(), 1);
                }
                libc::close(ready[1]);
                loop {
                    libc::pause();
                }
            }
            libc::close(ready[1]);
            let mut byte = 0_u8;
            let got = libc::read(ready[0], (&raw mut byte).cast(), 1);
            libc::close(ready[0]);
            let held = Locked { pid };
            assert_eq!(got, 1, "{} is locked by somebody else", file.display());
            held
        }
    }
}

#[cfg(unix)]
impl Drop for Locked {
    fn drop(&mut self) {
        // SAFETY: a child of this process that nobody else waits for.
        unsafe {
            libc::kill(self.pid, libc::SIGKILL);
            libc::waitpid(self.pid, std::ptr::null_mut(), 0);
        }
    }
}

#[cfg(not(unix))]
impl Locked {
    pub fn new(path: &Path) -> Locked {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = std::fs::File::create(path).unwrap();
        file.try_lock().unwrap();
        Locked {
            pid: std::process::id(),
            _file: file,
        }
    }
}

impl TestEnv {
    /// The folder of project `name`, listed as one with a session whose server is called `server`. It was killed.
    pub fn listed_project(&self, name: &str, server: &str) -> PathBuf {
        let project = self.dir.path().join("projects").join(name);
        std::fs::create_dir_all(project.join(".propel")).unwrap();
        std::fs::write(project.join(".propel/session.lock"), "").unwrap();
        let entry = self.entry(server);
        std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
        std::fs::write(entry, serde_json::json!({ "project": project }).to_string()).unwrap();
        project
    }

    /// The file that lists the session whose server is called `server`, as this platform writes it.
    pub fn entry(&self, server: &str) -> PathBuf {
        let list = self.root().path().join("dev-cache").join("sessions");
        list.join(format!("{server}.json"))
    }

    /// The same with a session that runs until the result is dropped, and says `record` of itself.
    pub fn session(&self, name: &str, server: &str, mut record: serde_json::Value) -> (PathBuf, Locked) {
        let project = self.listed_project(name, server);
        let lock = Locked::new(&project.join(".propel/session.lock"));
        record["pid"] = lock.pid.into();
        std::fs::write(project.join(".propel/session.json"), record.to_string()).unwrap();
        (project, lock)
    }
}

/// A server of each kind, and the snapshots they run from: a box `lab`, a `propel dev` session, and `nightly`
/// of another program, `ci`.
pub fn three_servers() -> (serde_json::Value, serde_json::Value) {
    let port = |guest: u16, host: &str| serde_json::json!({ "guest": guest, "host": host });
    let server = |id: &str, name: &str, snapshot: &str, address: &str| {
        serde_json::json!({
            "id": id, "name": name, "snapshot": snapshot, "state": "ready", "slot": 1,
            "ports": [port(25565, address)], "created_at": "2026-12-17T15:00:00.123Z",
        })
    };
    let snapshot = |id: &str, name: Option<&str>, memory: u64, ports: serde_json::Value| {
        serde_json::json!({
            "id": id, "name": name, "fingerprint": { "memory_mib": memory }, "guest": { "ports": ports },
            "bytes": 700_u64 << 20, "lifecycle": "ephemeral",
        })
    };
    let mut lab = server("ins_1", "lab", "snp_box", "127.0.0.1:25600");
    lab["snapshot_name"] = "box-paper-1.21.11".into();
    let mut nightly = server("ins_3", "nightly", "snp_ci", "127.0.0.1:25620");
    nightly["owner"] = "ci".into();
    (
        serde_json::json!([
            lab,
            server("ins_2", "dev-0123456789ab", "snp_dev", "127.0.0.1:25610"),
            nightly,
        ]),
        serde_json::json!([
            snapshot("snp_box", Some("box-paper-1.21.11"), 2048, serde_json::json!([])),
            snapshot(
                "snp_dev",
                None,
                1536,
                serde_json::json!([port(25565, ""), port(7173, "")])
            ),
            snapshot("snp_ci", Some("nightly"), 1024, serde_json::json!([])),
        ]),
    )
}
