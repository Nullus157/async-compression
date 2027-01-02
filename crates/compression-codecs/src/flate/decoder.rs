use crate::DecodeV2;
use compression_core::util::{PartialBuffer, WriteBuffer};
use flate2::{Decompress, FlushDecompress, Status};
use std::io;

#[derive(Debug)]
pub struct FlateDecoder {
    zlib_header: bool,
    decompress: Decompress,
}

impl FlateDecoder {
    pub(crate) fn new(zlib_header: bool) -> Self {
        Self {
            zlib_header,
            decompress: Decompress::new(zlib_header),
        }
    }

    fn decode(
        &mut self,
        input: &mut PartialBuffer<&[u8]>,
        output: &mut WriteBuffer<'_>,
        flush: FlushDecompress,
    ) -> io::Result<Status> {
        let prior_in = self.decompress.total_in();
        let prior_out = self.decompress.total_out();

        let status = self
            .decompress
            // Safety: We **trust** flate2 to not write uninitialized bytes into buffer
            .decompress_uninit(input.unwritten(), unsafe { output.unwritten_mut() }, flush)?;

        input.advance((self.decompress.total_in() - prior_in) as usize);
        // Safety: We **trust** flate2 to write bytes into buffer properly
        unsafe {
            output.assume_init_and_advance((self.decompress.total_out() - prior_out) as usize)
        };

        Ok(status)
    }
}

impl DecodeV2 for FlateDecoder {
    fn reinit(&mut self) -> io::Result<()> {
        self.decompress.reset(self.zlib_header);
        Ok(())
    }

    fn decode(
        &mut self,
        input: &mut PartialBuffer<&[u8]>,
        output: &mut WriteBuffer<'_>,
    ) -> io::Result<bool> {
        match self.decode(input, output, FlushDecompress::None)? {
            Status::Ok => Ok(false),
            Status::StreamEnd => Ok(true),
            Status::BufError => Err(io::Error::other("unexpected BufError")),
        }
    }

    fn flush(&mut self, output: &mut WriteBuffer<'_>) -> io::Result<bool> {
        self.decode(
            &mut PartialBuffer::new(&[][..]),
            output,
            FlushDecompress::Sync,
        )?;

        loop {
            let old_len = output.written_len();
            self.decode(
                &mut PartialBuffer::new(&[][..]),
                output,
                FlushDecompress::None,
            )?;
            if output.written_len() == old_len {
                break;
            }
        }

        Ok(!output.has_no_spare_space())
    }

    fn finish(&mut self, output: &mut WriteBuffer<'_>) -> io::Result<bool> {
        match self.decode(
            &mut PartialBuffer::new(&[][..]),
            output,
            FlushDecompress::Finish,
        )? {
            Status::Ok => Ok(false),
            Status::StreamEnd => Ok(true),
            // The decoder may only be waiting for more output space.
            Status::BufError if output.has_no_spare_space() => Ok(false),
            // The decoder waits for more input.
            Status::BufError => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "deflate stream did not finish",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::DeflateEncoder, Compression};
    use std::io::Write as _;

    /// The input can be used up while there is still output that does not fit into the buffer.
    #[test]
    fn finish_with_small_output_buffers() {
        for size in 1..2000 {
            let data = vec![7; size];
            let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(&data).unwrap();
            let compressed = encoder.finish().unwrap();

            let mut decoder = FlateDecoder::new(false);
            let mut input = PartialBuffer::new(&compressed[..]);
            let mut decoded = Vec::new();
            let mut finished = false;
            while !finished {
                let mut buf = [0; 16];
                let mut output = WriteBuffer::new_initialized(&mut buf);
                finished = if input.unwritten().is_empty() {
                    decoder.finish(&mut output).unwrap()
                } else {
                    DecodeV2::decode(&mut decoder, &mut input, &mut output).unwrap()
                };
                decoded.extend_from_slice(output.written());
            }
            assert_eq!(decoded, data);
        }
    }
}
