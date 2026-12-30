#[macro_use]
mod utils;

test_cases!(gzip);

#[allow(unused)]
use utils::{algos::gzip::sync, InputStream};

#[cfg(feature = "futures-io")]
use utils::algos::gzip::futures::bufread;

#[allow(unused)]
fn compress_with_header(data: &[u8]) -> Vec<u8> {
    use flate2::{Compression, GzBuilder};
    use std::io::Write;

    let mut bytes = Vec::new();
    {
        let mut gz = GzBuilder::new()
            .filename("hello_world.txt")
            .comment("test file, please delete")
            .extra(vec![1, 2, 3, 4])
            .write(&mut bytes, Compression::fast());

        gz.write_all(data).unwrap();
    }

    bytes
}

#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn gzip_bufread_decompress_with_extra_header() {
    let bytes = compress_with_header(&[1, 2, 3, 4, 5, 6]);

    let input = InputStream::from(vec![bytes]);
    let output = bufread::decompress(bufread::from(&input));

    assert_eq!(output, &[1, 2, 3, 4, 5, 6][..]);
}

#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn gzip_bufread_chunks_decompress_with_extra_header() {
    let bytes = compress_with_header(&[1, 2, 3, 4, 5, 6]);

    let input = InputStream::from(bytes.chunks(2));
    let output = bufread::decompress(bufread::from(&input));

    assert_eq!(output, &[1, 2, 3, 4, 5, 6][..]);
}

#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn gzip_bufread_chunks_compress_flushes_when_reader_pending() {
    use crate::utils::block_on;
    use async_compression::futures::bufread::GzipEncoder;
    use futures::AsyncRead;
    use futures::AsyncReadExt;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::task::{Context, Poll};

    struct Input {
        remaining: usize,
        chunks_sent: Arc<AtomicUsize>,
        chunks_received: Arc<AtomicUsize>,
    }

    impl AsyncRead for Input {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &mut [u8],
        ) -> Poll<std::io::Result<usize>> {
            if self.chunks_received.load(Ordering::Relaxed)
                < self.chunks_sent.load(Ordering::Relaxed)
            {
                Poll::Pending
            } else {
                let bytes = b"X".repeat(buf.len().min(64).min(self.remaining));
                buf[..bytes.len()].copy_from_slice(&bytes);
                let this = self.get_mut();
                this.remaining -= bytes.len();
                this.chunks_sent.fetch_add(1, Ordering::Relaxed);
                Poll::Ready(Ok(bytes.len()))
            }
        }
    }

    let chunks_sent = Arc::new(AtomicUsize::new(0));
    let chunks_received = Arc::new(AtomicUsize::new(0));

    let input = futures::io::BufReader::new(Input {
        remaining: 4 * 1024,
        chunks_sent: Arc::clone(&chunks_sent),
        chunks_received: Arc::clone(&chunks_received),
    });

    let mut encoder = GzipEncoder::new(input);

    let mut encoded_buffer: [u8; 64] = [0; 64];

    block_on(async {
        while let Ok(read) = encoder.read(&mut encoded_buffer).await {
            if read == 0 {
                break;
            }
            chunks_received.fetch_add(1, Ordering::Relaxed);
        }
    });

    assert_eq!(
        chunks_sent.load(Ordering::Relaxed),
        chunks_received.load(Ordering::Relaxed)
    );
}

#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn gzip_bufread_chunks_decompress_without_footer_emits_all_payload() {
    use flate2::bufread::GzDecoder;
    use std::io::Read;

    let mut bytes = compress_with_header(&[1, 2, 3, 4, 5, 6]);

    // Remove the footer.
    bytes.truncate(bytes.len() - 8);

    let mut decoder = GzDecoder::new(bytes.as_slice());

    let mut output = vec![];
    let result = decoder.read_to_end(&mut output);

    assert!(result.is_err());
    assert_eq!(output, &[1, 2, 3, 4, 5, 6][..]);
}

/// Yields `data` once and then stays pending, modelling a live HTTP body that neither ends nor
/// sends more bytes.
#[cfg(feature = "futures-io")]
struct StalledReader {
    data: Vec<u8>,
    pos: usize,
}

#[cfg(feature = "futures-io")]
impl futures::io::AsyncRead for StalledReader {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &mut [u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        if this.pos == this.data.len() {
            return std::task::Poll::Pending;
        }
        let n = (this.data.len() - this.pos).min(buf.len());
        buf[..n].copy_from_slice(&this.data[this.pos..this.pos + n]);
        this.pos += n;
        std::task::Poll::Ready(Ok(n))
    }
}

#[cfg(feature = "futures-io")]
impl futures::io::AsyncBufRead for StalledReader {
    fn poll_fill_buf(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<&[u8]>> {
        let this = self.get_mut();
        if this.pos == this.data.len() {
            return std::task::Poll::Pending;
        }
        std::task::Poll::Ready(Ok(&this.data[this.pos..]))
    }

    fn consume(self: std::pin::Pin<&mut Self>, amt: usize) {
        let this = self.get_mut();
        this.pos = (this.pos + amt).min(this.data.len());
    }
}

/// The input was encoded over several small reads by the time the reader is pending, it must still
/// be flushed.
#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn bufread_small_reads_flush_when_reader_pending() {
    use futures::{io::AsyncReadExt as _, FutureExt as _};
    use std::io::Read as _;

