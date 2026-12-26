//! Errors of the inner reader must not discard output that was already produced, so that it can be
//! read before the error and that reading can go on after a temporary error.

use std::{
    io::{self, ErrorKind},
    pin::Pin,
    task::{Context, Poll},
};

/// Returns an error after every chunk.
struct FailingReader {
    data: Vec<u8>,
    pos: usize,
    fail: bool,
}

impl FailingReader {
    const CHUNK: usize = 1000;

    fn new(data: &[u8]) -> Self {
        Self {
            data: data.to_vec(),
            pos: 0,
            fail: false,
        }
    }

    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if std::mem::take(&mut self.fail) {
            return Err(ErrorKind::TimedOut.into());
        }
        let end = (self.pos / Self::CHUNK + 1) * Self::CHUNK;
        Ok(&self.data[self.pos..end.min(self.data.len())])
    }

    fn consume(&mut self, amt: usize) {
        self.pos += amt;
        self.fail = amt > 0 && self.pos % Self::CHUNK == 0;
    }
}

impl ::tokio::io::AsyncRead for FailingReader {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut ::tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        unimplemented!()
    }
}

impl ::tokio::io::AsyncBufRead for FailingReader {
    fn poll_fill_buf(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        Poll::Ready(self.get_mut().fill_buf())
    }

    fn consume(self: Pin<&mut Self>, amt: usize) {
        self.get_mut().consume(amt)
    }
}

impl ::futures::io::AsyncRead for FailingReader {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        _: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        unimplemented!()
    }
}

impl ::futures::io::AsyncBufRead for FailingReader {
    fn poll_fill_buf(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        Poll::Ready(self.get_mut().fill_buf())
    }

    fn consume(self: Pin<&mut Self>, amt: usize) {
        self.get_mut().consume(amt)
    }
}

fn data() -> Vec<u8> {
    (0..50_000).map(|_| rand::random_range(0..16)).collect()
}

macro_rules! tests {
    ($runtime:ident) => {
        mod $runtime {
            use super::{data, FailingReader};
            use ::$runtime::io::{AsyncRead, AsyncReadExt as _};
            use async_compression::$runtime::bufread::{GzipDecoder, GzipEncoder};
            use std::io::{ErrorKind, Read as _};

            /// Reads to the end, ignoring the errors. Returns the data and the number of errors.
            fn read_all(mut reader: impl AsyncRead + Unpin) -> (Vec<u8>, usize) {
                ::futures::executor::block_on(async {
                    let mut output = Vec::new();
                    let mut errors = 0;
                    let mut buffer = [0; 8192];
                    loop {
                        match reader.read(&mut buffer).await {
                            Ok(0) => return (output, errors),
                            Ok(len) => output.extend_from_slice(&buffer[..len]),
                            Err(err) => {
                                assert_eq!(err.kind(), ErrorKind::TimedOut);
                                errors += 1;
                            }
                        }
                    }
                })
            }

            #[test]
            #[ntest::timeout(5000)]
            fn decoder() {
                let data = data();
                let mut compressed = Vec::new();
                flate2::read::GzEncoder::new(&data[..], flate2::Compression::fast())
                    .read_to_end(&mut compressed)
                    .unwrap();

                let (output, errors) = read_all(GzipDecoder::new(FailingReader::new(&compressed)));
                assert!(output == data);
                assert_eq!(errors, compressed.len() / FailingReader::CHUNK);
            }

            #[test]
            #[ntest::timeout(5000)]
            fn encoder() {
                let data = data();
                let (compressed, errors) = read_all(GzipEncoder::new(FailingReader::new(&data)));
                assert_eq!(errors, data.len() / FailingReader::CHUNK);

                let mut output = Vec::new();
                flate2::read::GzDecoder::new(&compressed[..])
                    .read_to_end(&mut output)
                    .unwrap();
                assert!(output == data);
            }
        }
    };
}

tests!(futures);
tests!(tokio);
