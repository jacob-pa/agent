#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogEnd {
    Start,
    End,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRequest {
    pub service: String,
    pub from: LogEnd,
    pub limit: usize,
}

#[cfg_attr(test, autospy::autospy)]
pub trait Journal: Send + Sync + 'static {
    fn read(&self, request: LogRequest) -> anyhow::Result<String>;
}
