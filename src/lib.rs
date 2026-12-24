//! `propel`, the Propel front door (spec §3): one small static binary that installs, updates
//! and removes Propel's modules and runtime, and runs each module as `propel <module>`.
//!
//! [`run`] is the whole program, with its context ([`ctx::Ctx`]) and its stdout and stderr
//! ([`ui::Sink`]) injected, so every command is tested in-process (testkit.rs). It never calls
//! `process::exit` (but for a Windows module's exit code, dispatch.rs): the exit code it returns
//! comes from the error's code ([`error::exit_code`]). A declined question (`cancelled`) ends the
//! view with propel-dev's `⚠ Cancelled` line instead of an error.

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

/// `propel help <module>` is the module's own `--help` (`propel help run`: `propel box run`'s).
fn rewrite_help(args: Vec<OsString>) -> Vec<OsString> {
    let passed_on = |n: &str| (n == dispatch::RUN || !dispatch::BUILTINS.contains(&n)) && !n.starts_with('-');
    match args.get(1..3) {
        Some([help, name]) if help == "help" && name.to_str().is_some_and(passed_on) => {
            vec![args[0].clone(), name.clone(), "--help".into()]
        }
        _ => args,
    }
}

/// Runs `propel` with `args` (the program name first) and returns its exit code.
pub fn run(ctx: &Ctx, args: Vec<OsString>, out: &Sink, err: &Sink) -> u8 {
    commands::update::remove_old_binaries(ctx);
    let state = state::load(&ctx.root);
    let args = rewrite_help(args);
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
    }
    let mode = if g.json {
        Mode::Json
    } else if g.quiet {
        Mode::Quiet
    } else {
        Mode::Human
    };
    let mut r = commands::Run {
        ctx,
        global: &g,
        ui: Ui::new(out.clone(), Style { color: ctx.color }, mode, ctx.tty).with_progress(err.clone()),
        out: out.clone(),
    };
    let result = match &cli.cmd {
        None => {
            cli::overview(&mut r.ui, &ctx.version, state.as_ref().ok());
            Ok(0)
        }
        Some(Cmd::External(a)) => Err(dispatch::run(ctx, &g, &state, a)),
        Some(Cmd::Install(a)) => commands::install::run(&mut r, a),
        Some(Cmd::Update(a)) => commands::update::run(&mut r, a),
        Some(Cmd::Uninstall(a)) => commands::uninstall::run(&mut r, a),
        Some(Cmd::Config(a)) => commands::config::run(&mut r, a, &state),
        Some(Cmd::Doctor) => commands::doctor::run(&mut r, &state),
        Some(Cmd::Version) => commands::version::run(&mut r, &state),
    };
    match result {
        Ok(code) => code,
        // A question answered no: propel-dev's `⚠ Cancelled`, not a failure.
        Err(e) if e.code == error::code::CANCELLED && !g.json => {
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

/// clap's verdict: help and version on stdout (exit 0), a usage error on stderr (exit 2, the
/// error body with `--json`).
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
        ErrorKind::DisplayHelp
        | ErrorKind::DisplayVersion
        | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            ui::write(out, &rendered(ctx.color));
            0
        }
        _ => {
            if args.iter().any(|a| a == "--json") {
                let first = e.render().to_string();
                let msg = first
                    .lines()
                    .next()
                    .unwrap_or("invalid arguments")
                    .trim_start_matches("error: ");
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
    use super::*;
    use crate::testkit::TestEnv;

    #[test]
    fn usage_errors_exit_2() {
        let t = TestEnv::new();
        let o = t.run(&["install"]);
        assert_eq!(o.code, 2);
        assert!(
            o.err.contains("required arguments were not provided"),
            "{}",
            o.err
        );
        let o = t.run(&["install", "--json"]);
        assert_eq!(o.code, 2);
        let v = o.err_json();
        assert_eq!(v["error"]["code"], "invalid_argument");
        assert!(v["error"]["message"].as_str().unwrap().contains("required"));
        let o = t.run(&["config", "--idle-timeout"]);
        assert_eq!(o.code, 2);
    }

    #[test]
    fn help_for_a_module_is_its_own() {
        assert_eq!(
            rewrite_help(["propel", "help", "dev"].map(OsString::from).to_vec()),
            ["propel", "dev", "--help"]
        );
        assert_eq!(
            rewrite_help(["propel", "help", "run"].map(OsString::from).to_vec()),
            ["propel", "run", "--help"]
        );
        for keep in [
            &["propel", "help", "install"][..],
            &["propel", "help"],
            &["propel", "help", "-v"],
        ] {
            let a: Vec<OsString> = keep.iter().map(OsString::from).collect();
            assert_eq!(rewrite_help(a.clone()), a);
        }
        let t = TestEnv::new();
        let o = t.run(&["help", "install"]);
        assert_eq!(o.code, 0);
        assert!(o.out.contains("MODULE[@VERSION]"), "{}", o.out);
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