    let data: Vec<u8> = (0..100_000)
        .map(|_| b"abcdefgh"[rand::random::<u8>() as usize % 8])
        .collect();
    let mut encoder = bufread::Encoder::new(StalledReader {
        data: data.clone(),
        pos: 0,
    });

    let mut compressed = Vec::new();
    let mut chunk = [0; 64];
    while let Some(read) = encoder.read(&mut chunk).now_or_never() {
        compressed.extend_from_slice(&chunk[..read.unwrap()]);
    }

    let mut output = Vec::new();
    let result = flate2::bufread::GzDecoder::new(&compressed[..]).read_to_end(&mut output);
    assert!(result.is_err(), "the stream must not be finished");
    assert!(output == data, "only {} bytes were flushed", output.len());
}

/// A gzip member followed by bytes too short to complete a header, on a stream that never ends.
/// The bytes already contradict the magic, so decoding must fail instead of waiting for more.
#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn bufread_multiple_members_rejects_short_invalid_header() {
    use futures::{executor::block_on, io::AsyncReadExt as _};

    let mut compressed = sync::compress(&[1, 2, 3, 4, 5, 6]);
    compressed.extend_from_slice(b"ZZ");

    let mut decoder = bufread::Decoder::new(StalledReader {
        data: compressed,
        pos: 0,
    });
    decoder.multiple_members(true);

    let mut output = Vec::new();
    assert!(block_on(decoder.read_to_end(&mut output)).is_err());
}

/// Sets FHCRC on a gzip member whose header is `header_len` bytes long and inserts the CRC16.
#[allow(unused)]
fn with_header_crc(mut bytes: Vec<u8>, header_len: usize) -> Vec<u8> {
    bytes[3] |= 0b0000_0010;
    let mut crc = flate2::Crc::new();
    crc.update(&bytes[..header_len]);
    let crc16 = crc.sum().to_le_bytes();
    bytes.splice(header_len..header_len, crc16[..2].iter().copied());
    bytes
}

#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn gzip_bufread_decompress_with_header_crc() {
    let bytes = with_header_crc(sync::compress(&[1, 2, 3, 4, 5, 6]), 10);
    assert_eq!(sync::decompress(&bytes), &[1, 2, 3, 4, 5, 6][..]);

    let input = InputStream::from(vec![bytes]);
    let output = bufread::decompress(bufread::from(&input));

    assert_eq!(output, &[1, 2, 3, 4, 5, 6][..]);
}

#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn gzip_bufread_chunks_decompress_with_extra_header_and_header_crc() {
    let header_len = 10 + 2 + 4 + "hello_world.txt\0".len() + "test file, please delete\0".len();
    let bytes = with_header_crc(compress_with_header(&[1, 2, 3, 4, 5, 6]), header_len);
    assert_eq!(sync::decompress(&bytes), &[1, 2, 3, 4, 5, 6][..]);

    let input = InputStream::from(bytes.chunks(1));
    let output = bufread::decompress(bufread::from(&input));

    assert_eq!(output, &[1, 2, 3, 4, 5, 6][..]);
}

#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn gzip_bufread_decompress_rejects_wrong_header_crc() {
    use futures::{executor::block_on, io::AsyncReadExt as _};

    let mut bytes = with_header_crc(sync::compress(&[1, 2, 3, 4, 5, 6]), 10);
    bytes[10] ^= 0xff;

    let input = InputStream::from(vec![bytes]);
    let mut decoder = bufread::Decoder::new(bufread::from(&input));

    let mut output = Vec::new();
    let err = block_on(decoder.read_to_end(&mut output)).unwrap_err();
    assert_eq!(err.to_string(), "CRC computed for header does not match");
}

#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn futures_gzip_rejects_reserved_flags() {
    use futures::{executor::block_on, io::AsyncReadExt as _};

    for flag in [0, 1, 0x20, 0x40, 0x80, 0xe0] {
        let mut bytes = sync::compress(b"gzip flags");
        bytes[3] = flag;
        for chunk_size in [1, bytes.len()] {
            let input = InputStream::from(bytes.chunks(chunk_size));
            let mut decoder = bufread::Decoder::new(bufread::from(&input));
            let mut output = Vec::new();
            let result = block_on(decoder.read_to_end(&mut output));
            if flag <= 1 {
                result.unwrap();
                assert_eq!(output, b"gzip flags");
            } else {
                assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
                assert!(output.is_empty());
            }
        }
    }
}

