use crate::{
    zstd::{params::DParameter, OperationExt},
    {DecodeV2, DecodedSize},
};
use compression_core::{
    unshared::Unshared,
    util::{PartialBuffer, WriteBuffer},
};
use libzstd::stream::raw::Decoder;
use std::io::{self, Result};

#[derive(Debug)]
pub struct ZstdDecoder {
    decoder: Unshared<Decoder<'static>>,
    stream_ended: bool,
    needs_input: bool,
}

impl Default for ZstdDecoder {
    fn default() -> Self {
        Self {
            decoder: Unshared::new(Decoder::new().unwrap()),
            stream_ended: false,
            needs_input: false,
        }
    }
}

impl ZstdDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn new_with_params(params: &[DParameter]) -> Self {
        let mut decoder = Decoder::new().unwrap();
        for param in params {
            decoder.set_parameter(param.as_zstd()).unwrap();
        }
        Self {
            decoder: Unshared::new(decoder),
            stream_ended: false,
            needs_input: false,
        }
    }

    pub fn new_with_dict(dictionary: &[u8]) -> io::Result<Self> {
        let decoder = Decoder::with_dictionary(dictionary)?;
        Ok(Self {
            decoder: Unshared::new(decoder),
            stream_ended: false,
            needs_input: false,
        })
    }

    /// Runs the decoder, returns `true` if a frame was finished.
    ///
    /// Without input this only writes buffered output. Once that is drained, wait for input before
    /// calling zstd again. Repeated calls without input (e.g. while a reader is pending, or
    /// repeated flushes) otherwise trigger its no-forward-progress error and poison the context.
    fn run(
        &mut self,
        input: &mut PartialBuffer<&[u8]>,
        output: &mut WriteBuffer<'_>,
    ) -> Result<bool> {
        let empty_input = input.unwritten().is_empty();
        if empty_input && self.needs_input {
            return Ok(false);
        }
        let before = output.written_len();
        let finished = self.decoder.run(input, output)?;
        self.needs_input =
            empty_input && output.written_len() == before && !output.has_no_spare_space();
        Ok(finished)
    }
}

impl DecodeV2 for ZstdDecoder {
    fn reinit(&mut self) -> Result<()> {
        self.decoder.reinit()?;
        self.stream_ended = false;
        self.needs_input = false;
        Ok(())
    }

    fn decode(
        &mut self,
        input: &mut PartialBuffer<&[u8]>,
        output: &mut WriteBuffer<'_>,
    ) -> Result<bool> {
        let finished = self.run(input, output)?;
        self.stream_ended |= finished;
        Ok(finished)
    }

    fn flush(&mut self, output: &mut WriteBuffer<'_>) -> Result<bool> {
        // Note: stream_ended is not updated here because zstd's flush only flushes
        // buffered output and doesn't indicate stream completion. Stream completion
        // is detected in decode() when status.remaining == 0.
        self.run(&mut PartialBuffer::new(&[]), output)?;
        // zstd doesn't tell how much output is left. Only a full buffer means there may be more.
        Ok(self.needs_input || !output.has_no_spare_space())
    }

    fn finish(&mut self, output: &mut WriteBuffer<'_>) -> Result<bool> {
        self.decoder.finish(output)?;

        if self.stream_ended {
            Ok(true)
        } else {
            Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "zstd stream did not finish",
            ))
        }
    }
}

impl DecodedSize for ZstdDecoder {
    /// Returns the size stored in the header of the first frame, which is an error if it has none.
    ///
    /// This is only what the header claims, do not allocate that much for untrusted input.
    fn decoded_size(input: &[u8]) -> Result<u64> {
        match zstd_safe::get_frame_content_size(input) {
            Ok(Some(size)) => Ok(size),
            Ok(None) => Err(io::Error::other(
                "zstd frame header does not contain the decoded size",
            )),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid zstd frame header",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ZstdDecoder;
    use crate::DecodedSize;
    use std::io::Write as _;

    #[test]
    fn decoded_size_is_the_uncompressed_size() {
        for size in [0, 1, 300, 100_000] {
            let compressed = libzstd::bulk::compress(&vec![7; size], 0).unwrap();
            assert_eq!(ZstdDecoder::decoded_size(&compressed).unwrap(), size as u64);
        }
    }

    #[test]
    fn decoded_size_missing_from_header() {
        let mut encoder = libzstd::stream::write::Encoder::new(Vec::new(), 0).unwrap();
        encoder.include_contentsize(false).unwrap();
        encoder.write_all(&[7; 1000]).unwrap();
        let compressed = encoder.finish().unwrap();
        assert!(ZstdDecoder::decoded_size(&compressed).is_err());
    }

    #[test]
    fn decoded_size_invalid_header() {
        assert!(ZstdDecoder::decoded_size(b"not a zstd frame").is_err());
        assert!(ZstdDecoder::decoded_size(&[]).is_err());
    }
}
