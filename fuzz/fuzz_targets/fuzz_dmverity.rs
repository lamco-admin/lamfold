// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! The dm-verity reader, two ways.
//!
//! Byte 0 bit 7 picks the mode. **Raw** (0): the rest is a 512-byte superblock
//! slot, a 32-byte root hash and a hash image, read over data made from the
//! superblock's own parameters; nothing is trusted, and the reader must return
//! an error or a result, never panic, hang or allocate past its bounds. The
//! seeds are `veritysetup` images. **Built** (1): the target builds a genuine
//! tree itself from the parameters in the next bytes, checks that it verifies
//! and reads back, and then flips one bit of the data or the tree and requires
//! that to fail.

#![no_main]

use lamfold::{
    BlockSource, DmVerityParams, DmVeritySource, FoldError, HashAlgorithm, SliceSource,
    VerityDigest,
};
use libfuzzer_sys::fuzz_target;
use sha2::{Digest, Sha256, Sha512};

fn salted(alg: HashAlgorithm, version: u8, salt: &[u8], block: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    if version == 1 {
        buf.extend_from_slice(salt);
    }
    buf.extend_from_slice(block);
    if version == 0 {
        buf.extend_from_slice(salt);
    }
    match alg {
        HashAlgorithm::Sha512 => Sha512::digest(&buf).to_vec(),
        _ => Sha256::digest(&buf).to_vec(),
    }
}

/// A tree built straight from verity.rst: each level's digests are packed into
/// zero-padded hash blocks, until one block remains; the levels are stored top
/// first. Returns the hash image (no superblock, tree at block 0) and the root.
fn build_tree(p: &DmVerityParams, data: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let hbs = p.hash_block_size as usize;
    let dlen = p.algorithm.digest_len();
    let fanout = hbs / dlen;
    let mut level: Vec<Vec<u8>> = data
        .chunks(p.data_block_size as usize)
        .map(|b| salted(p.algorithm, p.version, &p.salt, b))
        .collect();
    let mut levels: Vec<Vec<u8>> = Vec::new();
    if level.len() == 1 {
        return (Vec::new(), level.remove(0));
    }
    loop {
        let mut blocks: Vec<Vec<u8>> = Vec::new();
        for group in level.chunks(fanout) {
            let mut block = group.concat();
            block.resize(hbs, 0);
            blocks.push(block);
        }
        levels.push(blocks.concat());
        if blocks.len() == 1 {
            let root = salted(p.algorithm, p.version, &p.salt, &blocks[0]);
            levels.reverse();
            return (levels.concat(), root);
        }
        level = blocks
            .iter()
            .map(|b| salted(p.algorithm, p.version, &p.salt, b))
            .collect();
    }
}

fn raw(data: &[u8]) {
    let Some((sb, rest)) = data.split_first_chunk::<512>() else {
        return;
    };
    let Ok(params) = DmVerityParams::parse_superblock(sb, 0) else {
        return;
    };
    let dlen = params.algorithm.digest_len();
    let (Some(root), Some(hash)) = (rest.get(..dlen), rest.get(dlen..)) else {
        return;
    };
    let Some(root) = VerityDigest::new(params.algorithm, root) else {
        return;
    };
    // Data from the parameters, as the fixtures' images are, but bounded.
    let want = params.data_blocks.min(64) as usize * params.data_block_size as usize;
    let data = vec![0x5au8; want];
    let mut p = params;
    p.data_blocks = p.data_blocks.min(64);
    if let Ok(mut src) = DmVeritySource::open(SliceSource::new(&data), SliceSource::new(hash), p, root) {
        let _ = src.verify_all();
        let mut buf = [0u8; 100];
        let _ = src.read_at(7, &mut buf);
    }
}

fn built(data: &[u8]) {
    let Some((head, rest)) = data.split_first_chunk::<8>() else {
        return;
    };
    let algorithm = if head[0] & 1 == 1 { HashAlgorithm::Sha512 } else { HashAlgorithm::Sha256 };
    let p = DmVerityParams {
        algorithm,
        version: (head[0] >> 1) & 1,
        data_block_size: 512 << (head[1] % 4),
        hash_block_size: 512 << (head[2] % 4),
        data_blocks: u64::from(head[3] % 40) + 1,
        salt: rest.iter().take(usize::from(head[4]) % 40).copied().collect(),
        hash_start: 0,
    };
    let salt_len = p.salt.len();
    let tamper = u32::from(u16::from_le_bytes([head[5], head[6]]));
    let seed = rest.get(salt_len..).unwrap_or_default();
    let mut plain = Vec::new();
    let total = p.data_blocks as usize * p.data_block_size as usize;
    let mut x = u32::from(head[7]) | 1;
    while plain.len() < total {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        plain.push(seed.get(plain.len() % seed.len().max(1)).copied().unwrap_or(0) ^ (x >> 16) as u8);
    }
    let (hash, root) = build_tree(&p, &plain);
    let root = VerityDigest::new(algorithm, &root).expect("digest length");
    fn open<'a>(
        d: &'a [u8],
        h: &'a [u8],
        p: &DmVerityParams,
        root: VerityDigest,
    ) -> Result<DmVeritySource<SliceSource<'a>, SliceSource<'a>>, FoldError> {
        DmVeritySource::open(SliceSource::new(d), SliceSource::new(h), p.clone(), root)
    }
    // The genuine image verifies and reads back.
    let mut src = open(&plain, &hash, &p, root).expect("genuine image opens");
    src.verify_all().expect("genuine image verifies");
    let mut back = vec![0u8; plain.len()];
    src.read_at(0, &mut back).expect("genuine image reads");
    assert!(back == plain, "read back differs");
    // One flipped bit anywhere in the data or the tree is refused.
    let span = plain.len() + hash.len();
    let at = tamper as usize % span;
    let (mut d, mut h) = (plain.clone(), hash.clone());
    if at < d.len() {
        d[at] ^= 1 << (tamper % 8);
    } else {
        h[at - d.len()] ^= 1 << (tamper % 8);
    }
    let mut bad = open(&d, &h, &p, root).expect("tampered image still opens");
    match bad.verify_all() {
        Err(FoldError::VerifyFailed(_)) => {}
        other => panic!("tamper at {at} not caught: {other:?}"),
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((mode, rest)) = data.split_first() else {
        return;
    };
    if mode & 0x80 == 0 {
        raw(rest);
    } else {
        built(rest);
    }
});
