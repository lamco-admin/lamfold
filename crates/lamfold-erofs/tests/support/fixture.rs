//! Fixtures are stored zstd-compressed (`NAME.zst`); `fixture!("NAME")` embeds
//! the compressed bytes and hands back the decoded image as a `&'static [u8]`,
//! decoded once per call site. Included with `#[path]` by every test that reads
//! an image.

// A test file whose codec feature is off leaves all of this unused.
#![allow(dead_code, unused_macros)]

use std::sync::OnceLock;

pub fn unzst(packed: &[u8]) -> Vec<u8> {
    use ruzstd::io::Read as _;
    let mut dec = ruzstd::decoding::StreamingDecoder::new(packed).unwrap();
    let mut out = Vec::new();
    let mut chunk = vec![0u8; 1 << 16];
    loop {
        let n = dec.read(&mut chunk).unwrap();
        if n == 0 {
            return out;
        }
        out.extend_from_slice(&chunk[..n]);
    }
}

pub fn decode_once(cell: &'static OnceLock<Vec<u8>>, packed: &[u8]) -> &'static [u8] {
    cell.get_or_init(|| unzst(packed)).as_slice()
}

macro_rules! fixture {
    ($name:literal) => {{
        static CELL: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        $crate::fixture::decode_once(
            &CELL,
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/",
                $name,
                ".zst"
            )),
        )
    }};
}
