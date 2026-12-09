use crate::tools::lines::LineWindow;

#[cfg_attr(test, autospy::autospy)]
pub trait Folder: Send + Sync + 'static {
    fn read(&self, path: &str, window: LineWindow) -> anyhow::Result<String>;
}
