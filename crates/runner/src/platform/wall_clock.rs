use alloc::string::String;

#[derive(Clone, Debug, PartialEq)]
pub enum TimeReading {
    Known { unix_seconds: u64, source: String },
    Unknown(String),
}

#[cfg_attr(test, autospy::autospy)]
pub trait WallClock: crate::MaybeSend + crate::MaybeSync {
    fn read(&self) -> TimeReading;
}
