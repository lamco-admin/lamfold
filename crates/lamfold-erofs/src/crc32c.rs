//! CRC-32C (Castagnoli), the superblock checksum.

/// The reflected form of the Castagnoli polynomial 0x1EDC6F41.
const POLY: u32 = 0x82F6_3B78;

const TABLE: [u32; 256] = build_table();

const fn build_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut bit = 0;
        while bit < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ POLY } else { c >> 1 };
            bit += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

/// Fold `data` into a running CRC. EROFS starts at `!0` and applies no final
/// inversion, unlike the CRC-32C of iSCSI and ext4 metadata.
pub(crate) fn update(crc: u32, data: &[u8]) -> u32 {
    data.iter().fold(crc, |c, &b| {
        TABLE[usize::from((c ^ u32::from(b)) as u8)] ^ (c >> 8)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_standard_check_value() {
        // The CRC-32C check value for "123456789" is 0xE3069283 with the usual
        // initial and final inversion.
        assert_eq!(!update(!0, b"123456789"), 0xE306_9283);
        assert_eq!(!update(!0, b""), 0);
    }

    #[test]
    fn chunking_does_not_change_the_result() {
        let data: alloc::vec::Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
        let whole = update(!0, &data);
        let (a, b) = data.split_at(333);
        assert_eq!(update(update(!0, a), b), whole);
    }
}
