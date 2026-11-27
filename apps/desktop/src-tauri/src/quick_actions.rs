use serde::{Deserialize, Serialize};

pub const QUICK_ACTION_SCHEMA_VERSION: u8 = 2;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickActionOperation {
    Start,
    Retry,
    Stop,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvokeQuickActionRequest {
    pub action_id: String,
    pub operation: QuickActionOperation,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiQuickAction {
    pub schema_version: u8,
    pub id: &'static str,
    pub kind: &'static str,
    pub title: &'static str,
    pub summary: &'static str,
    pub status: &'static str,
    pub simulated: bool,
    pub route_id: Option<String>,
    pub route_state: Option<&'static str>,
    pub route_epoch: Option<u64>,
    pub available_operations: Vec<&'static str>,
    pub evidence_level: &'static str,
    pub connection_hint: Option<String>,
    pub problem_code: Option<String>,
    pub problem: Option<String>,
}
