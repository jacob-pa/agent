use alloc::boxed::Box;

use anyhow::anyhow;
use embassy_embedded_hal::adapter::BlockingAsync;
use esp_bootloader_esp_idf::partitions::{FlashStorage, NorFlashRegion, PartitionEntry};
use esp_hal::peripherals::FLASH;
use runner_esp32::memory::FlashMemory;

const PARTITION_LABEL: &str = "memory";

pub type PartitionFlash = BlockingAsync<NorFlashRegion<'static, 'static, 'static>>;

pub async fn open(flash: FLASH<'static>) -> anyhow::Result<&'static FlashMemory<PartitionFlash>> {
    let storage = Box::leak(Box::new(FlashStorage::new(flash)));
    let partition = memory_partition(storage)?;
    let region = Box::leak(Box::new(partition.as_flash_region(storage)));
    let nor_flash = region
        .as_nor_flash()
        .map_err(|error| anyhow!("opening the {PARTITION_LABEL} partition: {error:?}"))?;
    let memory = runner::leak(FlashMemory::new(BlockingAsync::new(nor_flash))?);
    if memory.erase_if_corrupted().await? {
        log::warn!("the {PARTITION_LABEL} partition held no readable notes and was erased");
    }
    Ok(memory)
}

fn memory_partition(storage: &mut FlashStorage<'static>) -> anyhow::Result<PartitionEntry> {
    let mut buffer = [0; esp_bootloader_esp_idf::partitions::PARTITION_TABLE_MAX_LEN];
    let table = esp_bootloader_esp_idf::partitions::read_partition_table(storage, &mut buffer)
        .map_err(|error| anyhow!("reading the partition table: {error:?}"))?;
    table
        .iter()
        .find(|partition| partition.label_as_str() == PARTITION_LABEL)
        .ok_or_else(|| anyhow!("the partition table has no {PARTITION_LABEL} partition"))
}
