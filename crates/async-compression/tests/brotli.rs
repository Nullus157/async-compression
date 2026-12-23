use compression_codecs::brotli::params::EncoderParams;

#[macro_use]
mod utils;

test_cases!(brotli);

#[test]
pub fn brotli_params() {
    let _ = EncoderParams::default();
}

/// After a flush everything that can be decoded from the input so far has to be written.
#[cfg(feature = "tokio")]
#[test]
#[ntest::timeout(1000)]
fn write_decoder_flush_writes_all_decoded_data() {
    use ::tokio::io::AsyncWriteExt as _;
    use utils::{algos::brotli::sync, block_on};

    // Highly compressible, then random: the stream can be cut after all of the zeros.
    let zeros = 300_000;
    let mut data = vec![0; zeros];
    data.extend((0..10_000).map(|_| rand::random::<u8>()));
    let compressed = sync::compress(&data);
    let cut = compressed.len() - 5_000;

    block_on(async {
        let mut decoder = async_compression::tokio::write::BrotliDecoder::new(Vec::new());
        decoder.write_all(&compressed[..cut]).await.unwrap();
        decoder.flush().await.unwrap();
        let flushed = decoder.get_ref().len();
        assert!(flushed >= zeros, "only {} bytes after flush", flushed);
        assert_eq!(decoder.get_ref()[..], data[..flushed]);

        decoder.write_all(&compressed[cut..]).await.unwrap();
        decoder.shutdown().await.unwrap();
        assert!(decoder.into_inner() == data);

        // The same goes for the error at the end of a truncated stream.
        let mut decoder = async_compression::tokio::write::BrotliDecoder::new(Vec::new());
        decoder.write_all(&compressed[..cut]).await.unwrap();
        let err = decoder.shutdown().await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
        assert!(decoder.get_ref().len() >= zeros);
    });
}
