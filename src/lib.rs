//! `propel`, the Propel front door (spec §3): one small static binary that installs, updates
//! and removes Propel's modules and runtime, and runs each module as `propel <module>`.
//!
//! [`run`] is the whole program, with its context ([`ctx::Ctx`]) and its stdout and stderr
//! ([`ui::Sink`]) injected, so every command is tested in-process (testkit.rs). It never calls
//! `process::exit` (but for a Windows module's exit code, dispatch.rs): the exit code it returns
//! comes from the error's code ([`error::exit_code`]). `propel help WORDS…` is `propel WORDS…
//! --help`, a module's too. A declined question (`cancelled`) ends the view with propel-dev's `⚠ Cancelled`
//! line instead of an error.

pub mod archive;
pub mod cli;
pub mod commands;
pub mod ctx;
pub mod dispatch;
pub mod engine;
pub mod error;
pub mod fsx;
pub mod http;
pub mod manifest;
pub mod old_vm;
pub mod paths;
pub mod process;
pub mod profiles;
pub mod servers;
pub mod sessions;
pub mod solver;
pub mod state;
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;
pub mod ui;

use clap::FromArgMatches;
use cli::{Cli, Cmd};
use ctx::Ctx;
use error::Error;
use std::ffi::OsString;
use ui::{Mode, Sink, Style, Ui};

/// The real program: the real machine, stdout and stderr.
pub fn main_entry() -> u8 {
    let out: Sink = std::sync::Arc::new(std::sync::Mutex::new(std::io::stdout()));
    let err: Sink = std::sync::Arc::new(std::sync::Mutex::new(std::io::stderr()));
    let args: Vec<OsString> = std::env::args_os().collect();
    match Ctx::from_env() {
        Ok(ctx) => run(&ctx, args, &out, &err),
        Err(e) => {
            let json = args.iter().any(|a| a == "--json");
            ui::print_error(&err, Style { color: false }, json, &e);
            e.exit_code()
        }
    }
}

/// Runs `propel` with `args` (the program name first) and returns its exit code.
pub fn run(ctx: &Ctx, args: Vec<OsString>, out: &Sink, err: &Sink) -> u8 {
    commands::update::remove_old_binaries(ctx);
    let state = state::load(&ctx.root);
    let m = match cli::command(ctx, state.as_ref().ok()).try_get_matches_from(&args) {
        Ok(m) => m,
        Err(e) => return clap_error(ctx, &e, &args, out, err),
    };
    let cli = match Cli::from_arg_matches(&m) {
        Ok(c) => c,
        Err(e) => return clap_error(ctx, &e, &args, out, err),
    };
    let mut g = cli.global;
    // The flags are this command's own, the server is the user's: one named in the environment counts
    // everywhere, as it does for the engine and the modules by themselves.
    if g.host.is_none() {
        let named = ctx.env.non_empty("PROPEL_HOST");
        g.host = named.map(|h| h.to_string_lossy().into_owned());
        g.host_in_env = g.host.is_some();
    }
    let mode = match (g.json, g.quiet) {
        (true, false) => Mode::Json,
        (true, true) => Mode::QuietJson,
        (false, true) => Mode::Quiet,
        (false, false) => Mode::Human,
    };
    let mut r = commands::Run {
        ctx,
        global: &g,
        ui: Ui::new(
            out.clone(),
            err.clone(),
            Style { color: ctx.color },
            Style { color: ctx.color_err },
            mode,
            ctx.tty,
        ),
        out: out.clone(),
    };
    let result = match &cli.cmd {
        None if g.json => Err(Error::invalid("'propel' without a command has no JSON output")
            .with_hint("'propel version --json' lists what is installed")),
        None => {
            cli::overview(&mut r.ui, ctx, state.as_ref().ok());
            Ok(0)
        }
        // `propel help box start` is `propel box start --help`: a module's help is its own.
        Some(Cmd::Help { command }) => {
            let words = command.iter().cloned();
            let args = args.into_iter().take(1).chain(words).chain(["--help".into()]);
            return run(ctx, args.collect(), out, err);
        }
        Some(Cmd::External(a)) => Err(dispatch::run(ctx, &g, &state, a)),
        Some(Cmd::Install(a)) => commands::install::run(&mut r, a),
        Some(Cmd::Update(a)) => commands::update::run(&mut r, a),
        Some(Cmd::Uninstall(a)) => commands::uninstall::run(&mut r, a),
        Some(Cmd::Config(a)) => commands::config::run(&mut r, a, &state),
        Some(Cmd::Doctor) => commands::doctor::run(&mut r, &state),
        Some(Cmd::Status) => commands::status::run(&mut r, &state),
        Some(Cmd::Stop(a)) => commands::stop::run(&mut r, a, &state),
        Some(Cmd::Prune(a)) => commands::prune::run(&mut r, a, &state),
        Some(Cmd::Runtime(c)) => commands::runtime::run(&mut r, c, &state),
        Some(Cmd::Version) => commands::version::run(&mut r, &state),
    };
    match result {
        Ok(code) => code,
        // A question answered no, which `--json` never asks: propel-dev's `⚠ Cancelled`, not a failure.
        Err(e) if e.code == error::code::CANCELLED => {
            r.ui.cancelled();
            r.ui.end_view();
            e.exit_code()
        }
        Err(e) => {
            ui::print_error(err, Style { color: ctx.color_err }, g.json, &e);
            e.exit_code()
        }
    }
}