#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "tokio")]
fn tokio_gzip_rejects_reserved_flags() {
    use tokio::io::AsyncReadExt as _;
    use utils::{algos::gzip::tokio::bufread, block_on};

    for flag in [0, 1, 0x20, 0x40, 0x80, 0xe0] {
        let mut bytes = sync::compress(b"gzip flags");
        bytes[3] = flag;
        for chunk_size in [1, bytes.len()] {
            let input = InputStream::from(bytes.chunks(chunk_size));
            let mut decoder = bufread::Decoder::new(bufread::from(&input));
            let mut output = Vec::new();
            let result = block_on(decoder.read_to_end(&mut output));
            if flag <= 1 {
                result.unwrap();
                assert_eq!(output, b"gzip flags");
            } else {
                assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
                assert!(output.is_empty());
            }
        }
    }
}

#[test]
#[cfg(feature = "futures-io")]
fn futures_gzip_rejects_incomplete_reserved_flags() {
    use futures::{io::AsyncReadExt as _, FutureExt as _};

    for flag in [0, 1, 0x1f, 0x20, 0x40, 0x80, 0xe0, 0xff] {
        let mut header = [0; 10];
        header[..3].copy_from_slice(&[0x1f, 0x8b, 0x08]);
        header[3] = flag;
        for header_len in 4..10 {
            for multiple_members in [false, true] {
                let mut bytes = if multiple_members {
                    sync::compress(b"first member")
                } else {
                    Vec::new()
                };
                bytes.extend_from_slice(&header[..header_len]);
                for chunk_size in [1, bytes.len()] {
                    let input = futures::io::BufReader::with_capacity(
                        chunk_size,
                        StalledReader {
                            data: bytes.clone(),
                            pos: 0,
                        },
                    );
                    let mut decoder = bufread::Decoder::new(input);
                    decoder.multiple_members(multiple_members);
                    let mut output = Vec::new();
                    let result = decoder.read_to_end(&mut output).now_or_never();
                    if flag & 0xe0 == 0 {
                        assert!(result.is_none(), "valid incomplete headers need more input");
                    } else {
                        let error = result
                            .expect("reserved flags must fail without waiting for more input")
                            .unwrap_err();
                        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
                    }
                }
            }
        }
    }
}

#[test]
#[cfg(feature = "tokio")]
fn write_decoder_inner_error_after_partial_write() {
    use async_compression::tokio::write::GzipDecoder;
    use std::io::{Cursor, ErrorKind};
    use tokio::io::AsyncWriteExt;

    utils::block_on(async {
        let data = vec![42; 50_000];
        let compressed = sync::compress(&data);
        let mut output = vec![0; data.len()];
        let (first, rest) = output.split_at_mut(1000);
        let mut decoder = GzipDecoder::new(Cursor::new(first));

        // Filling the cursor should report the input consumed before the write error.
        let n = decoder.write(&compressed).await.unwrap();
        assert!(n > 0 && n < compressed.len());
        *decoder.get_mut() = Cursor::new(rest);
        assert_eq!(
            decoder.flush().await.unwrap_err().kind(),
            ErrorKind::WriteZero
        );
        decoder.write_all(&compressed[n..]).await.unwrap();
        decoder.shutdown().await.unwrap();
        assert!(output == data);
    });
}

#[test]
#[cfg(feature = "futures-io")]
fn write_encoder_inner_error_after_partial_write() {
    use async_compression::futures::write::GzipEncoder;
    use futures::io::{AsyncWriteExt, Cursor};
    use std::io::ErrorKind;

    utils::block_on(async {
        let input: Vec<u8> = (0..65_536).map(|_| rand::random()).collect();
        for next in ["write", "empty write", "flush", "close"] {
            let mut output = vec![0; input.len() * 2];
            let (first, rest) = output.split_at_mut(1000);
            let mut encoder = GzipEncoder::new(Cursor::new(first));
            let n = encoder.write(&input).await.unwrap();
            assert!(n > 0 && n < input.len());

            // Restore space so only the deferred error can fire.
            *encoder.get_mut() = Cursor::new(rest);
            let result = match next {
                "write" => encoder.write(&input[n..]).await.map(|_| ()),
                "empty write" => encoder.write(&[]).await.map(|_| ()),
                "flush" => encoder.flush().await,
                "close" => encoder.close().await,
                _ => unreachable!(),
            };
            assert_eq!(result.unwrap_err().kind(), ErrorKind::WriteZero);
            assert_eq!(encoder.get_ref().position(), 0);

            encoder.write_all(&input[n..]).await.unwrap();
            encoder.close().await.unwrap();
            let len = 1000 + encoder.into_inner().position() as usize;
            assert!(sync::decompress(&output[..len]) == input);
        }
    });
}

#[test]
#[cfg(feature = "futures-io")]
fn write_encoder_inner_error_without_progress() {
    use async_compression::futures::write::GzipEncoder;
    use futures::io::{AsyncWriteExt, Cursor};
    use std::io::ErrorKind;

    utils::block_on(async {
        let mut encoder = GzipEncoder::new(Cursor::new(&mut [][..]));
        encoder.write_all(b"a").await.unwrap();
        // The gzip header must be drained before the next byte can be encoded.
        assert_eq!(
            encoder.write(b"b").await.unwrap_err().kind(),
            ErrorKind::WriteZero
        );
    });
}
