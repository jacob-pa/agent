//! The chip's flash, shared by the `memory` and `files` partitions of `partitions.csv`. Each
//! partition is a window on one flash behind a lock, so the notes and the files can both be open.

use core::ops::Range;

use anyhow::anyhow;
use embassy_embedded_hal::adapter::BlockingAsync;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use esp_bootloader_esp_idf::partitions::{FlashStorage, PARTITION_TABLE_MAX_LEN};
use esp_hal::peripherals::FLASH;
use runner_embedded::files::FlashFiles;
use runner_embedded::memory::FlashMemory;
use runner_embedded::window::FlashWindow;

type Chip = BlockingAsync<FlashStorage<'static>>;

pub type PartitionFlash = FlashWindow<Chip>;

pub struct Flash {
    chip: &'static Mutex<NoopRawMutex, Chip>,
    memory: Range<u32>,
    files: Range<u32>,
}

impl Flash {
    pub fn open(flash: FLASH<'static>) -> anyhow::Result<Self> {
        let mut storage = FlashStorage::new(flash);
        let memory = partition(&mut storage, "memory")?;
        let files = partition(&mut storage, "files")?;
        let chip = runner::leak(Mutex::new(BlockingAsync::new(storage)));
        Ok(Self {
            chip,
            memory,
            files,
        })
    }

    pub async fn memory(&self) -> anyhow::Result<&'static FlashMemory<PartitionFlash>> {
        let memory = runner::leak(FlashMemory::new(self.window(&self.memory))?);
        if memory.erase_if_corrupted().await? {
            log::warn!("the memory partition held no readable notes and was erased");
        }
        Ok(memory)
    }

    pub async fn files(&self) -> anyhow::Result<&'static FlashFiles<PartitionFlash>> {
        let files = runner::leak(FlashFiles::new(self.window(&self.files))?);
        if files.erase_if_corrupted().await? {
            log::warn!("the files partition held no readable files and was erased");
        }
        let swept = files.sweep().await?;
        if swept > 0 {
            log::info!("removed {swept} parts of files left by an interrupted write");
        }
        Ok(files)
    }

    fn window(&self, span: &Range<u32>) -> PartitionFlash {
        FlashWindow::new(self.chip, span.start, span.end - span.start)
    }
}

fn partition(storage: &mut FlashStorage<'static>, label: &str) -> anyhow::Result<Range<u32>> {
    let mut buffer = [0; PARTITION_TABLE_MAX_LEN];
    let table = esp_bootloader_esp_idf::partitions::read_partition_table(storage, &mut buffer)
        .map_err(|error| anyhow!("reading the partition table: {error:?}"))?;
    let entry = table
        .iter()
        .find(|partition| partition.label_as_str() == label)
        .ok_or_else(|| anyhow!("the partition table has no {label} partition"))?;
    Ok(entry.offset()..entry.offset() + entry.len())
}
