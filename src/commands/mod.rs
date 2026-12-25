//! The built-in commands (spec §3.4): `install`, `update`, `uninstall`, `config`, `doctor`,
//! `version`. Each takes a [`Run`] (the context, the global flags, the view and stdout) and
//! returns its exit code, or the error `lib.rs::run` prints.

pub mod config;
pub mod doctor;
pub mod install;
pub mod uninstall;
pub mod update;
pub mod version;

use crate::cli::Global;
use crate::ctx::Ctx;
use crate::ui::{Sink, Ui};

/// One command's run.
pub struct Run<'a> {
    pub ctx: &'a Ctx,
    pub global: &'a Global,
    pub ui: Ui,
    pub out: Sink,
}

impl Run<'_> {
    /// Whether a question can be asked: never with `--json`, which programs use.
    pub fn can_ask(&self) -> bool {
        self.ctx.interactive && !self.global.json
    }

    /// Prints `v` as the command's one JSON object, on one line.
    pub fn json(&self, v: &serde_json::Value) {
        crate::ui::write(&self.out, &format!("{v}\n"));
    }
}
