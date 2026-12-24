//! Every failure is an [`Error`]: a stable `code` (the engine's [`ErrorCode`] names, `docs/api-v1.md`
//! "Error codes"), a message for people, an optional hint (the command that fixes it) and
//! structured `details`.
//!
//! `propel`'s one code of its own is `cancelled` (exit 130, as propel-dev's `EXIT_CANCELLED`): a
//! question answered no. It isn't a failure: `lib.rs::run` prints propel-dev's `⚠ Cancelled`
//! line instead of an `✗`, and `--json` gets the usual error body.
//!
//! The process exit code comes from the code alone ([`exit_code`]), never ad hoc. An error the
//! engine reported is relayed with its own code (see `engine.rs`), so a script sees the same
//! codes from `propel` as from `propel-engine`. With `--json` the error is printed on stderr as
//! the engine prints it: `{"error": {"code", "message", "retryable", "details", "hint"}}`.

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
    pub const ENV_UNSUPPORTED: &str = "env_unsupported";
    pub const DOWNLOAD_FAILED: &str = "download_failed";
    /// `propel`'s own: the user declined a question.
    pub const CANCELLED: &str = "cancelled";
}

/// `(code, exit code, retryable)`: the engine's table (`docs/api-v1.md`), so relayed codes keep
/// their exit codes. An unknown code exits 1.
const CODES: &[(&str, u8, bool)] = &[
    ("internal", 1, false),
    ("invalid_argument", 2, false),
    ("recipe_invalid", 2, false),
    ("daemon_unreachable", 3, true),
    ("version_mismatch", 3, false),
    ("unauthorized", 3, false),
    ("timeout", 4, false),
    ("expect_not_matched", 4, false),
    ("server_busy", 4, true),
    ("not_found", 5, false),
    ("in_use", 2, false),
    ("name_conflict", 2, false),
    ("snapshot_stale", 6, false),
    ("unsupported_snapshot", 6, false),
    ("capacity_exhausted", 7, true),
    ("env_unsupported", 8, false),
    ("not_implemented", 8, false),
    ("boot_failed", 9, false),
    ("restore_failed", 9, false),
    ("guest_crashed", 9, false),
    ("step_failed", 9, false),
    ("durable_ineligible", 6, false),
    ("flush_failed", 9, false),
    ("infra_kvm_entry_failed", 10, true),
    ("download_failed", 10, true),
    ("remote_fetch_failed", 10, true),
    ("remote_store_failed", 10, true),
    // `propel`'s own (128 + SIGINT, as propel-dev's EXIT_CANCELLED).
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
            retryable: retryable(&self.code),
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
    fn exit_codes_follow_the_engine_table() {
        assert_eq!(exit_code("internal"), 1);
        assert_eq!(exit_code("invalid_argument"), 2);
        assert_eq!(exit_code("in_use"), 2);
        assert_eq!(exit_code("daemon_unreachable"), 3);
        assert_eq!(exit_code("not_found"), 5);
        assert_eq!(exit_code("env_unsupported"), 8);
        assert_eq!(exit_code("download_failed"), 10);
        assert_eq!(exit_code("cancelled"), 130);
        assert!(!retryable("cancelled"));
        assert_eq!(exit_code("something_new"), 1);
        assert!(retryable("download_failed"));
        assert!(!retryable("invalid_argument"));
        assert!(!retryable("something_new"));
    }

    #[test]
    fn json_body_matches_the_engine_shape() {
        let e = Error::download("http://x/y", "boom").with_hint("try again");
        assert_eq!(e.exit_code(), 10);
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
