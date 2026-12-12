use super::error::{ApiError, ErrorCode};
use super::methods::Method;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    #[serde(rename = "i")]
    pub id: String,
    #[serde(rename = "q")]
    pub method: Method,
    #[serde(rename = "p", default = "empty_object")]
    pub params: Value,
}

impl Request {
    pub fn new(id: impl Into<String>, method: Method, params: Value) -> Self {
        Self {
            id: id.into(),
            method,
            params,
        }
    }

    pub fn params<T>(&self) -> Result<T, ApiError>
    where
        T: DeserializeOwned,
    {
        serde_json::from_value(self.params.clone()).map_err(|error| {
            ApiError::new(
                ErrorCode::InvalidParams,
                format!("invalid params for '{}': {error}", self.method),
            )
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuccessResponse {
    #[serde(rename = "i")]
    pub id: String,
    #[serde(rename = "q")]
    pub query: String,
    #[serde(rename = "p", default, skip_serializing_if = "is_empty_object")]
    pub result: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorResponse {
    #[serde(rename = "i")]
    pub id: String,
    #[serde(rename = "q")]
    pub query: String,
    #[serde(rename = "e")]
    pub error: ApiError,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Response {
    Success(SuccessResponse),
    Error(ErrorResponse),
}

impl Response {
    pub fn success(id: impl Into<String>, query: impl Into<String>, result: Value) -> Self {
        Self::Success(SuccessResponse {
            id: id.into(),
            query: query.into(),
            result,
        })
    }

    pub fn error(id: impl Into<String>, query: impl Into<String>, error: ApiError) -> Self {
        Self::Error(ErrorResponse {
            id: id.into(),
            query: query.into(),
            error,
        })
    }
}

fn is_empty_object(value: &Value) -> bool {
    value.as_object().is_some_and(serde_json::Map::is_empty)
}

pub fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}
