mod decoder;
mod encoder;

pub(crate) use decoder::*;
pub(crate) use encoder::*;

use crate::core::util::WriteBuffer;
use std::{
    io::{Error, Result},
    panic::AssertUnwindSafe,
};

/// Error of the inner reader which is returned after the data that was read before it.
#[derive(Debug, Default)]
pub struct DeferredError(Option<AssertUnwindSafe<Error>>);

impl DeferredError {
    /// Returns `err` from this read, or from the next one if there is already some output.
    pub fn defer(&mut self, err: Error, output: &WriteBuffer<'_>) -> Result<()> {
        if output.written_len() > 0 {
            self.0 = Some(AssertUnwindSafe(err));
            Ok(())
        } else {
            Err(err)
        }
    }

    /// Returns the error that was deferred by the previous read, if any.
    pub fn take(&mut self) -> Result<()> {
        self.0.take().map_or(Ok(()), |err| Err(err.0))
    }
}
