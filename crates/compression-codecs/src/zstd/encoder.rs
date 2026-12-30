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

    /// Reinitializes this encoder ready to encode a new frame of data.
    ///
    /// Reusing the zstd context is much cheaper than creating a new encoder for small inputs.
    /// The compression level, parameters, and dictionary are kept. Any unfinished frame and
    /// any size set by [`Self::set_pledged_src_size`] are discarded.
    ///
    /// # Errors
    ///
    /// Returns error when zstd fails to reset the context.
    pub fn reinit(&mut self) -> io::Result<()> {
        self.encoder.reinit()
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

#[cfg(test)]
mod tests {
    use super::{CParameter, ZstdEncoder};
    use crate::EncodeV2;
    use compression_core::util::{PartialBuffer, WriteBuffer};

    const LEVEL: i32 = 5;
    const FIRST: &[u8] = b"the first frame";
    const SECOND: &[u8] = b"the second frame uses different data";

    fn encode_frame(encoder: &mut ZstdEncoder, data: &[u8]) -> Vec<u8> {
        let mut bytes = [0; 128];
        let mut output = WriteBuffer::new_initialized(&mut bytes);
        let mut input = PartialBuffer::new(data);
        encoder.encode(&mut input, &mut output).unwrap();
        assert!(input.unwritten().is_empty());
        assert!(encoder.finish(&mut output).unwrap());
        output.written().to_vec()
    }

    #[test]
    fn reinit_preserves_encoder_settings() {
        let params = [CParameter::checksum_flag(true), CParameter::window_log(10)];
        let dictionary = b"the second frame uses some different data";
        let constructors: [&dyn Fn() -> ZstdEncoder; 3] = [
            &|| ZstdEncoder::new(LEVEL),
            &|| ZstdEncoder::new_with_params(LEVEL, &params),
            &|| ZstdEncoder::new_with_dict(LEVEL, dictionary).unwrap(),
        ];
        for make_encoder in constructors {
            let mut encoder = make_encoder();
            encode_frame(&mut encoder, FIRST);
            encoder.reinit().unwrap();
            assert_eq!(
                encode_frame(&mut encoder, SECOND),
                encode_frame(&mut make_encoder(), SECOND)
            );
        }
    }

    #[test]
    fn reinit_discards_unfinished_frame() {
        let mut encoder = ZstdEncoder::new(LEVEL);
        let mut bytes = [0; 128];
        let mut output = WriteBuffer::new_initialized(&mut bytes);
        let mut input = PartialBuffer::new(FIRST);
        encoder.set_pledged_src_size(Some(128)).unwrap();
        encoder.encode(&mut input, &mut output).unwrap();
        assert!(input.unwritten().is_empty());

        encoder.reinit().unwrap();
        assert_eq!(
            encode_frame(&mut encoder, SECOND),
            encode_frame(&mut ZstdEncoder::new(LEVEL), SECOND)
        );
    }

    #[test]
    fn reinit_after_frame_with_pledged_size() {
        let mut encoder = ZstdEncoder::new(LEVEL);
        encoder
            .set_pledged_src_size(Some(FIRST.len() as u64))
            .unwrap();
        let first_frame = encode_frame(&mut encoder, FIRST);
        assert_eq!(
            zstd_safe::get_frame_content_size(&first_frame).unwrap(),
            Some(FIRST.len() as u64)
        );

        encoder.reinit().unwrap();
        assert_eq!(
            encode_frame(&mut encoder, SECOND),
            encode_frame(&mut ZstdEncoder::new(LEVEL), SECOND)
        );
    }
}
