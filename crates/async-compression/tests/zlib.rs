#[macro_use]
mod utils;

test_cases!(zlib);

#[cfg(feature = "tokio")]
#[test]
#[ntest::timeout(1000)]
fn truncated_stream_is_unexpected_eof() {
    use std::io::ErrorKind;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use utils::{algos::zlib::sync, block_on};

    // Highly compressible, so that there is more output than fits into the internal buffers.
    let data = vec![7; 100_000];
    let compressed = sync::compress(&data);

    for len in 0..compressed.len() {
        block_on(async {
            let mut decoder =
                async_compression::tokio::bufread::ZlibDecoder::new(&compressed[..len]);
            let mut output = Vec::new();
            let err = decoder.read_to_end(&mut output).await.unwrap_err();
            assert_eq!(err.kind(), ErrorKind::UnexpectedEof, "len {len}");
            assert!(data.starts_with(&output));

            let mut decoder = async_compression::tokio::write::ZlibDecoder::new(Vec::new());
            decoder.write_all(&compressed[..len]).await.unwrap();
            let err = decoder.shutdown().await.unwrap_err();
            assert_eq!(err.kind(), ErrorKind::UnexpectedEof, "len {len}");
            assert!(data.starts_with(decoder.get_ref()));
        });
    }
}
