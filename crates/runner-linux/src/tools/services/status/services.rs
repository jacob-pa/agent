#[cfg_attr(test, autospy::autospy)]
pub trait Services: Send + Sync + 'static {
    fn status(&self, service: String) -> anyhow::Result<String>;
}
