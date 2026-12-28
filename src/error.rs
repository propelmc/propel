//! Every failure is an [`Error`]: a stable `code` (the engine's [`ErrorCode`] names, `docs/api-v1.md`
//! "Error codes"), a message for people, an optional hint (the command that fixes it) and
//! structured `details`.
//!
//! `propel`'s one code of its own is `cancelled` (exit 130): a question answered no. It isn't a
//! failure: `lib.rs::run` prints propel-dev's `⚠ Cancelled` line instead of an `✗`. With `--json` nothing
//! is asked.
//!
//! The process exit code comes from the code alone ([`exit_code`]), never ad hoc, and is the same in
//! every module (`docs/module-contract.md`). An error the engine reported is relayed with its own
//! code (see `engine.rs`). With `--json` the error is one line on stderr:
//! `{"error": {"code", "message", "retryable", "details", "hint"}}`.

use serde::Serialize;
use serde_json::Value;
use std::fmt;

/// The codes `propel` itself produces. Relayed engine errors may carry any other engine code.
pub mod code {
    pub const INTERNAL: &str = "internal";
    pub const INVALID_ARGUMENT: &str = "invalid_argument";
    pub const DAEMON_UNREACHABLE: &str = "daemon_unreachable";
    pub const VERSION_MISMATCH: &str = "version_mismatch";
    pub const TIMEOUT: &str = "timeout";
    pub const NOT_FOUND: &str = "not_found";
    pub const IN_USE: &str = "in_use";
    pub const FLUSH_FAILED: &str = "flush_failed";
    pub const ENV_UNSUPPORTED: &str = "env_unsupported";
    pub const DOWNLOAD_FAILED: &str = "download_failed";
    /// `propel`'s own: the user declined a question.
    pub const CANCELLED: &str = "cancelled";
}

/// `(code, exit code, retryable)`: the table every module follows, `docs/module-contract.md`
/// (a test keeps the two equal). The engine's own exit codes are others; no user sees them.
const CODES: &[(&str, u8, bool)] = &[
    ("internal", 1, false),
    ("expect_not_matched", 10, false),
    ("timeout", 10, false),
    ("boot_failed", 11, false),
    ("restore_failed", 11, false),
    ("guest_crashed", 11, false),
    ("step_failed", 11, false),
    ("snapshot_stale", 11, false),
    ("unsupported_snapshot", 11, false),
    ("flush_failed", 11, false),
    ("download_failed", 11, true),
    ("remote_fetch_failed", 11, true),
    ("remote_store_failed", 11, true),
    ("server_busy", 11, true),
    ("build_failed", 12, false),
    ("plugin_failed", 12, false),
    ("plugin_load_failed", 12, false),
    ("command_failed", 12, false),
    ("daemon_unreachable", 13, true),
    ("unauthorized", 13, false),
    ("version_mismatch", 13, false),
    ("capacity_exhausted", 13, true),
    ("env_unsupported", 13, false),
    ("not_implemented", 13, false),
    ("infra_kvm_entry_failed", 13, true),
    ("in_use", 13, false),
    ("invalid_argument", 14, false),
    ("recipe_invalid", 14, false),
    ("not_found", 14, false),
    ("name_conflict", 14, false),
    ("durable_ineligible", 14, false),
    ("cancelled", 130, false),
];

/// The exit code of `code` (1 for a code this build doesn't know).
pub fn exit_code(code: &str) -> u8 {
    CODES.iter().find(|(c, ..)| *c == code).map_or(1, |(_, e, _)| *e)
}

/// Whether repeating the same request can succeed without changing anything.
pub fn retryable(code: &str) -> bool {
    CODES.iter().find(|(c, ..)| *c == code).is_some_and(|(.., r)| *r)
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub code: String,
    pub message: String,
    /// Whether the same command can work later with nothing changed ([`retryable`], of the code).
    pub retryable: bool,
    /// What to run or do next, shown dim under the message.
    pub hint: Option<String>,
    /// More lines of explanation, shown dim under the message (before the hint).
    pub detail: Vec<String>,
    /// Structured data, by code (boxed: errors stay small on the happy path).
    pub details: Box<Value>,
}

impl Error {
    pub fn new(code: &str, message: impl Into<String>) -> Error {
        Error {
            code: code.to_owned(),
            message: message.into(),
            retryable: retryable(code),
            hint: None,
            detail: Vec::new(),
            details: Box::new(Value::Null),
        }
    }

    pub fn internal(message: impl Into<String>) -> Error {
        Error::new(code::INTERNAL, message)
    }

    pub fn invalid(message: impl Into<String>) -> Error {
        Error::new(code::INVALID_ARGUMENT, message)
    }

    pub fn unsupported(message: impl Into<String>) -> Error {
        Error::new(code::ENV_UNSUPPORTED, message)
    }

