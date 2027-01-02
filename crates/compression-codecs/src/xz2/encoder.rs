use compression_core::{
    util::{PartialBuffer, WriteBuffer},
    Level,
};
use liblzma::stream::{Action, Check, Stream};
use std::{
    convert::{TryFrom, TryInto},
    fmt, io,
};

use crate::{
    lzma::params::{LzmaEncoderParams, LzmaOptions},
    xz2::process_stream,
    EncodeV2, Xz2FileFormat,
};

/// Xz2 encoding stream
pub struct Xz2Encoder {
    stream: Stream,
    flush_action: Option<Action>,
}

impl fmt::Debug for Xz2Encoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Xz2Encoder").finish_non_exhaustive()
    }
}

impl TryFrom<LzmaEncoderParams> for Xz2Encoder {
    type Error = liblzma::stream::Error;

    fn try_from(params: LzmaEncoderParams) -> Result<Self, Self::Error> {
        let stream = Stream::try_from(&params)?;
        let flush_action = match &params {
            // LZMA1 cannot be flushed before finishing the stream.
            LzmaEncoderParams::Lzma { .. } => None,
            LzmaEncoderParams::Raw { filters } if filters.has_lzma1() => None,
            // Multi-threaded streams don't support SyncFlush, use FullFlush instead
            #[cfg(feature = "xz-parallel")]
            LzmaEncoderParams::MultiThread { .. } => Some(Action::FullFlush),
            _ => Some(Action::SyncFlush),
        };
        Ok(Self {
            stream,
            flush_action,
        })
    }
}

fn xz2_level(level: Level) -> u32 {
    match level {
        Level::Fastest => 0,
        Level::Best => 9,
        Level::Precise(quality) => quality.try_into().unwrap_or(0).clamp(0, 9),
        _ => 5,
    }
}

impl Xz2Encoder {
    pub fn new(format: Xz2FileFormat, level: Level) -> Self {
        let preset = xz2_level(level);
        let params = match format {
            Xz2FileFormat::Xz => LzmaEncoderParams::Easy {
                preset,
                check: Check::Crc64,
            },
            Xz2FileFormat::Lzma => {
                let options = LzmaOptions::default().preset(preset);
                LzmaEncoderParams::Lzma { options }
            }
        };

        Self::try_from(params).unwrap()
    }

    #[cfg(feature = "xz-parallel")]
    pub fn xz_parallel(level: Level, threads: std::num::NonZeroU32) -> Self {
        use crate::lzma::params::MtStreamBuilder;

        let preset = xz2_level(level);
        let mut builder = MtStreamBuilder::default();
        builder
            .threads(threads)
            .timeout_ms(300)
            .preset(preset)
            .check(Check::Crc64);
        let params = LzmaEncoderParams::MultiThread { builder };
        Self::try_from(params).unwrap()
    }
}

impl EncodeV2 for Xz2Encoder {
    fn encode(
        &mut self,
        input: &mut PartialBuffer<&[u8]>,
        output: &mut WriteBuffer<'_>,
    ) -> io::Result<()> {
        process_stream(&mut self.stream, input, output, Action::Run).map(|_| ())
    }

    fn flush(&mut self, output: &mut WriteBuffer<'_>) -> io::Result<bool> {
        let Some(action) = self.flush_action else {
            return Ok(true);
        };

        process_stream(
            &mut self.stream,
            &mut PartialBuffer::new(&[]),
            output,
            action,
        )
    }

    fn finish(&mut self, output: &mut WriteBuffer<'_>) -> io::Result<bool> {
        process_stream(
            &mut self.stream,
            &mut PartialBuffer::new(&[]),
            output,
            Action::Finish,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lzma1_flush_is_a_no_op() {
        use crate::lzma::params::{LzmaFilter, LzmaFilters};

        let raw = |filter| {
            let filters = LzmaFilters::default().add_filter(filter);
            Xz2Encoder::try_from(LzmaEncoderParams::Raw { filters }).unwrap()
        };
        let options = LzmaOptions::default().preset(1);
        for (mut encoder, should_write) in [
            (Xz2Encoder::new(Xz2FileFormat::Lzma, Level::Fastest), false),
            (raw(LzmaFilter::Lzma1(options.clone())), false),
            (raw(LzmaFilter::Lzma2(options)), true),
        ] {
            let mut buf = [0; 128];
            let mut output = WriteBuffer::new_initialized(&mut buf);
            for chunk in [b"abc", b"def"] {
                let mut input = PartialBuffer::new(&chunk[..]);
                encoder.encode(&mut input, &mut output).unwrap();
                assert!(input.unwritten().is_empty());
                let len = output.written().len();
                assert!(encoder.flush(&mut output).unwrap());
                assert_eq!(output.written().len() > len, should_write);
            }
            assert!(encoder.finish(&mut output).unwrap());
        }
    }

    /// Calling the encoder repeatedly without any input or without any output space is not an
    /// error, the encoder just waits for more of either.
    #[test]
    fn no_progress_is_not_an_error() {
        let mut encoder = Xz2Encoder::new(Xz2FileFormat::Xz, Level::Fastest);
        let mut buf = [0; 2000];
        let mut output = WriteBuffer::new_initialized(&mut buf);

        for _ in 0..3 {
            let mut input = PartialBuffer::new(&[][..]);
            encoder.encode(&mut input, &mut output).unwrap();
        }

        let mut input = PartialBuffer::new(&[7; 1000][..]);
        while !input.unwritten().is_empty() {
            encoder.encode(&mut input, &mut output).unwrap();
        }

        for _ in 0..3 {
            let mut output = WriteBuffer::new_initialized(&mut []);
            assert!(!encoder.flush(&mut output).unwrap());
        }
        while !encoder.flush(&mut output).unwrap() {}

        for _ in 0..3 {
            let mut output = WriteBuffer::new_initialized(&mut []);
            assert!(!encoder.finish(&mut output).unwrap());
        }
        while !encoder.finish(&mut output).unwrap() {}

        let decoded = liblzma::decode_all(output.written()).unwrap();
        assert_eq!(decoded, [7; 1000]);
    }
}
