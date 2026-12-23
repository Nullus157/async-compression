#[macro_use]
mod utils;

test_cases!(lzma);

/// After a flush everything that can be decoded from the input so far has to be written.
#[cfg(feature = "tokio")]
#[test]
#[ntest::timeout(10000)]
fn write_decoder_flush_writes_all_decoded_data() {
    use ::tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use utils::{algos::lzma::sync, block_on};

    let zeros = 300_000;
    let mut data = vec![0; zeros];
    data.extend((0..10_000).map(|_| rand::random::<u8>()));
    let compressed = sync::compress(&data);

    block_on(async {
        // Input after which the most output is pending depends on the encoder, so try them all.
        for cut in 1..400 {
            let mut decoder = async_compression::tokio::write::LzmaDecoder::new(Vec::new());
            decoder.write_all(&compressed[..cut]).await.unwrap();
            decoder.flush().await.unwrap();
            let flushed = decoder.get_ref().len();

            // The reader returns everything it can decode before it reports the missing input.
            let mut reader =
                async_compression::tokio::bufread::LzmaDecoder::new(&compressed[..cut]);
            let mut expected = Vec::new();
            reader.read_to_end(&mut expected).await.unwrap_err();
            assert_eq!(flushed, expected.len(), "after {cut} bytes");

            decoder.flush().await.unwrap();
            let err = decoder.shutdown().await.unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);

            let mut decoder = async_compression::tokio::write::LzmaDecoder::new(Vec::new());
            decoder.write_all(&compressed[..cut]).await.unwrap();
            decoder.flush().await.unwrap();
            decoder.flush().await.unwrap();
            decoder.write_all(&compressed[cut..]).await.unwrap();
            decoder.shutdown().await.unwrap();
            assert!(decoder.into_inner() == data);
        }
    });
}
