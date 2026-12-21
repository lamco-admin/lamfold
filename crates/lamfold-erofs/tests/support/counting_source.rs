//! A `BlockSource` that counts the bytes it hands out, for tests that pin how
//! much of an image a read touches. Included with `#[path]` by the tests that
//! need it.

use std::cell::Cell;
use std::rc::Rc;

use lamfold::{BlockSource, Result, SliceSource};

pub struct CountingSource<'a> {
    inner: SliceSource<'a>,
    pub bytes: Rc<Cell<u64>>,
}

impl<'a> CountingSource<'a> {
    pub fn new(data: &'a [u8]) -> (Self, Rc<Cell<u64>>) {
        let bytes = Rc::new(Cell::new(0));
        (
            Self {
                inner: SliceSource::new(data),
                bytes: Rc::clone(&bytes),
            },
            bytes,
        )
    }
}

impl BlockSource for CountingSource<'_> {
    fn len(&self) -> u64 {
        self.inner.len()
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.bytes.set(self.bytes.get() + buf.len() as u64);
        self.inner.read_at(offset, buf)
    }
}
