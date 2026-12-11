use crate::tools::unit_name::ServiceName;

#[cfg_attr(test, autospy::autospy)]
pub trait Services: Send + Sync + 'static {
    fn status(&self, service: ServiceName) -> anyhow::Result<String>;
}
