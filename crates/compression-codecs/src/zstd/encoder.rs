use crate::{
    zstd::{params::CParameter, OperationExt},
    EncodeV2,
};
use compression_core::{
    unshared::Unshared,
    util::{PartialBuffer, WriteBuffer},
};
use libzstd::stream::raw::Encoder;
use std::io::{self, Result};

#[derive(Debug)]
pub struct ZstdEncoder {
    encoder: Unshared<Encoder<'static>>,
}

impl ZstdEncoder {
    pub fn new(level: i32) -> Self {
        Self {
            encoder: Unshared::new(Encoder::new(level).unwrap()),
        }
    }

    pub fn new_with_params(level: i32, params: &[CParameter]) -> Self {
        let mut encoder = Encoder::new(level).unwrap();
        for param in params {
            encoder.set_parameter(param.as_zstd()).unwrap();
        }
        Self {
            encoder: Unshared::new(encoder),
        }
    }

    pub fn new_with_dict(level: i32, dictionary: &[u8]) -> io::Result<Self> {
        let encoder = Encoder::with_dictionary(level, dictionary)?;
        Ok(Self {
            encoder: Unshared::new(encoder),
        })
    }

    /// Sets the total size of the uncompressed data, which is then written to the frame header.
    ///
    /// This must be called before any data is encoded. Encoding fails if the data turns out to
    /// have another size. `None` means that the size is not known, which is the default.
    ///
    /// The size is not checked if no data is encoded at all. With `CParameter::nb_workers()` and
    /// zstd 1.5.7 or older, a wrong size may not be reported, and the output is then corrupt.
    ///
    /// # Errors
    ///
    /// Returns error when encoding has already started.
    pub fn set_pledged_src_size(&mut self, pledged_src_size: Option<u64>) -> io::Result<()> {
        self.encoder
            .get_mut()
            .set_pledged_src_size(pledged_src_size)
    }
}

impl EncodeV2 for ZstdEncoder {
    fn encode(
        &mut self,
        input: &mut PartialBuffer<&[u8]>,
        output: &mut WriteBuffer<'_>,
    ) -> Result<()> {
        self.encoder.run(input, output)?;
        Ok(())
    }

    fn flush(&mut self, output: &mut WriteBuffer<'_>) -> Result<bool> {
        self.encoder.flush(output)
    }

    fn finish(&mut self, output: &mut WriteBuffer<'_>) -> Result<bool> {
        self.encoder.finish(output)
    }
}
