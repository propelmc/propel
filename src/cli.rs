//! The command line: clap's tree ([`Cli`]), the dynamic `--help` ([`command`]) and the bare
//! `propel` overview ([`overview`]), styled as propel-dev's (spec §3.4, §3.5).
//!
//! `--help` lists two sections: **Commands**, one line per module (an installed one's `summary`
//! from `installed.json`; one that a `PROPEL_MODULE_*` variable names, with that variable and its program;
//! or a one-line install hint when there is none) and, once `box` is there, `run` beneath it ([`RUN_ABOUT`]), and **Platform**, the built-in commands. The bare
//! overview lists the same. Any other first word, `run` included, is a module's
//! (`external_subcommand`): everything after it is passed to the module verbatim (dispatch.rs),
//! so `propel run --help` is `propel box run --help`, never clap's.

use crate::ctx::Ctx;
use crate::dispatch;
use crate::state::Installed;
use crate::ui::{Style, Ui, clap_styles};
use clap::{Args, CommandFactory, Parser, Subcommand};
use std::collections::BTreeMap;
use std::ffi::OsString;

pub const ABOUT: &str = "Propel: disposable Minecraft servers, one command for every module";
pub const NO_MODULES: &str = "No modules installed yet. Run 'propel install dev' to get started.";
/// `propel run`'s line, listed once the `box` module is installed.
pub const RUN_ABOUT: &str = "Run a disposable server (short for 'propel box run')";

/// The built-in commands with their one-line descriptions, in the order they are listed.
pub const PLATFORM: [(&str, &str); 9] = [
    ("install", "Install a Propel module"),
    ("update", "Update Propel, its modules and its runtime"),
    ("uninstall", "Remove a Propel module"),
    (
        "status",
        "Show what is running, and what Propel keeps on the disk",
    ),
    ("stop", "Stop servers"),
    ("prune", "Free disk space"),
    ("config", "Show or change Propel's settings"),
    ("doctor", "Check that Propel is ready to run"),
    ("version", "Show the versions of Propel and its modules"),
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Args)]
pub struct Global {
    /// Print one JSON object on stdout (an error as JSON on stderr)
    #[arg(long, global = true)]
    pub json: bool,
    /// Print only results, warnings and errors
    #[arg(long, short, global = true)]
    pub quiet: bool,
    /// Show more detail (repeat for more)
    #[arg(long, short, action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,
    /// The Propel runtime to use [default: $PROPEL_HOST]
    #[arg(long, global = true, value_name = "URL")]
    pub host: Option<String>,
    /// Whether `host` is the environment's, not `--host`.
    #[arg(skip)]
    pub host_in_env: bool,
    /// Print the version
    // clap's own has the short form -V, and only before a command.
    #[arg(long, global = true, action = clap::ArgAction::Version)]
    pub version: Option<bool>,
}

