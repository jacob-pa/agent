//! A window on one partition of a flash that several partitions share behind a lock. It does what
//! `embassy-embedded-hal`'s `Partition` does, over the `embassy-sync` the rest of the firmware
//! uses rather than the older one that crate is built on.

use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use embedded_storage_async::nor_flash::{
    ErrorType, MultiwriteNorFlash, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};

pub struct FlashWindow<T: 'static> {
    flash: &'static Mutex<NoopRawMutex, T>,
    start: u32,
    size: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum WindowError<E> {
    OutOfBounds,
    Flash(E),
}

impl<E: NorFlashError> NorFlashError for WindowError<E> {
    fn kind(&self) -> NorFlashErrorKind {
        match self {
            Self::OutOfBounds => NorFlashErrorKind::OutOfBounds,
            Self::Flash(error) => error.kind(),
        }
    }
}

impl<T: NorFlash> FlashWindow<T> {
    pub fn new(flash: &'static Mutex<NoopRawMutex, T>, start: u32, size: u32) -> Self {
        Self { flash, start, size }
    }

    fn place(&self, offset: u32, length: usize) -> Result<u32, WindowError<T::Error>> {
        let end = u32::try_from(length)
            .ok()
            .and_then(|length| offset.checked_add(length));
        match end {
            Some(end) if end <= self.size => Ok(self.start + offset),
            _ => Err(WindowError::OutOfBounds),
        }
    }
}

impl<T: NorFlash> ErrorType for FlashWindow<T> {
    type Error = WindowError<T::Error>;
}

impl<T: NorFlash> ReadNorFlash for FlashWindow<T> {
    const READ_SIZE: usize = T::READ_SIZE;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        let at = self.place(offset, bytes.len())?;
        let mut flash = self.flash.lock().await;
        flash.read(at, bytes).await.map_err(WindowError::Flash)
    }

    fn capacity(&self) -> usize {
        self.size as usize
    }
}

impl<T: NorFlash> NorFlash for FlashWindow<T> {
    const WRITE_SIZE: usize = T::WRITE_SIZE;
    const ERASE_SIZE: usize = T::ERASE_SIZE;

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        let start = self.place(from, to.saturating_sub(from) as usize)?;
        let mut flash = self.flash.lock().await;
        flash
            .erase(start, start + (to - from))
            .await
            .map_err(WindowError::Flash)
    }

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        let at = self.place(offset, bytes.len())?;
        let mut flash = self.flash.lock().await;
        flash.write(at, bytes).await.map_err(WindowError::Flash)
    }
}

impl<T: MultiwriteNorFlash> MultiwriteNorFlash for FlashWindow<T> {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::ram_flash::{PAGE_BYTES, RamFlash};

    const PAGE: u32 = PAGE_BYTES as u32;

    fn windows() -> (FlashWindow<RamFlash>, FlashWindow<RamFlash>, RamFlash) {
        let flash = RamFlash::new(3);
        let shared = runner::leak(Mutex::new(flash.clone()));
        (
            FlashWindow::new(shared, 0, PAGE),
            FlashWindow::new(shared, PAGE, 2 * PAGE),
            flash,
        )
    }

    async fn first_byte(window: &mut FlashWindow<RamFlash>, offset: u32) -> u8 {
        let mut byte = [0];
        window.read(offset, &mut byte).await.unwrap();
        byte[0]
    }

    #[tokio::test]
    async fn each_window_sees_only_its_own_part_of_the_flash() {
        let (mut first, mut second, _) = windows();
        assert_eq!((first.capacity(), second.capacity()), (4096, 8192));
        second.write(0, &[1, 2, 3, 4]).await.unwrap();
        assert_eq!(first_byte(&mut first, 0).await, 0xff);
        assert_eq!(first_byte(&mut second, 0).await, 1);
        second.erase(0, PAGE).await.unwrap();
        assert_eq!(first_byte(&mut second, 0).await, 0xff);
    }

    #[tokio::test]
    async fn nothing_past_the_end_is_touched() {
        let (mut first, _, _) = windows();
        let mut byte = [0];
        assert_eq!(
            first.read(PAGE, &mut byte).await,
            Err(WindowError::OutOfBounds)
        );
        assert_eq!(
            first.write(PAGE - 2, &[0; 4]).await,
            Err(WindowError::OutOfBounds)
        );
        assert_eq!(
            first.erase(0, 2 * PAGE).await,
            Err(WindowError::OutOfBounds)
        );
        assert_eq!(
            first.read(u32::MAX, &mut byte).await,
            Err(WindowError::OutOfBounds)
        );
        assert_eq!(
            WindowError::<crate::memory::ram_flash::Failed>::OutOfBounds.kind(),
            NorFlashErrorKind::OutOfBounds
        );
    }

    #[tokio::test]
    async fn the_flashs_errors_are_passed_on() {
        let (mut first, _, flash) = windows();
        flash.fail_after_reads(0);
        flash.fail_writes();
        let mut byte = [0];
        let error = first.read(0, &mut byte).await.unwrap_err();
        assert_eq!(error.kind(), NorFlashErrorKind::Other);
        assert!(first.write(0, &[0; 4]).await.is_err());
        assert!(first.erase(0, PAGE).await.is_err());
    }
}
