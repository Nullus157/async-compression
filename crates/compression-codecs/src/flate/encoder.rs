use crate::{flate::params::FlateEncoderParams, EncodeV2};
use compression_core::util::{PartialBuffer, WriteBuffer};
use flate2::{Compress, FlushCompress, Status};
use std::io;

// zlib recommends more than six bytes of output space for a sync flush.
const SYNC_SPACE: usize = 7;

#[derive(Debug)]
pub struct FlateEncoder {
    compress: Compress,
    // The compressor can be flushed even while staged bytes remain.
    flushed: bool,
    pending: [u8; SYNC_SPACE],
    pending_len: u8,
}

impl FlateEncoder {
    pub fn new(level: FlateEncoderParams, zlib_header: bool) -> Self {
        let level = flate2::Compression::from(level);
        Self {
            compress: Compress::new(level, zlib_header),
            flushed: true,
            pending: [0; SYNC_SPACE],
            pending_len: 0,
        }
    }

    /// The underlying compressor counts even bytes still staged for output.
    pub fn get_ref(&self) -> &Compress {
        &self.compress
    }

    /// Bytes written to output buffers, excluding any staged flush output.
    pub fn total_out(&self) -> u64 {
        self.compress.total_out() - u64::from(self.pending_len)
    }

    fn drain_pending(&mut self, output: &mut WriteBuffer<'_>) {
        let len = self.pending_len as usize;
        let copied = output.copy_unwritten_from(&mut PartialBuffer::new(&self.pending[..len]));
        self.pending.copy_within(copied..len, 0);
        self.pending_len -= copied as u8;
    }

    fn sync_flush(&mut self, output: &mut WriteBuffer<'_>) -> io::Result<bool> {
        self.encode(
            &mut PartialBuffer::new(&[][..]),
            output,
            FlushCompress::Sync,
        )?;

        loop {
            let old_len = output.written_len();
            self.encode(
                &mut PartialBuffer::new(&[][..]),
                output,
                FlushCompress::None,
            )?;
            if output.written_len() == old_len {
                break;
            }
        }

        self.flushed = !output.has_no_spare_space();
        Ok(self.flushed)
    }

    fn encode(
        &mut self,
        input: &mut PartialBuffer<&[u8]>,
        output: &mut WriteBuffer<'_>,
        flush: FlushCompress,
    ) -> io::Result<Status> {
        let prior_in = self.compress.total_in();
        let prior_out = self.compress.total_out();

        let status = self
            .compress
            // Safety: We **trust** flate2 to not write uninitialized bytes into buffer
            .compress_uninit(input.unwritten(), unsafe { output.unwritten_mut() }, flush)?;

        input.advance((self.compress.total_in() - prior_in) as usize);
        // Safety: We **trust** flate2 to write bytes properly into buffer
        unsafe { output.assume_init_and_advance((self.compress.total_out() - prior_out) as usize) };

        Ok(status)
    }
}

impl EncodeV2 for FlateEncoder {
    fn encode(
        &mut self,
        input: &mut PartialBuffer<&[u8]>,
        output: &mut WriteBuffer<'_>,
    ) -> io::Result<()> {
        if self.pending_len != 0 {
            self.drain_pending(output);
            if output.has_no_spare_space() || input.unwritten().is_empty() {
                return Ok(());
            }
        }
        self.flushed = false;
        match self.encode(input, output, FlushCompress::None)? {
            Status::Ok => Ok(()),
            Status::StreamEnd => unreachable!(),
            Status::BufError => Err(io::Error::other("unexpected BufError")),
        }
    }

    fn flush(&mut self, output: &mut WriteBuffer<'_>) -> io::Result<bool> {
        if self.pending_len != 0 {
            self.drain_pending(output);
        }
        // We need to keep track of whether we've already flushed otherwise we'll just keep writing
        // out sync blocks continuously and probably never complete flushing.
        if self.flushed {
            return Ok(self.pending_len == 0);
        }

        if output.has_no_spare_space() {
            return Ok(false);
        }

        // With less room, retries can keep filling the buffer with empty blocks.
        if output.capacity() - output.written_len() >= SYNC_SPACE {
            return self.sync_flush(output);
        }

        // A Sync that only drains pending compressed data can return with
        // space left without flushing the input. Drain it first.
        self.encode(
            &mut PartialBuffer::new(&[][..]),
            output,
            FlushCompress::None,
        )?;
        if output.has_no_spare_space() {
            return Ok(false);
        }

        let mut buf = [0; SYNC_SPACE];
        let mut staged = WriteBuffer::new_initialized(&mut buf);
        self.sync_flush(&mut staged)?;
        self.pending_len = staged.written_len() as u8;
        self.pending = buf;
        self.drain_pending(output);
        Ok(self.flushed && self.pending_len == 0)
    }

    fn finish(&mut self, output: &mut WriteBuffer<'_>) -> io::Result<bool> {
        if self.pending_len != 0 {
            self.drain_pending(output);
            if output.has_no_spare_space() {
                return Ok(false);
            }
        }
        self.flushed = false;
        match self.encode(
            &mut PartialBuffer::new(&[][..]),
            output,
            FlushCompress::Finish,
        )? {
            Status::Ok => Ok(false),
            Status::StreamEnd => Ok(true),
            Status::BufError => Err(io::Error::other("unexpected BufError")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use compression_core::Level;
    use std::io::Read;

    #[test]
    fn encode_and_finish_drain_interrupted_flush() {
        let mut encoder = FlateEncoder::new(Level::Default.into(), false);
        let mut buf = [0; 64];
        let mut input = PartialBuffer::new(&b"hello"[..]);
        let mut output = WriteBuffer::new_initialized(&mut buf[..1]);
        EncodeV2::encode(&mut encoder, &mut input, &mut output).unwrap();
        assert!(input.unwritten().is_empty());
        assert!(!encoder.flush(&mut output).unwrap());

        let mut next = PartialBuffer::new(&b"more"[..]);
        let mut output = WriteBuffer::new_initialized(&mut buf[1..2]);
        EncodeV2::encode(&mut encoder, &mut next, &mut output).unwrap();
        assert_eq!(output.written_len(), 1);
        assert_eq!(next.written_len(), 0);

        let mut output = WriteBuffer::new_initialized(&mut buf[2..]);
        assert!(encoder.finish(&mut output).unwrap());
        let len = 2 + output.written_len();
        let mut decoded = Vec::new();
        flate2::read::DeflateDecoder::new(&buf[..len])
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, b"hello");
    }
}
