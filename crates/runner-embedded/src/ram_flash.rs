use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::ops::Range;

use embedded_storage_async::nor_flash::{
    ErrorType, MultiwriteNorFlash, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};

pub const PAGE_BYTES: usize = 4096;

// NOR flash in RAM: erasing sets every bit, writing can only clear bits. Clones share the bytes,
// so a test can keep one to break the flash or to open it again as after a restart.
#[derive(Clone)]
pub struct RamFlash {
    bytes: Rc<RefCell<Vec<u8>>>,
    capacity: usize,
    reads_left: Rc<Cell<usize>>,
    writes_left: Rc<Cell<usize>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Failed;

impl NorFlashError for Failed {
    fn kind(&self) -> NorFlashErrorKind {
        NorFlashErrorKind::Other
    }
}

impl RamFlash {
    pub fn new(pages: usize) -> Self {
        let mut flash = Self::with_capacity(pages * PAGE_BYTES);
        flash.bytes = Rc::new(RefCell::new(vec![0xff; flash.capacity]));
        flash
    }

    // Reports a capacity without holding it, for checking the size a partition may have.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            bytes: Rc::default(),
            capacity,
            reads_left: Rc::new(Cell::new(usize::MAX)),
            writes_left: Rc::new(Cell::new(usize::MAX)),
        }
    }

    pub fn fail_after_reads(&self, reads: usize) {
        self.reads_left.set(reads);
    }

    pub fn fail_writes(&self) {
        self.fail_after_writes(0);
    }

    pub fn fail_after_writes(&self, writes: usize) {
        self.writes_left.set(writes);
    }

    pub fn heal(&self) {
        self.fail_after_reads(usize::MAX);
        self.fail_after_writes(usize::MAX);
    }

    pub fn fill_with_zeros(&self) {
        self.bytes.borrow_mut().fill(0);
    }

    fn take_read(&self) -> Result<(), Failed> {
        let left = self.reads_left.get();
        if left == 0 {
            return Err(Failed);
        }
        self.reads_left.set(left.saturating_sub(1));
        Ok(())
    }

    fn check_write(&self) -> Result<(), Failed> {
        let left = self.writes_left.get();
        if left == 0 {
            return Err(Failed);
        }
        self.writes_left.set(left.saturating_sub(1));
        Ok(())
    }
}

fn span(offset: u32, length: usize) -> Range<usize> {
    let start = offset as usize;
    start..start + length
}

impl ErrorType for RamFlash {
    type Error = Failed;
}

impl ReadNorFlash for RamFlash {
    const READ_SIZE: usize = 1;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Failed> {
        self.take_read()?;
        bytes.copy_from_slice(&self.bytes.borrow()[span(offset, bytes.len())]);
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.capacity
    }
}

impl NorFlash for RamFlash {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = PAGE_BYTES;

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Failed> {
        self.check_write()?;
        self.bytes.borrow_mut()[from as usize..to as usize].fill(0xff);
        Ok(())
    }

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Failed> {
        self.check_write()?;
        let mut stored = self.bytes.borrow_mut();
        for (old, new) in stored[span(offset, bytes.len())].iter_mut().zip(bytes) {
            *old &= new;
        }
        Ok(())
    }
}

impl MultiwriteNorFlash for RamFlash {}
