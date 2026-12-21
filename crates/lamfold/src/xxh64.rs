//! XXH64 with seed 0, the hash behind a zstd frame's content checksum.
//!
//! Written here so the zstd frame checks need no dependency. The tests check it
//! against the checksums the `zstd` tool 1.5.7 wrote for known inputs, and the
//! integration tests against every frame of the zstd corpus.

const P1: u64 = 0x9E37_79B1_85EB_CA87;
const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const P3: u64 = 0x1656_67B1_9E37_79F9;
const P4: u64 = 0x85EB_CA77_C2B2_AE63;
const P5: u64 = 0x27D4_EB2F_1656_67C5;

const STRIPE: usize = 32;

fn round(acc: u64, lane: u64) -> u64 {
    acc.wrapping_add(lane.wrapping_mul(P2))
        .rotate_left(31)
        .wrapping_mul(P1)
}

fn merge(acc: u64, lane: u64) -> u64 {
    (acc ^ round(0, lane)).wrapping_mul(P1).wrapping_add(P4)
}

fn lane64(b: &[u8; 8]) -> u64 {
    u64::from_le_bytes(*b)
}

/// A running XXH64. Feed it the decoded output as it is produced.
pub(crate) struct Xxh64 {
    acc: [u64; 4],
    pending: [u8; STRIPE],
    pending_len: usize,
    total: u64,
}

impl Xxh64 {
    pub(crate) fn new() -> Xxh64 {
        Xxh64 {
            acc: [P1.wrapping_add(P2), P2, 0, 0u64.wrapping_sub(P1)],
            pending: [0; STRIPE],
            pending_len: 0,
            total: 0,
        }
    }

    fn eat_stripe(acc: &mut [u64; 4], stripe: &[u8; STRIPE]) {
        let (lanes, _) = stripe.as_chunks::<8>();
        if let [a, b, c, d] = lanes {
            let [v1, v2, v3, v4] = acc;
            *v1 = round(*v1, lane64(a));
            *v2 = round(*v2, lane64(b));
            *v3 = round(*v3, lane64(c));
            *v4 = round(*v4, lane64(d));
        }
    }

    pub(crate) fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.pending_len > 0 {
            let want = STRIPE - self.pending_len;
            let take = want.min(data.len());
            let (head, rest) = data.split_at(take);
            if let Some(dst) = self
                .pending
                .get_mut(self.pending_len..self.pending_len + take)
            {
                dst.copy_from_slice(head);
            }
            self.pending_len += take;
            data = rest;
            if self.pending_len < STRIPE {
                return;
            }
            Self::eat_stripe(&mut self.acc, &self.pending);
            self.pending_len = 0;
        }
        while let Some((stripe, rest)) = data.split_first_chunk::<STRIPE>() {
            Self::eat_stripe(&mut self.acc, stripe);
            data = rest;
        }
        if let Some(dst) = self.pending.get_mut(..data.len()) {
            dst.copy_from_slice(data);
            self.pending_len = data.len();
        }
    }

    pub(crate) fn finish(&self) -> u64 {
        let [v1, v2, v3, v4] = self.acc;
        let mut h = if self.total >= STRIPE as u64 {
            let mixed = v1
                .rotate_left(1)
                .wrapping_add(v2.rotate_left(7))
                .wrapping_add(v3.rotate_left(12))
                .wrapping_add(v4.rotate_left(18));
            [v1, v2, v3, v4].iter().fold(mixed, |h, &v| merge(h, v))
        } else {
            P5
        };
        h = h.wrapping_add(self.total);
        let mut tail = self.pending.get(..self.pending_len).unwrap_or_default();
        while let Some((lane, rest)) = tail.split_first_chunk::<8>() {
            h = (h ^ round(0, lane64(lane)))
                .rotate_left(27)
                .wrapping_mul(P1)
                .wrapping_add(P4);
            tail = rest;
        }
        if let Some((lane, rest)) = tail.split_first_chunk::<4>() {
            h = (h ^ u64::from(u32::from_le_bytes(*lane)).wrapping_mul(P1))
                .rotate_left(23)
                .wrapping_mul(P2)
                .wrapping_add(P3);
            tail = rest;
        }
        for &byte in tail {
            h = (h ^ u64::from(byte).wrapping_mul(P5))
                .rotate_left(11)
                .wrapping_mul(P1);
        }
        h ^= h >> 33;
        h = h.wrapping_mul(P2);
        h ^= h >> 29;
        h = h.wrapping_mul(P3);
        h ^ (h >> 32)
    }

    /// The low 32 bits, which is what a zstd frame stores.
    pub(crate) fn finish_low32(&self) -> u32 {
        self.finish() as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(n: usize) -> alloc::vec::Vec<u8> {
        (0..n).map(|i| ((i * 7 + 3) % 251) as u8).collect()
    }

    /// Low 32 bits of XXH64 as the `zstd --check` tool 1.5.7 stored them in the
    /// trailer of a frame holding `pattern(n)`.
    const FROM_ZSTD_TOOL: [(usize, u32); 27] = [
        (0, 0x51d8e999),
        (1, 0xbc1f4bb6),
        (2, 0x32706303),
        (3, 0x52e564c9),
        (4, 0x66ee9fda),
        (5, 0xdb7051fe),
        (7, 0x59ce60d8),
        (8, 0xc6f90092),
        (9, 0x975b4c02),
        (15, 0x43cc8e32),
        (16, 0x2b787be2),
        (17, 0xf1b97a7a),
        (31, 0xcc4a6119),
        (32, 0xf790fd97),
        (33, 0xba588784),
        (63, 0xb9ed16e9),
        (64, 0xbeed6894),
        (65, 0x981e980e),
        (95, 0x0e4c3ec6),
        (96, 0x820311f8),
        (97, 0x293afc66),
        (127, 0xec0d7554),
        (128, 0xf88ab606),
        (129, 0x15851679),
        (1000, 0x24085ea4),
        (4096, 0x4e8a2f09),
        (100_003, 0x3ea2c6e5),
    ];

    fn hash_in_pieces(data: &[u8], piece: usize) -> u32 {
        let mut h = Xxh64::new();
        for chunk in data.chunks(piece) {
            h.update(chunk);
        }
        h.finish_low32()
    }

    #[test]
    fn matches_the_zstd_tool_for_every_length_class() {
        for (n, want) in FROM_ZSTD_TOOL {
            let data = pattern(n);
            assert_eq!(hash_in_pieces(&data, usize::MAX), want, "{n} bytes at once");
        }
    }

    #[test]
    fn the_split_of_the_input_does_not_change_the_hash() {
        for (n, want) in FROM_ZSTD_TOOL {
            let data = pattern(n);
            for piece in [1, 3, 7, 8, 31, 32, 33, 1000] {
                assert_eq!(hash_in_pieces(&data, piece), want, "{n} bytes in {piece}s");
            }
        }
    }

    #[test]
    fn the_published_empty_vector() {
        assert_eq!(Xxh64::new().finish(), 0xEF46_DB37_51D8_E999);
    }
}
