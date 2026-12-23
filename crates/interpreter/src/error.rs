//! Closed set of errors surfaced by the engine.
//! @trace REQ-PURE-015 exception slice: `Throw` carries a program-thrown
//! value (any `Value`) while engine-produced errors stay structured. An
//! uncaught program exception is reported through its readable text so the
//! harness runtime-negative counter can observe it.

use crate::value::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    SyntaxError,
    TypeError,
    ReferenceError,
    RangeError,
    Test262Error,
    InternalError,
    Unsupported,
    /// A program value escaped through `throw` and has no recognised error
    /// name. @trace REQ-PURE-015
    Throw,
}

impl ErrorKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::SyntaxError => "SyntaxError",
            Self::TypeError => "TypeError",
            Self::ReferenceError => "ReferenceError",
            Self::RangeError => "RangeError",
            Self::Test262Error => "Test262Error",
            Self::InternalError => "InternalError",
            Self::Unsupported => "Unsupported",
            Self::Throw => "Throw",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsupportedReason {
    /// A language/runtime surface deliberately deferred to P2/P4.
    EngineSurface,
    /// A test262 host-defined function or object that P1 does not implement.
    HostApi,
    /// The official test262 harness/host environment could not be loaded.
    HostEnvironment,
}

#[derive(Clone, Debug)]
pub struct JsError {
    pub kind: ErrorKind,
    pub message: String,
    pub unsupported: Option<UnsupportedReason>,
    /// The program-thrown value, set for `throw`-originated errors. Catching
    /// code binds this value; engine errors additionally carry the structured
    /// `kind`/`message` used to synthesise the caught Error object.
    /// @trace REQ-PURE-015
    pub payload: Option<Value>,
}

impl JsError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            unsupported: None,
            payload: None,
        }
    }
    pub fn syntax(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::SyntaxError, message)
    }
    pub fn type_error(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::TypeError, message)
    }
    pub fn reference(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::ReferenceError, message)
    }
    pub fn range(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::RangeError, message)
    }
    pub fn test262(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Test262Error, message)
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InternalError, message)
    }
    pub fn unsupported(message: impl Into<String>) -> Self {
        let mut error = Self::new(ErrorKind::Unsupported, message);
        error.unsupported = Some(UnsupportedReason::EngineSurface);
        error
    }
    pub fn unsupported_host_api(message: impl Into<String>) -> Self {
        let mut error = Self::new(ErrorKind::Unsupported, message);
        error.unsupported = Some(UnsupportedReason::HostApi);
        error
    }
    pub fn unsupported_host_environment(message: impl Into<String>) -> Self {
        let mut error = Self::new(ErrorKind::Unsupported, message);
        error.unsupported = Some(UnsupportedReason::HostEnvironment);
        error
    }

    /// Wraps a program-thrown value. The error kind is derived from the
    /// thrown value's own `name` data property when it is one of the built-in
    /// error names, so a `throw new TypeError(...)` reports `TypeError` (the
    /// test262 runtime-negative comparison is by constructor name). A value
    /// whose `name` cannot be read or is unrecognised stays `Throw`.
    /// @trace REQ-PURE-015
    pub fn thrown(value: Value) -> Self {
        let kind = thrown_kind(&value);
        Self {
            kind,
            message: value.thrown_text(),
            unsupported: None,
            payload: Some(value),
        }
    }

    /// Engine errors that the language may catch. Runtime `SyntaxError`s (e.g.
    /// `JSON.parse`) are spec-catchable; compile-time parse errors never reach
    /// the VM dispatch, so this arm does not change parser-failure behaviour.
    /// `Unsupported` marks engine gaps and `InternalError` marks engine
    /// invariants; both deliberately bypass `catch` so a missing P2 surface
    /// can never be masked by a handler. @trace REQ-PURE-015
    pub fn throwable(&self) -> bool {
        if self.payload.is_some() {
            return true;
        }
        matches!(
            self.kind,
            ErrorKind::TypeError
                | ErrorKind::ReferenceError
                | ErrorKind::RangeError
                | ErrorKind::SyntaxError
                | ErrorKind::Test262Error
        )
    }
}

fn thrown_kind(value: &Value) -> ErrorKind {
    let name = match value.get_property(&crate::object::PropertyKey::from_str("name")) {
        Ok(Value::String(text)) => text.to_lossy_string(),
        _ => return ErrorKind::Throw,
    };
    match name.as_str() {
        "SyntaxError" => ErrorKind::SyntaxError,
        "TypeError" => ErrorKind::TypeError,
        "ReferenceError" => ErrorKind::ReferenceError,
        "RangeError" => ErrorKind::RangeError,
        "Test262Error" => ErrorKind::Test262Error,
        "InternalError" => ErrorKind::InternalError,
        _ => ErrorKind::Throw,
    }
}

impl std::fmt::Display for JsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.payload.is_some() {
            return f.write_str(&self.message);
        }
        write!(f, "{}: {}", self.kind.name(), self.message)
    }
}
impl std::error::Error for JsError {}