/// clap's verdict: help and version on stdout (exit 0), a usage error on stderr (the error body
/// with `--json`).
fn clap_error(ctx: &Ctx, e: &clap::Error, args: &[OsString], out: &Sink, err: &Sink) -> u8 {
    use clap::error::ErrorKind;
    let rendered = |color: bool| {
        let s = e.render();
        if color {
            s.ansi().to_string()
        } else {
            s.to_string()
        }
    };
    match e.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            ui::write(out, &rendered(ctx.color));
            0
        }
        _ => {
            if args.iter().any(|a| a == "--json") {
                // Its first paragraph: the sentence, and beneath it the arguments that it is about.
                let text = e.render().to_string();
                let first = text.lines().map(str::trim).take_while(|l| !l.is_empty());
                let msg = first.collect::<Vec<_>>().join(" ");
                let msg = msg.trim_start_matches("error: ");
                ui::print_error(
                    err,
                    Style { color: false },
                    true,
                    &Error::invalid(msg).with_hint("Run 'propel --help' for the options"),
                );
            } else {
                ui::write(err, &rendered(ctx.color_err));
            }
            error::exit_code(error::code::INVALID_ARGUMENT)
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::testkit::TestEnv;

    #[test]
    fn usage_errors_exit_14() {
        let t = TestEnv::new();
        let o = t.run(&["install"]);
        assert_eq!(o.code, 14);
        assert!(
            o.err.contains("required arguments were not provided"),
            "{}",
            o.err
        );
        let o = t.run(&["install", "--json"]);
        assert_eq!(o.code, 14);
        let v = o.err_json();
        assert_eq!(v["error"]["code"], "invalid_argument");
        assert_eq!(
            v["error"]["message"],
            "the following required arguments were not provided: <MODULE[@VERSION]>..."
        );
        let o = t.run(&["config", "--idle-timeout"]);
        assert_eq!(o.code, 14);
        // Nothing to answer with isn't an empty answer.
        let o = t.run(&["--json"]);
        assert_eq!((o.code, o.out.as_str()), (14, ""));
        assert_eq!(o.err_json()["error"]["code"], "invalid_argument");
    }

    #[test]
    fn help_for_a_module_is_its_own() {
        let t = TestEnv::new();
        t.fake_tool("propel-dev");
        t.fake_tool("propel-box");
        for (args, handed) in [
            (&["help", "dev"][..], &["--help"][..]),
            (&["help", "box", "start"], &["start", "--help"]),
            (&["-q", "help", "box", "start"], &["start", "--help"]),
            (&["help", "run"], &["run", "--help"]),
        ] {
            t.run(args);
            let h = t.handoffs.lock().unwrap().pop().unwrap();
            assert_eq!(h.args, handed, "{args:?}");
        }
        let o = t.run(&["help", "install"]);
        assert_eq!(o.code, 0);
        assert!(o.out.contains("MODULE[@VERSION]"), "{}", o.out);
        assert_eq!(o.out, t.run(&["install", "--help"]).out);
        assert_eq!(t.run(&["help", "nothing"]).code, 14);
    }

    #[test]
    fn errors_are_printed_by_code() {
        let t = TestEnv::new();
        std::fs::create_dir_all(t.root().path()).unwrap();
        std::fs::write(t.root().installed_json(), "{broken").unwrap();
        let o = t.run(&["version"]);
        assert_eq!(o.code, 1);
        assert!(o.err.contains("✗  "), "{}", o.err);
        assert!(o.err.contains("is corrupt"));
        let o = t.run(&["version", "--json"]);
        assert_eq!(o.err_json()["error"]["code"], "internal");
        // The help still renders.
        assert_eq!(t.run(&["--help"]).code, 0);
    }
}
