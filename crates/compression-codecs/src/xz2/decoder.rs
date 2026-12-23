use crate::{
    lzma::params::LzmaDecoderParams,
    xz2::{process, process_stream},
    DecodeV2, DecodedSize,
};
use compression_core::util::{PartialBuffer, WriteBuffer};
use liblzma::stream::{Action, Status, Stream};
use std::{
    convert::TryFrom,
    fmt,
    io::{self, Cursor},
};

/// Xz2 decoding stream
pub struct Xz2Decoder {
    stream: Stream,
    params: LzmaDecoderParams,
}

impl fmt::Debug for Xz2Decoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Xz2Decoder").finish_non_exhaustive()
    }
}

impl TryFrom<LzmaDecoderParams> for Xz2Decoder {
    type Error = liblzma::stream::Error;

    fn try_from(params: LzmaDecoderParams) -> Result<Self, Self::Error> {
        let stream = Stream::try_from(&params)?;
        Ok(Self { stream, params })
    }
}

impl Xz2Decoder {
    pub fn new(mem_limit: u64) -> Self {
        let params = LzmaDecoderParams::Auto {
            mem_limit,
            flags: 0,
        };
        Self::try_from(params).unwrap()
    }

    #[cfg(feature = "xz-parallel")]
    pub fn parallel(threads: std::num::NonZeroU32, mem_limit: u64) -> Self {
        use crate::lzma::params::MtStreamBuilder;

        let mut builder = MtStreamBuilder::default();

        builder
            .threads(threads)
            .timeout_ms(300)
            .mem_limit_stop(mem_limit);

        let params = LzmaDecoderParams::MultiThread { builder };

        Self::try_from(params).unwrap()
    }
}

impl DecodeV2 for Xz2Decoder {
    fn reinit(&mut self) -> io::Result<()> {
        *self = Self::try_from(self.params.clone())?;
        Ok(())
    }

    fn decode(
        &mut self,
        input: &mut PartialBuffer<&[u8]>,
        output: &mut WriteBuffer<'_>,
    ) -> io::Result<bool> {
        process_stream(&mut self.stream, input, output, Action::Run)
    }

    fn flush(&mut self, output: &mut WriteBuffer<'_>) -> io::Result<bool> {
        // The input can be used up while there is still decoded data that did not fit into the
        // last output buffer.
        while !output.has_no_spare_space() {
            // Without input and without anything left to write this returns `Status::MemNeeded`
            // (`LZMA_BUF_ERROR`), which is not fatal: decoding can go on with more input.
            let status = process(
                &mut self.stream,
                &mut PartialBuffer::new(&[]),
                output,
                Action::Run,
            )?;
            if let Status::MemNeeded | Status::StreamEnd = status {
                return Ok(true);
            }
        }

        Ok(false)
    }

    fn finish(&mut self, output: &mut WriteBuffer<'_>) -> io::Result<bool> {
        match process(
            &mut self.stream,
            &mut PartialBuffer::new(&[]),
            output,
            Action::Finish,
        )? {
            // `LZMA_BUF_ERROR`, but the decoder may only be waiting for more output space.
            Status::MemNeeded if output.has_no_spare_space() => Ok(false),
            // `LZMA_BUF_ERROR`, the decoder waits for more input. It is returned right away if the
            // last call was a `flush` without anything to write.
            Status::MemNeeded => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "reached unexpected EOF",
            )),
            status => Ok(matches!(status, Status::StreamEnd)),
        }
    }
}

impl DecodedSize for Xz2Decoder {
    fn decoded_size(input: &[u8]) -> io::Result<u64> {
        let cursor = Cursor::new(input);
        liblzma::uncompressed_size(cursor)
    }
}

#[cfg(test)]
mod tests {
    use std::{convert::TryFrom, io};

    use compression_core::{
        util::{PartialBuffer, WriteBuffer},
        Level,
    };

    use crate::{
        lzma::params::{LzmaDecoderParams, LzmaFilter, LzmaFilters, LzmaOptions},
        DecodeV2, EncodeV2, Xz2Decoder, Xz2Encoder, Xz2FileFormat,
    };

    fn compress(format: Xz2FileFormat, data: &[u8]) -> Vec<u8> {
        let mut encoder = Xz2Encoder::new(format, Level::Fastest);
        let mut buf = vec![0; data.len() + 1024];
        let mut output = WriteBuffer::new_initialized(&mut buf);
        let mut input = PartialBuffer::new(data);
        while !input.unwritten().is_empty() {
            encoder.encode(&mut input, &mut output).unwrap();
        }
        while !encoder.finish(&mut output).unwrap() {}
        output.written().to_vec()
    }

    /// Calling `decode` repeatedly without any input or without any output space is not an error,
    /// the decoder just waits for more of either.
    #[test]
    fn decode_without_progress_is_not_an_error() {
        for format in [Xz2FileFormat::Xz, Xz2FileFormat::Lzma] {
            let data = [7; 1000];
            let compressed = compress(format, &data);
            let (head, tail) = compressed.split_at(compressed.len() / 2);

            let mut decoder = Xz2Decoder::new(u64::MAX);
            let mut buf = [0; 2000];
            let mut output = WriteBuffer::new_initialized(&mut buf);

            let mut input = PartialBuffer::new(head);
            while !input.unwritten().is_empty() {
                assert!(!decoder.decode(&mut input, &mut output).unwrap());
            }
            for _ in 0..3 {
                let mut input = PartialBuffer::new(&[][..]);
                assert!(!decoder.decode(&mut input, &mut output).unwrap());
            }

            let mut input = PartialBuffer::new(tail);
            for _ in 0..3 {
                let mut output = WriteBuffer::new_initialized(&mut []);
                assert!(!decoder.decode(&mut input, &mut output).unwrap());
            }
            while !decoder.decode(&mut input, &mut output).unwrap() {}
            assert_eq!(output.written(), data);
        }
    }

    #[test]
    fn finish_truncated_stream_is_unexpected_eof() {
        for format in [Xz2FileFormat::Xz, Xz2FileFormat::Lzma] {
            let compressed = compress(format, &[7; 1000]);

            let mut decoder = Xz2Decoder::new(u64::MAX);
            let mut buf = [0; 2000];
            let mut output = WriteBuffer::new_initialized(&mut buf);
            let mut input = PartialBuffer::new(&compressed[..compressed.len() / 2]);
            while !input.unwritten().is_empty() {
                assert!(!decoder.decode(&mut input, &mut output).unwrap());
            }

            // Without output space the decoder can't tell whether the stream is complete.
            for _ in 0..3 {
                let mut output = WriteBuffer::new_initialized(&mut []);
                assert!(!decoder.finish(&mut output).unwrap());
            }

            let err = loop {
                match decoder.finish(&mut output) {
                    Ok(finished) => assert!(!finished),
                    Err(err) => break err,
                }
            };
            assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        }
    }

    #[test]
    fn test_lzma_decoder_from_params() {
        let filters = LzmaFilters::default().add_filter(LzmaFilter::Lzma2(LzmaOptions::default()));
        let params = LzmaDecoderParams::Raw { filters };
        Xz2Decoder::try_from(params).unwrap();
    }
}
