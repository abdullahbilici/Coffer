//! Why a tool call failed: a kind for the usage statistics and a message that says what to do
//! next. Claude sees `Error: <message>` with `isError`.

use crate::error::AppError;

#[derive(Debug)]
pub struct Fail {
    pub kind: &'static str,
    pub message: String,
}

pub type ToolResult<T = String> = Result<T, Fail>;

impl Fail {
    fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message)
    }

    pub fn ambiguous(message: impl Into<String>) -> Self {
        Self::new("ambiguous", message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new("conflict", message)
    }

    pub fn value_refused(message: impl Into<String>) -> Self {
        Self::new("value_refused", message)
    }

    pub fn not_upgraded(message: impl Into<String>) -> Self {
        Self::new("not_upgraded", message)
    }

    pub fn edit_off(message: impl Into<String>) -> Self {
        Self::new("edit_off", message)
    }

    pub fn unknown_tool(message: impl Into<String>) -> Self {
        Self::new("unknown_tool", message)
    }
}

impl From<AppError> for Fail {
    fn from(e: AppError) -> Self {
        match e {
            AppError::NotFound => {
                Self::not_found("Not found. Check the target with overview or search.")
            }
            AppError::Invalid(message) => Self::invalid(message),
            other => Self::new("internal", other.to_string()),
        }
    }
}

impl From<rusqlite::Error> for Fail {
    fn from(e: rusqlite::Error) -> Self {
        AppError::from(e).into()
    }
}
