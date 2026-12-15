//! Wire format: newline-delimited JSON frames over the Unix socket.
//! Request:  {"id": u64, "method": "...", "params": {...}}
//! Response: {"id": u64, "result": ...} | {"id": u64, "error": {"code", "message", "data"?}}
//!
//! `data` is there for a typed error (`Coded`): `{"code": "folder_gone", …}`,
//! what a client needs to offer the fix. Clients that don't know the code
//! show `message`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize)]
pub struct Response {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

#[derive(Debug, Serialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// An error a client can act on: its message, and `data` with a `code`
/// (`folder_gone`: the session's folder is gone; `session`, `name` and
/// `folder` with it). A method returns it as an `anyhow::Error`; the
/// daemon sends `data` with the message, and `client_call` hands it back
/// as this type (`anyhow::Error::downcast_ref`).
#[derive(Debug, Clone, PartialEq)]
pub struct Coded {
    pub message: String,
    pub data: Value,
}

impl Coded {
    pub fn new(message: impl Into<String>, data: Value) -> Self {
        Coded {
            message: message.into(),
            data,
        }
    }

    /// Its `data.code`.
    pub fn code(&self) -> Option<&str> {
        self.data["code"].as_str()
    }

    /// The `Coded` in error `e` or anything it wraps.
    pub fn of(e: &anyhow::Error) -> Option<&Coded> {
        e.chain().find_map(|c| c.downcast_ref::<Coded>())
    }
}

impl std::fmt::Display for Coded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Coded {}

impl Response {
    pub fn ok(id: u64, result: Value) -> Self {
        Response {
            id,
            result: Some(result),
            error: None,
        }
    }
    pub fn err(id: u64, code: i32, message: impl Into<String>) -> Self {
        Self::err_with(id, code, message, None)
    }

    /// An error with `data` (a `Coded` error's).
    pub fn err_with(id: u64, code: i32, message: impl Into<String>, data: Option<Value>) -> Self {
        Response {
            id,
            result: None,
            error: Some(RpcError {
                code,
                message: message.into(),
                data,
            }),
        }
    }
}

pub const ERR_METHOD_NOT_FOUND: i32 = -32601;
pub const ERR_INTERNAL: i32 = -32603;
pub const ERR_BAD_REQUEST: i32 = -32600;
