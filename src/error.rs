//! Crate error type, error classification, and convenience result alias.

use std::fmt;
use std::io;

/// Convenient result alias for fallible operations across the crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Coarse classification for structured error handling without string-grepping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Filesystem or transport I/O error.
    Io,
    /// JSON serialization or deserialization error.
    Json,
    /// Invalid user, config, or protocol input.
    InvalidInput,
    /// Operation cancelled by operator or shutdown signal.
    Cancelled,
    /// Operation exceeded its configured deadline.
    Timeout,
    /// Transient upstream rate limit or overload.
    RateLimited,
    /// The plugin rejected an unknown session before starting any work.
    StaleSession,
    /// The plugin reported unavailability before starting any work.
    PreflightUnavailable,
    /// Local session persistence failed. Provider failover cannot repair it.
    Session,
    /// Uncategorized runtime error.
    Other,
}

/// Failure returned by storage, engine, kernel, bootloader, or plugin operations.
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    message: String,
    source: Option<Box<dyn std::error::Error + Send + Sync + 'static>>,
    after_side_effects: bool,
    applied_steers: usize,
}

impl Error {
    /// Construct a plain message error.
    #[must_use]
    pub fn msg(message: impl Into<String>) -> Self {
        Self::with_kind(ErrorKind::Other, message)
    }

    /// Construct a typed message error.
    #[must_use]
    pub fn with_kind(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            source: None,
            after_side_effects: false,
            applied_steers: 0,
        }
    }

    /// Wrap an I/O error with human-readable context.
    #[must_use]
    pub fn io(context: impl Into<String>, source: io::Error) -> Self {
        Self {
            kind: ErrorKind::Io,
            message: context.into(),
            source: Some(Box::new(source)),
            after_side_effects: false,
            applied_steers: 0,
        }
    }

    /// Wrap a JSON error with human-readable context (e.g. file path).
    #[must_use]
    pub fn json(context: impl Into<String>, source: serde_json::Error) -> Self {
        Self {
            kind: ErrorKind::Json,
            message: context.into(),
            source: Some(Box::new(source)),
            after_side_effects: false,
            applied_steers: 0,
        }
    }

    pub(crate) fn session(source: Self) -> Self {
        Self {
            source: Some(Box::new(source)),
            ..Self::with_kind(ErrorKind::Session, "session state unavailable")
        }
    }

    /// Construct a cancellation error.
    #[must_use]
    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::with_kind(ErrorKind::Cancelled, message)
    }

    /// Construct a timeout error.
    #[must_use]
    pub fn timeout(message: impl Into<String>) -> Self {
        Self::with_kind(ErrorKind::Timeout, message)
    }

    /// Construct an invalid-input error.
    #[must_use]
    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::with_kind(ErrorKind::InvalidInput, message)
    }

    /// Coarse classification of this error.
    #[must_use]
    pub const fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Whether this error represents an operator/shutdown cancellation.
    #[must_use]
    pub const fn is_cancelled(&self) -> bool {
        matches!(self.kind, ErrorKind::Cancelled)
    }

    /// Whether this error represents a timeout.
    #[must_use]
    pub const fn is_timeout(&self) -> bool {
        matches!(self.kind, ErrorKind::Timeout)
    }

    /// Tag this error as unsafe to replay because external effects are possible.
    #[must_use]
    pub const fn with_side_effects(mut self) -> Self {
        self.after_side_effects = true;
        self
    }

    /// Whether side-effecting work may have executed before this error occurred.
    #[must_use]
    pub const fn had_side_effects(&self) -> bool {
        self.after_side_effects
    }

    /// Record how many live steers were already applied to a completed model step before this error.
    #[must_use]
    pub const fn with_applied_steers(mut self, count: usize) -> Self {
        self.applied_steers = count;
        self
    }

    /// Number of live steers already applied to at least one completed model step before this error.
    #[must_use]
    pub const fn applied_steers(&self) -> usize {
        self.applied_steers
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.source {
            Some(source) => write!(f, "{}: {source}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_deref()
            .map(|err| err as &(dyn std::error::Error + 'static))
    }
}

impl From<io::Error> for Error {
    fn from(source: io::Error) -> Self {
        Self::io("i/o error", source)
    }
}

impl From<serde_json::Error> for Error {
    fn from(source: serde_json::Error) -> Self {
        Self::json("json error", source)
    }
}

const _: () = {
    const fn assert_error_traits<T: std::error::Error + Send + Sync + 'static>() {}
    assert_error_traits::<Error>();
};