    pub fn not_found(message: impl Into<String>) -> Error {
        Error::new(code::NOT_FOUND, message)
    }

    /// `cancelled`: the user answered no to `message`'s question.
    pub fn cancelled(message: impl Into<String>) -> Error {
        Error::new(code::CANCELLED, message)
    }

    /// `download_failed` for `url`.
    pub fn download(url: &str, message: impl Into<String>) -> Error {
        Error::new(code::DOWNLOAD_FAILED, message).with_details(serde_json::json!({ "url": url }))
    }

    /// The same for a file that isn't there: trying again doesn't help.
    pub fn no_download(url: &str) -> Error {
        let mut e = Error::download(url, format!("{url} was not found (HTTP 404)"));
        e.retryable = false;
        e
    }

    /// An I/O failure on `what` (a path or an action), as `internal`.
    pub fn io(what: impl fmt::Display, e: &std::io::Error) -> Error {
        Error::internal(format!("{what}: {e}"))
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Error {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_detail(mut self, line: impl Into<String>) -> Error {
        self.detail.push(line.into());
        self
    }

    pub fn with_details(mut self, details: Value) -> Error {
        self.details = Box::new(details);
        self
    }

    /// Adds `key` to its details.
    pub fn with_field(mut self, key: &str, value: Value) -> Error {
        if !self.details.is_object() {
            *self.details = Value::Object(serde_json::Map::new());
        }
        self.details[key] = value;
        self
    }

    pub fn exit_code(&self) -> u8 {
        exit_code(&self.code)
    }

    /// The `--json` body.
    pub fn to_json(&self) -> Value {
        #[derive(Serialize)]
        struct Body<'a> {
            code: &'a str,
            message: &'a str,
            retryable: bool,
            #[serde(skip_serializing_if = "Value::is_null")]
            details: &'a Value,
            #[serde(skip_serializing_if = "Option::is_none")]
            hint: Option<&'a str>,
        }
        serde_json::json!({ "error": Body {
            code: &self.code,
            message: &self.message,
            retryable: self.retryable,
            details: self.details.as_ref(),
            hint: self.hint.as_deref(),
        }})
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_are_the_contracts() {
        // The rows `| 13 | meaning | `code`, `code` | `code` |` of the one table with exit codes.
        let doc = include_str!("../docs/module-contract.md");
        let mut listed = std::collections::BTreeMap::new();
        for line in doc.lines() {
            let cells: Vec<&str> = line.split('|').map(str::trim).collect();
            let [_, exit, _, codes, again, _] = cells[..] else {
                continue;
            };
            let Some(Ok(exit)) = exit.split(',').next().map(str::parse::<u8>) else {
                continue;
            };
            let quoted = |s: &'static str| s.split('`').skip(1).step_by(2);
            for code in quoted(codes) {
                assert_eq!(listed.insert(code, (exit, false)), None, "{code} is listed twice");
            }
            for code in quoted(again) {
                assert_eq!(listed.insert(code, (exit, true)), Some((exit, false)), "{code}");
            }
        }
        let ours = CODES.iter().map(|(c, e, r)| (*c, (*e, *r))).collect();
        assert_eq!(listed, ours);
        assert_eq!(exit_code("in_use"), 13);
        assert!(!retryable("cancelled"));
        assert_eq!(exit_code("something_new"), 1);
        assert!(retryable("download_failed"));
        assert!(!retryable("invalid_argument"));
        assert!(!retryable("something_new"));
    }

    #[test]
    fn json_body_matches_the_engine_shape() {
        let e = Error::download("http://x/y", "boom").with_hint("try again");
        assert_eq!(e.exit_code(), 11);
        assert_eq!(e.to_string(), "boom");
        let v = e.to_json();
        assert_eq!(v["error"]["code"], "download_failed");
        assert_eq!(v["error"]["retryable"], true);
        assert_eq!(v["error"]["details"]["url"], "http://x/y");
        assert_eq!(v["error"]["hint"], "try again");
        let bare = Error::invalid("nope").to_json();
        assert!(bare["error"].get("details").is_none());
        assert!(bare["error"].get("hint").is_none());
    }

    #[test]
    fn constructors_set_codes() {
        assert_eq!(Error::internal("a").code, code::INTERNAL);
        assert_eq!(Error::unsupported("a").code, code::ENV_UNSUPPORTED);
        assert_eq!(Error::not_found("a").code, code::NOT_FOUND);
        assert_eq!(Error::cancelled("a").code, code::CANCELLED);
        let io = Error::io("/x", &std::io::Error::other("bad"));
        assert_eq!(io.message, "/x: bad");
        let d = Error::invalid("x").with_detail("one").with_detail("two");
        assert_eq!(d.detail, ["one", "two"]);
    }
}
