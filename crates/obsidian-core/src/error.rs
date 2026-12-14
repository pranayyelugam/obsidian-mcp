use serde::{Deserialize, Serialize};
use std::fmt;

/// Structured domain error codes returned in MCP tool error responses.
/// Kept coarse and non-leaking so host paths outside the vault are never exposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    NotFound,
    Conflict,
    AmbiguousTarget,
    PolicyDenied,
    LimitExceeded,
    ValidationError,
    ReadOnly,
    InternalError,
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "NOT_FOUND"),
            Self::Conflict => write!(f, "CONFLICT"),
            Self::AmbiguousTarget => write!(f, "AMBIGUOUS_TARGET"),
            Self::PolicyDenied => write!(f, "POLICY_DENIED"),
            Self::LimitExceeded => write!(f, "LIMIT_EXCEEDED"),
            Self::ValidationError => write!(f, "VALIDATION_ERROR"),
            Self::ReadOnly => write!(f, "READ_ONLY"),
            Self::InternalError => write!(f, "INTERNAL_ERROR"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct VaultError {
    pub code: ErrorCode,
    pub message: String,
    pub hint: Option<String>,
}

impl VaultError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, msg)
    }

    pub fn conflict(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::Conflict, msg)
    }

    pub fn ambiguous(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::AmbiguousTarget, msg)
    }

    pub fn policy_denied(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::PolicyDenied, msg)
    }

    pub fn limit_exceeded(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::LimitExceeded, msg)
    }

    pub fn validation(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::ValidationError, msg)
    }

    pub fn read_only(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::ReadOnly, msg)
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::InternalError, msg)
    }
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)?;
        if let Some(hint) = &self.hint {
            write!(f, " (Hint: {hint})")?;
        }
        Ok(())
    }
}

impl std::error::Error for VaultError {}

pub type VaultResult<T> = Result<T, VaultError>;
