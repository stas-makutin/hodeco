use super::params::ParamDef;
use crate::catalog::ProtocolId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProtocolInfo {
    pub id: ProtocolId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Transport IDs this protocol can run over. An empty list means that no
    /// transport compatibility information is exposed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transports: Vec<crate::catalog::TransportId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<ParamDef>,
}
