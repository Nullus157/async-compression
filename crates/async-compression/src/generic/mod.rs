pub(crate) mod bufread;
pub(crate) mod write;

use std::{
    io::{Error, Result},
    panic::AssertUnwindSafe,
};

/// An inner I/O error to return after reporting progress.
#[derive(Debug, Default)]
pub struct DeferredError(Option<AssertUnwindSafe<Error>>);

impl DeferredError {
    /// Defer `err` only if this operation produced output or consumed input.
    pub fn defer(&mut self, err: Error, progress: bool) -> Result<()> {
        if progress {
            self.0 = Some(AssertUnwindSafe(err));
            Ok(())
        } else {
            Err(err)
        }
    }

    /// Returns the error that was deferred by the previous operation, if any.
    pub fn take(&mut self) -> Result<()> {
        self.0.take().map_or(Ok(()), |err| Err(err.0))
    }
}
