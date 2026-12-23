#[allow(unused)]
use futures::{executor::block_on, io::AsyncReadExt};

#[macro_use]
mod utils;

test_cases!(xz);

#[cfg(feature = "xz-parallel")]
test_cases!(xz_parallel);

#[allow(unused)]
use utils::{algos::xz::sync, InputStream};

#[cfg(feature = "futures-io")]
use utils::algos::xz::futures::{bufread, read};

/// After a flush everything that can be decoded from the input so far has to be written.
#[cfg(feature = "tokio")]
#[test]
#[ntest::timeout(10000)]
fn write_decoder_flush_writes_all_decoded_data() {
    use ::tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use utils::{algos::xz::sync, block_on};

    let zeros = 300_000;
    let mut data = vec![0; zeros];
    data.extend((0..10_000).map(|_| rand::random::<u8>()));
    let compressed = sync::compress(&data);

    block_on(async {
        // Input after which the most output is pending depends on the encoder, so try them all.
        for cut in 1..400 {
            let mut decoder = async_compression::tokio::write::XzDecoder::new(Vec::new());
            decoder.write_all(&compressed[..cut]).await.unwrap();
            decoder.flush().await.unwrap();
            let flushed = decoder.get_ref().len();

            // The reader returns everything it can decode before it reports the missing input.
            let mut reader = async_compression::tokio::bufread::XzDecoder::new(&compressed[..cut]);
            let mut expected = Vec::new();
            reader.read_to_end(&mut expected).await.unwrap_err();
            assert_eq!(flushed, expected.len(), "after {cut} bytes");

            decoder.flush().await.unwrap();
            let err = decoder.shutdown().await.unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);

            let mut decoder = async_compression::tokio::write::XzDecoder::new(Vec::new());
            decoder.write_all(&compressed[..cut]).await.unwrap();
            decoder.flush().await.unwrap();
            decoder.flush().await.unwrap();
            decoder.write_all(&compressed[cut..]).await.unwrap();
            decoder.shutdown().await.unwrap();
            assert!(decoder.into_inner() == data);
        }
    });
}

/// Truncated (or empty) input used to be reported as `OutOfMemory`.
#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn bufread_truncated_is_unexpected_eof() {
    let compressed = sync::compress(&[7; 1000]);

    for len in 0..compressed.len() {
        let input = InputStream::from(vec![compressed[..len].to_vec()]);
        let mut decoder = bufread::Decoder::new(bufread::from(&input));

        let mut output = Vec::new();
        let err = block_on(decoder.read_to_end(&mut output)).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof, "len {len}");
    }
}

#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn bufread_multiple_members_with_padding() {
    let compressed = [
        sync::compress(&[1, 2, 3, 4, 5, 6]),
        vec![0, 0, 0, 0],
        sync::compress(&[6, 5, 4, 3, 2, 1]),
        vec![0, 0, 0, 0],
    ]
    .join(&[][..]);

    let input = InputStream::from(vec![compressed]);

    let mut decoder = bufread::Decoder::new(bufread::from(&input));
    decoder.multiple_members(true);
    let output = read::to_vec(decoder);

    assert_eq!(output, &[1, 2, 3, 4, 5, 6, 6, 5, 4, 3, 2, 1][..]);
}

#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn bufread_multiple_members_with_invalid_padding() {
    let compressed = [
        sync::compress(&[1, 2, 3, 4, 5, 6]),
        vec![0, 0, 0],
        sync::compress(&[6, 5, 4, 3, 2, 1]),
        vec![0, 0, 0, 0],
    ]
    .join(&[][..]);

    let input = InputStream::from(vec![compressed]);

    let mut decoder = bufread::Decoder::new(bufread::from(&input));
    decoder.multiple_members(true);

    let mut output = Vec::new();
    assert!(block_on(decoder.read_to_end(&mut output)).is_err());
}

#[cfg(feature = "futures-io")]
fn decode_members(chunks: Vec<Vec<u8>>) -> std::io::Result<Vec<u8>> {
    let input = InputStream::from(chunks);
    let mut decoder = bufread::Decoder::new(bufread::from(&input));
    decoder.multiple_members(true);

    let mut output = Vec::new();
    block_on(decoder.read_to_end(&mut output)).map(|_| output)
}

/// Where the reads split the padding must not matter.
#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn bufread_multiple_members_with_split_padding() {
    let first = sync::compress(&[1, 2, 3, 4, 5, 6]);
    let second = sync::compress(&[6, 5, 4, 3, 2, 1]);

    for padding in 0..=9 {
        let compressed = [&first[..], &vec![0; padding], &second[..]].concat();

        for split in 0..=padding {
            let (head, tail) = compressed.split_at(first.len() + split);
            let result = decode_members(vec![head.to_vec(), tail.to_vec()]);

            if padding % 4 == 0 {
                assert_eq!(
                    result.unwrap(),
                    &[1, 2, 3, 4, 5, 6, 6, 5, 4, 3, 2, 1][..],
                    "{} bytes of padding split at {}",
                    padding,
                    split
                );
            } else {
                assert!(
                    result.is_err(),
                    "{} bytes of padding split at {}",
                    padding,
                    split
                );
            }
        }
    }
}

#[test]
#[ntest::timeout(1000)]
#[cfg(feature = "futures-io")]
fn bufread_trailing_padding() {
    let stream = sync::compress(&[1, 2, 3, 4, 5, 6]);

    for padding in 0..=9 {
        let whole = [&stream[..], &vec![0; padding]].concat();
        let mut bytewise = vec![stream.clone()];
        bytewise.extend(vec![vec![0]; padding]);

        for chunks in [vec![whole], bytewise] {
            let result = decode_members(chunks);
            assert_eq!(result.is_ok(), padding % 4 == 0, "{padding}: {result:?}");
        }
    }
}
