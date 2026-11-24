//! Wire messages, compatible with Go elephant's `pkg/pb/*.proto` in both
//! protobuf and JSON encodings (field names match Go's `encoding/json`
//! output: omitempty, enums as numbers).

use serde::{Deserialize, Serialize};

/// Go's `omitempty`: zero values are left out of JSON.
fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(default)]
pub struct QueryRequest {
    #[prost(string, repeated, tag = "1")]
    #[serde(skip_serializing_if = "is_default")]
    pub providers: Vec<String>,
    #[prost(string, tag = "2")]
    #[serde(skip_serializing_if = "is_default")]
    pub query: String,
    #[prost(int32, tag = "3")]
    #[serde(skip_serializing_if = "is_default")]
    pub maxresults: i32,
    #[prost(bool, tag = "4")]
    #[serde(skip_serializing_if = "is_default")]
    pub exactsearch: bool,
}

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(default)]
pub struct FuzzyInfo {
    #[prost(int32, tag = "1")]
    #[serde(skip_serializing_if = "is_default")]
    pub start: i32,
    #[prost(string, tag = "2")]
    #[serde(skip_serializing_if = "is_default")]
    pub field: String,
    #[prost(int32, repeated, tag = "3")]
    #[serde(skip_serializing_if = "is_default")]
    pub positions: Vec<i32>,
}

pub const ITEM_TYPE_REGULAR: i32 = 0;
pub const ITEM_TYPE_FILE: i32 = 1;

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    #[prost(string, tag = "1")]
    #[serde(skip_serializing_if = "is_default")]
    pub identifier: String,
    #[prost(string, tag = "2")]
    #[serde(skip_serializing_if = "is_default")]
    pub text: String,
    #[prost(string, tag = "3")]
    #[serde(skip_serializing_if = "is_default")]
    pub subtext: String,
    #[prost(string, tag = "4")]
    #[serde(skip_serializing_if = "is_default")]
    pub icon: String,
    #[prost(string, tag = "5")]
    #[serde(skip_serializing_if = "is_default")]
    pub provider: String,
    #[prost(int32, tag = "6")]
    #[serde(skip_serializing_if = "is_default")]
    pub score: i32,
    #[prost(message, optional, tag = "7")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fuzzyinfo: Option<FuzzyInfo>,
    #[prost(int32, tag = "8")]
    #[serde(rename = "type", skip_serializing_if = "is_default")]
    pub r#type: i32,
    #[prost(string, tag = "9")]
    #[serde(skip_serializing_if = "is_default")]
    pub mimetype: String,
    #[prost(string, tag = "10")]
    #[serde(skip_serializing_if = "is_default")]
    pub preview: String,
    #[prost(string, tag = "11")]
    #[serde(skip_serializing_if = "is_default")]
    pub preview_type: String,
    #[prost(string, repeated, tag = "12")]
    #[serde(skip_serializing_if = "is_default")]
    pub state: Vec<String>,
    #[prost(string, repeated, tag = "13")]
    #[serde(skip_serializing_if = "is_default")]
    pub actions: Vec<String>,
}

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(default)]
pub struct QueryResponse {
    #[prost(string, tag = "1")]
    #[serde(skip_serializing_if = "is_default")]
    pub query: String,
    #[prost(message, optional, tag = "2")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<Item>,
    #[prost(int32, tag = "3")]
    #[serde(skip_serializing_if = "is_default")]
    pub qid: i32,
}

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(default)]
pub struct ActivateRequest {
    #[prost(string, tag = "1")]
    #[serde(skip_serializing_if = "is_default")]
    pub provider: String,
    #[prost(string, tag = "2")]
    #[serde(skip_serializing_if = "is_default")]
    pub identifier: String,
    #[prost(string, tag = "3")]
    #[serde(skip_serializing_if = "is_default")]
    pub action: String,
    #[prost(string, tag = "4")]
    #[serde(skip_serializing_if = "is_default")]
    pub query: String,
    #[prost(string, tag = "5")]
    #[serde(skip_serializing_if = "is_default")]
    pub arguments: String,
    #[prost(bool, tag = "6")]
    #[serde(skip_serializing_if = "is_default")]
    pub single: bool,
}

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(default)]
pub struct MenuRequest {
    #[prost(string, tag = "1")]
    #[serde(skip_serializing_if = "is_default")]
    pub menu: String,
}

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderStateRequest {
    #[prost(string, tag = "1")]
    #[serde(skip_serializing_if = "is_default")]
    pub provider: String,
}

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderStateResponse {
    #[prost(string, repeated, tag = "1")]
    #[serde(skip_serializing_if = "is_default")]
    pub states: Vec<String>,
    #[prost(string, repeated, tag = "2")]
    #[serde(skip_serializing_if = "is_default")]
    pub actions: Vec<String>,
    #[prost(string, tag = "3")]
    #[serde(skip_serializing_if = "is_default")]
    pub provider: String,
}

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(default)]
pub struct SubscribeRequest {
    #[prost(int32, tag = "1")]
    #[serde(skip_serializing_if = "is_default")]
    pub interval: i32,
    #[prost(string, tag = "2")]
    #[serde(skip_serializing_if = "is_default")]
    pub provider: String,
    #[prost(string, tag = "3")]
    #[serde(skip_serializing_if = "is_default")]
    pub query: String,
}

#[derive(Clone, PartialEq, prost::Message, Serialize, Deserialize)]
#[serde(default)]
pub struct SubscribeResponse {
    #[prost(string, tag = "2")]
    #[serde(skip_serializing_if = "is_default")]
    pub value: String,
}
