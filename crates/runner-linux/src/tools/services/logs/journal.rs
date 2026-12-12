use schemars::JsonSchema;
use serde::Deserialize;

use crate::tools::services::unit_name::ServiceName;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum LogEnd {
    Start,
    #[default]
    End,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRequest {
    pub service: ServiceName,
    pub from: LogEnd,
    pub limit: usize,
}

#[cfg_attr(test, autospy::autospy)]
pub trait Journal: Send + Sync + 'static {
    fn read(&self, request: LogRequest) -> anyhow::Result<String>;
}
