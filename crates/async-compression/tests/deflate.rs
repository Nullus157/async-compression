#[macro_use]
mod utils;

test_cases!(deflate);

#[cfg(feature = "tokio")]
#[test]
#[ntest::timeout(1000)]
fn small_reads_with_pending_input() {
    use tokio::io::AsyncReadExt;
    use utils::algos::deflate::{sync, tokio::bufread};

    for (level, size) in [
        (utils::Level::Default, 1),
        (utils::Level::Precise(0), 4),
        (utils::Level::Precise(0), 10),
    ] {
        let input = utils::InputStream::from([b"0123456789".as_slice(), b"next"]);
        let encoder = bufread::Encoder::with_quality(bufread::from(&input), level);
        utils::pin_mut!(encoder);
        let mut compressed = Vec::new();
        let mut buf = [0; 10];
        loop {
            let n = utils::block_on(encoder.read(&mut buf[..size])).unwrap();
            if n == 0 {
                break;
            }
            compressed.extend_from_slice(&buf[..n]);
            assert!(compressed.len() < 128);
            assert_eq!(encoder.total_out(), compressed.len() as u64);
        }
        assert_eq!(sync::decompress(&compressed), input.bytes());
    }
}