impl Global {
    /// What names `host`.
    pub fn host_from(&self) -> &'static str {
        if self.host_in_env { "PROPEL_HOST" } else { "--host" }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "propel",
    bin_name = "propel",
    about = ABOUT,
    allow_external_subcommands = true,
    disable_help_subcommand = true,
    disable_version_flag = true,
    propagate_version = true
)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,
    #[command(subcommand)]
    pub cmd: Option<Cmd>,
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    #[command(about = PLATFORM[0].1)]
    Install(InstallArgs),
    #[command(about = PLATFORM[1].1)]
    Update(UpdateArgs),
    #[command(about = PLATFORM[2].1)]
    Uninstall(UninstallArgs),
    #[command(about = PLATFORM[3].1)]
    Status,
    #[command(about = PLATFORM[4].1)]
    Stop(StopArgs),
    #[command(about = PLATFORM[5].1)]
    Prune(PruneArgs),
    #[command(about = PLATFORM[6].1)]
    Config(ConfigArgs),
    #[command(about = PLATFORM[7].1)]
    Doctor,
    #[command(about = PLATFORM[8].1)]
    Version,
    /// Look at the Propel runtime's log, or stop it, when something is wrong with it
    #[command(subcommand)]
    Runtime(RuntimeCmd),
    /// Print the help of a command
    Help {
        #[arg(value_name = "COMMAND")]
        command: Vec<OsString>,
    },
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct StopArgs {
    /// The server to stop, as 'propel status' names it
    #[arg(value_name = "NAME", required_unless_present = "all", conflicts_with = "all")]
    pub name: Option<String>,
    /// Stop every box; sessions of 'propel dev' and servers of other programs stay, and are named
    #[arg(long)]
    pub all: bool,
    /// Don't ask
    #[arg(long, short)]
    pub yes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct PruneArgs {
    /// Remove also the snapshots that still work: the next server is slower, as its snapshot is made again
    #[arg(long)]
    pub all: bool,
}

/// Not in `--help`: for trouble, when `propel doctor` or a hint names it.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum RuntimeCmd {
    /// Show the Propel runtime's log
    Logs {
        /// Go on with new lines, until Ctrl-C
        #[arg(long, short)]
        follow: bool,
        /// Only the last N lines
        #[arg(long, value_name = "N", default_value_t = 200)]
        tail: u32,
    },
    /// Stop the Propel runtime with all its servers; it starts again when it is needed
    Stop {
        /// Stop it also while servers run, without asking
        #[arg(long)]
        force: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct InstallArgs {
    /// The modules to install (`dev`, `box`), optionally at a version (`box@0.1.0`)
    #[arg(required = true, value_name = "MODULE[@VERSION]")]
    pub modules: Vec<String>,
    /// Answer yes to every question (Linux: set up the runtime with sudo without asking)
    #[arg(long, short)]
    pub yes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct UpdateArgs {
    /// What to update: a module, `cli` (propel itself) or `runtime`; everything when omitted
    #[arg(value_name = "TARGET")]
    pub target: Option<String>,
    /// Only show what would be updated
    #[arg(long)]
    pub check: bool,
    /// Answer yes to every question
    #[arg(long, short)]
    pub yes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct UninstallArgs {
    /// The module to remove
    #[arg(value_name = "MODULE", required_unless_present = "all")]
    pub module: Option<String>,
    /// Remove every module, the runtime with its snapshots and the worlds in its volumes, and propel itself. Servers saved with 'propel box snapshot' stay
    #[arg(long)]
    pub all: bool,
    /// Go on also while Propel servers (they are stopped) or a 'propel dev' are running
    #[arg(long)]
    pub force: bool,
    /// Answer yes to every question
    #[arg(long, short)]
    pub yes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub struct ConfigArgs {
    /// How long Propel stays awake unused before it sleeps (`30m`, `2h`, `off`; Windows)
    #[arg(long, value_name = "DUR|off")]
    pub idle_timeout: Option<String>,
}

/// The modules that `propel <name>` runs, sorted: an installed one with its summary, one from the environment
/// with where it comes from. `run` right after the module it runs.
fn modules(ctx: &Ctx, state: Option<&Installed>) -> Vec<(String, String)> {
    let installed = state.iter().flat_map(|s| &s.modules);
    let mut all: BTreeMap<String, String> = installed.map(|(n, m)| (n.clone(), m.summary.clone())).collect();
    for o in dispatch::module_overrides(&ctx.env) {
        all.insert(o.name, format!("{} (from {})", o.program, o.var));
    }
    let mut out = Vec::new();
    for (n, about) in all {
        let runs = n == dispatch::RUN_MODULE;
        out.push((n, about.replace(['{', '}'], "")));
        if runs {
            out.push((dispatch::RUN.to_owned(), RUN_ABOUT.to_owned()));
        }
    }
    out
}

/// The `--help` template: Commands (the modules), Platform (built-ins), Options.
fn template(ctx: &Ctx, state: Option<&Installed>) -> String {
    let style = Style { color: ctx.color };
    let mods = modules(ctx, state);
    let width = mods
        .iter()
        .map(|(n, _)| n.len())
        .chain(PLATFORM.iter().map(|(n, _)| n.len()))
        .max()
        .unwrap_or(0);
    let row = |name: &str, about: &str| {
        let pad = " ".repeat(width - name.len());
        format!("  {}{pad}  {about}\n", style.bright_white(name))
    };
    let mut s = String::from("{about-with-newline}\n{usage-heading} {usage}\n\n");
    s.push_str(&format!("{}\n", style.title("Commands:")));
    if mods.is_empty() {
        s.push_str(&format!("  {}\n", style.dim(NO_MODULES)));
    }
    for (n, about) in &mods {
        s.push_str(&row(n, about));
    }
    s.push_str(&format!("\n{}\n", style.title("Platform:")));
    for (n, about) in PLATFORM {
        s.push_str(&row(n, about));
    }
    s.push_str(&format!(
        "\n{}\n{{options}}{{after-help}}",
        style.title("Options:")
    ));
    s
}

/// The clap command for this machine: its version, colors and dynamic help.
pub fn command(ctx: &Ctx, state: Option<&Installed>) -> clap::Command {
    let color = if ctx.color {
        clap::ColorChoice::Always
    } else {
        clap::ColorChoice::Never
    };
    Cli::command()
        .version(ctx.version.clone())
        // `propel install --version` is `propel`'s too.
        .mut_subcommands(|c| c.display_name("propel"))
        .styles(clap_styles())
        .color(color)
        .help_template(template(ctx, state))
}

/// Bare `propel`: propel-dev's overview layout.
pub fn overview(ui: &mut Ui, ctx: &Ctx, state: Option<&Installed>) {
    ui.header(&ctx.version);
    let mods = modules(ctx, state);
    if mods.is_empty() {
        ui.status(NO_MODULES);
    }
    for (n, about) in &mods {
        ui.info(n, about);
    }
    ui.end_block();
    for (n, about) in PLATFORM {
        ui.info(n, about);
    }
    ui.end_block();
    ui.hint("Run 'propel --help' for the options");
    ui.end_view();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::TestEnv;

    #[test]
    fn the_tree_is_valid() {
        Cli::command().version("0.1.0").debug_assert();
    }

    /// No module can take the name of one of `propel`'s own commands.
    #[test]
    fn every_command_is_reserved() {
        for c in Cli::command().get_subcommands() {
            assert!(dispatch::BUILTINS.contains(&c.get_name()), "{}", c.get_name());
        }
    }

    #[test]
    fn help_without_modules() {
        let t = TestEnv::new();
        let o = t.run(&["--help"]);
        assert_eq!(o.code, 0, "{o:?}");
        let expect_start = format!(
            "{ABOUT}\n\nUsage: propel [OPTIONS] [COMMAND]\n\nCommands:\n  {NO_MODULES}\n\nPlatform:\n  install    Install a Propel module\n"
        );
        assert!(o.out.starts_with(&expect_start), "{}", o.out);
        assert!(
            o.out
                .contains("  version    Show the versions of Propel and its modules\n")
        );
        assert!(o.out.contains("Options:\n      --json"));
        assert!(!o.out.contains("engine"));
        // For trouble only: a hint names it.
        assert!(!o.out.contains("\n  runtime "), "{}", o.out);
        // `help` is the same.
        assert_eq!(t.run(&["help"]).out, o.out);
    }

    #[test]
    fn help_lists_installed_modules() {
        let t = TestEnv::new();
        let mut s = Installed::default();
        s.modules.insert(
            "dev".into(),
            crate::testkit::module_state("0.1.0", "Live development for Minecraft plugins {x}"),
        );
        s.modules.insert(
            "a-very-long-name".into(),
            crate::testkit::module_state("0.1.0", "Long"),
        );
        t.save_state(&s);
        let o = t.run(&["-h"]);
        assert!(o.out.contains("Commands:\n  a-very-long-name  Long\n  dev               Live development for Minecraft plugins x\n"), "{}", o.out);
        assert!(o.out.contains("  install           Install a Propel module\n"));
        assert!(!o.out.contains(NO_MODULES));
    }

    /// Without one that is installed, and in the place of one that is.
    #[test]
    fn modules_of_the_environment_are_listed() {
        let mut t = TestEnv::new();
        t.env.set("PROPEL_MODULE_BOX", "/src/propel-box");
        t.env.set("PROPEL_MODULE_DEV", "/src/{x}/propel-dev");
        let from = "/src/propel-box (from PROPEL_MODULE_BOX)";
        for installed in [false, true] {
            if installed {
                let mut s = Installed::default();
                let old = crate::testkit::module_state("0.1.0", "Disposable servers");
                s.modules.insert("box".into(), old);
                t.save_state(&s);
            }
            let o = t.run(&["--help"]);
            assert!(
                o.out.contains(&format!(
                    "Commands:\n  box        {from}\n  run        {RUN_ABOUT}\n  dev        /src/x/propel-dev (from PROPEL_MODULE_DEV)\n\nPlatform:\n"
                )),
                "{}",
                o.out
            );
            let o = t.run(&[]);
            assert!(o.out.contains(&format!("  ➜  box  {from}\n")), "{}", o.out);
            let o = t.run(&["version"]);
            let row = "  ➜  box  /src/propel-box from PROPEL_MODULE_BOX\n  ➜  dev  ";
            assert!(o.out.contains(row), "{}", o.out);
            assert!(!o.out.contains(NO_MODULES));
        }
    }

    /// `run` is listed beneath `box` once Box is installed, in `--help` and the overview.
    #[test]
    fn run_is_listed_with_box() {
        let t = TestEnv::new();
        assert!(!t.run(&["--help"]).out.contains(RUN_ABOUT));
        let mut s = Installed::default();
        s.modules.insert(
            "dev".into(),
            crate::testkit::module_state("0.1.0", "Live development"),
        );
        t.save_state(&s);
        assert!(!t.run(&["--help"]).out.contains("  run  "));
        s.modules.insert(
            "box".into(),
            crate::testkit::module_state("0.1.0", "Disposable servers"),
        );
        t.save_state(&s);
        let o = t.run(&["--help"]);
        assert!(
            o.out.contains(&format!(
                "Commands:\n  box        Disposable servers\n  run        {RUN_ABOUT}\n  dev        Live development\n\nPlatform:\n"
            )),
            "{}",
            o.out
        );
        let o = t.run(&[]);
        assert!(
            o.out.contains(&format!(
                "  ➜  box  Disposable servers\n  ➜  run  {RUN_ABOUT}\n  ➜  dev  Live development\n\n  ➜  install"
            )),
            "{}",
            o.out
        );
    }

    #[test]
    fn colored_help_is_propel_devs() {
        let t = TestEnv::new();
        let mut ctx = t.ctx();
        ctx.color = true;
        let help = command(&ctx, None).render_help().ansi().to_string();
        assert!(
            help.contains("\x1b[1m\x1b[36mCommands:\x1b[0m\x1b[0m"),
            "{help:?}"
        );
        assert!(help.contains("\x1b[97minstall\x1b[0m"), "{help:?}");
        assert!(help.contains("\x1b[1m\x1b[36mUsage:"), "{help:?}");
    }

    #[test]
    fn bare_propel_shows_the_overview() {
        let t = TestEnv::new();
        let o = t.run(&[]);
        assert_eq!(o.code, 0);
        assert_eq!(
            o.out,
            format!(
                "\n  ✈  Propel v0.1.0\n\n  {NO_MODULES}\n\n  ➜  install  Install a Propel module\n  ➜  update  Update Propel, its modules and its runtime\n  ➜  uninstall  Remove a Propel module\n  ➜  status  Show what is running, and what Propel keeps on the disk\n  ➜  stop  Stop servers\n  ➜  prune  Free disk space\n  ➜  config  Show or change Propel's settings\n  ➜  doctor  Check that Propel is ready to run\n  ➜  version  Show the versions of Propel and its modules\n\n"
            )
        );
        assert_eq!(o.err, "\n  Run 'propel --help' for the options\n");
        let mut s = Installed::default();
        s.modules.insert(
            "dev".into(),
            crate::testkit::module_state("0.1.0", "Live development"),
        );
        t.save_state(&s);
        let o = t.run(&[]);
        assert!(
            o.out
                .starts_with("\n  ✈  Propel v0.1.0\n\n  ➜  dev  Live development\n\n  ➜  install"),
            "{}",
            o.out
        );
        // What was asked for, and nothing around it.
        let o = t.run(&["--quiet"]);
        assert!(
            o.out.starts_with("  ➜  dev  Live development\n  ➜  install"),
            "{}",
            o.out
        );
        assert_eq!(o.err, "");
    }

    #[test]
    fn version_flag() {
        let t = TestEnv::new();
        let o = t.run(&["--version"]);
        assert_eq!((o.code, o.out.as_str()), (0, "propel 0.1.0\n"));
        assert_eq!(t.run(&["install", "--version"]).out, o.out);
        assert_eq!(
            t.run(&["-V"]).code,
            14,
            "short forms are few, and the same everywhere"
        );
    }
}
