#[cfg_attr(test, autospy::autospy)]
pub trait PowerSaving: crate::MaybeSend + crate::MaybeSync {
    fn set_saving(&self, saving: bool);
}
