// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Shared walk for the per-frontend fuzz targets.
//!
//! Every frontend implements the same `FoldFrontend` contract, so one function
//! drives all of them. It exercises what LamBoot's boot path does with a mounted
//! volume (list, look up, stat, read, follow links) and also the calls it makes
//! rarely, because a hostile image is free to put any node behind any call.

use std::collections::{HashSet, VecDeque};

use lamfold::{FileKind, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};

// A hostile image can describe an unbounded tree. The budget keeps one input
// fast enough for the fuzzer without hiding anything: depth is not limited, so
// directory loops and deep chains are still walked until the node budget runs out.
const MAX_NODES: usize = 512;
// Paths with `..` resolve from the root, so only the first nodes get them.
const MAX_DOTDOT_NODES: usize = 48;
const MAX_READ_BYTES: usize = 64 * 1024;

pub fn mount_and_walk<'a, F: FoldFrontend<SliceSource<'a>>>(image: &'a [u8]) {
    let verifier = NoVerifier;
    let mut cx = SubstrateCtx {
        verifier: &verifier,
    };

    // probe() is bounded by contract ("must not over-read"), so it runs on
    // every input, including ones that open() would reject.
    let mut probe_source = SliceSource::new(image);
    let _ = F::probe(&mut probe_source);

    let Ok(mut fs) = F::open(SliceSource::new(image), &mut cx) else {
        return;
    };

    let mut queue = VecDeque::from([(fs.root(), String::from("/"))]);
    let mut seen = HashSet::new();
    while let Some((node, path)) = queue.pop_front() {
        if seen.len() >= MAX_NODES || !seen.insert(node) {
            continue;
        }

        // Called on every node regardless of kind: the kind field comes from
        // the image, so a "file" can still be handed to read_dir.
        if let Ok(entries) = fs.read_dir(node, &mut cx) {
            for entry in entries {
                let _ = fs.lookup(node, &entry.name, &mut cx);
                let child_path = format!("{}/{}", path.trim_end_matches('/'), entry.name);
                queue.push_back((entry.node, child_path));
            }
        }

        // `..` after a directory, a file or a link's target, at the root, and
        // back down again.
        if seen.len() <= MAX_DOTDOT_NODES {
            for dotted in [
                format!("{path}/.."),
                format!("{path}/../../.."),
                format!("{path}/../{}", path.trim_start_matches('/')),
                format!("/..{path}/./..//"),
            ] {
                let _ = lamfold::metadata_path::<SliceSource<'a>, F>(&mut fs, &mut cx, &dotted);
            }
        }

        let Ok(metadata) = fs.metadata(node, &mut cx) else {
            continue;
        };
        let _ = fs.read_link(node, &mut cx);

        let mut buf = vec![
            0u8;
            usize::try_from(metadata.size)
                .map_or(MAX_READ_BYTES, |n| n.min(MAX_READ_BYTES))
        ];
        let _ = fs.read_at(node, 0, &mut buf, &mut cx);
        let _ = fs.read_at(node, metadata.size / 2, &mut buf, &mut cx);
        let _ = fs.read_at(node, metadata.size.saturating_sub(1), &mut buf, &mut cx);
        // An offset at the top of u64 is where an unchecked add would wrap.
        let _ = fs.read_at(node, u64::MAX, &mut buf, &mut cx);

        if metadata.kind == FileKind::Symlink {
            let _ = lamfold::metadata_path::<SliceSource<'a>, F>(&mut fs, &mut cx, &path);
        }
    }
}

/// The node and offset of a read, and the bytes it returned (`None` for an error).
pub type ReadResult = (u64, u64, Option<Vec<u8>>);

/// One read the erofs read targets ask of a mounted volume, from 12 input bytes.
struct ReadOp {
    pick: u8,
    raw_offset: bool,
    offset: u64,
    len: u16,
}

fn read_ops(bytes: &[u8]) -> Vec<ReadOp> {
    bytes
        .chunks_exact(12)
        .take(64)
        .map(|c| ReadOp {
            pick: c[0],
            raw_offset: c[1] & 1 != 0,
            offset: u64::from_le_bytes([c[2], c[3], c[4], c[5], c[6], c[7], 0, 0]),
            len: u16::from_le_bytes([c[8], c[9]]),
        })
        .collect()
}

/// Split a fuzz input into an image and the read operations that follow it: a
/// 4-byte little-endian image length, the image, then 12 bytes per operation.
pub fn split_image_and_ops(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let len = usize::try_from(u32::from_le_bytes(data.get(..4)?.try_into().ok()?)).ok()?;
    let rest = data.get(4..)?;
    let len = len.min(rest.len());
    Some(rest.split_at(len))
}

/// Mount `image` with `policy`, find up to 32 regular files, and run each
/// operation against one of them. Each result is the node and offset read and the
/// bytes returned, or `None` for an error, so two policies can be compared. An `Ok` read longer than its buffer
/// is a bug and panics.
pub fn erofs_read_results(
    image: &[u8],
    ops: &[u8],
    policy: lamfold_erofs::ReadPolicy,
) -> Vec<ReadResult> {
    let verifier = NoVerifier;
    let mut cx = SubstrateCtx {
        verifier: &verifier,
    };
    let Ok(mut fs) = lamfold_erofs::Erofs::open_with_policy(SliceSource::new(image), policy) else {
        return Vec::new();
    };

    let mut files = Vec::new();
    let mut queue = VecDeque::from([fs.root()]);
    let mut seen = HashSet::new();
    while let Some(node) = queue.pop_front() {
        if seen.len() >= MAX_NODES || files.len() >= 32 || !seen.insert(node) {
            continue;
        }
        if let Ok(entries) = fs.read_dir(node, &mut cx) {
            queue.extend(entries.into_iter().take(64).map(|e| e.node));
        }
        if let Ok(md) = fs.metadata(node, &mut cx) {
            if md.kind == FileKind::Regular {
                files.push((node, md.size));
            }
        }
    }
    if files.is_empty() {
        return Vec::new();
    }

    read_ops(ops)
        .into_iter()
        .map(|op| {
            let (node, size) = files[usize::from(op.pick) % files.len()];
            let offset = if op.raw_offset {
                op.offset
            } else {
                op.offset % size.saturating_add(1)
            };
            let mut buf = vec![0u8; usize::from(op.len)];
            match fs.read_at(node, offset, &mut buf, &mut cx) {
                Ok(n) => {
                    assert!(
                        n <= buf.len(),
                        "read_at returned {n} for a {} byte buffer",
                        buf.len()
                    );
                    buf.truncate(n);
                    (node, offset, Some(buf))
                }
                Err(_) => (node, offset, None),
            }
        })
        .collect()
}

/// A source for the erofs offset and device target: the fuzz input's bytes, or a
/// deterministic pattern of a given length standing in for an extra device, so a
/// volume that names a 100 GiB device costs nothing.
pub enum FuzzSource<'a> {
    Bytes(&'a [u8]),
    Pattern(u64),
}

impl lamfold::BlockSource for FuzzSource<'_> {
    fn len(&self) -> u64 {
        match self {
            Self::Bytes(b) => b.len() as u64,
            Self::Pattern(n) => *n,
        }
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> lamfold::Result<()> {
        let end = offset
            .checked_add(buf.len() as u64)
            .filter(|&e| e <= self.len())
            .ok_or(lamfold::FoldError::Io("read past the end"))?;
        let _ = end;
        match self {
            Self::Bytes(b) => {
                let at = usize::try_from(offset).map_err(|_| lamfold::FoldError::Io("offset"))?;
                buf.copy_from_slice(&b[at..at + buf.len()]);
            }
            Self::Pattern(_) => {
                for (i, byte) in buf.iter_mut().enumerate() {
                    *byte = (offset.wrapping_add(i as u64) as u8).wrapping_mul(31) ^ 0x5a;
                }
            }
        }
        Ok(())
    }
}

/// Mount `image` found `offset` bytes into `source`, attach a pattern device for
/// every extra device the volume lists (up to 64 MiB each, others stay missing),
/// and run the read operations against it.
fn erofs_results_at(source: &[u8], offset: u64, ops: &[u8]) -> Option<Vec<ReadResult>> {
    let verifier = NoVerifier;
    let mut cx = SubstrateCtx {
        verifier: &verifier,
    };
    let mut fs = lamfold_erofs::Erofs::open_at(
        FuzzSource::Bytes(source),
        offset,
        lamfold_erofs::ReadPolicy::default(),
    )
    .ok()?;
    let devices: Vec<_> = fs.extra_devices().collect();
    for d in devices {
        let bs = 1u64
            << source
                .get(usize::try_from(offset).ok()? + 1024 + 12)
                .copied()
                .unwrap_or(12)
                .min(16);
        let len = d.blocks.saturating_mul(bs);
        if len <= 64 << 20 {
            let _ = fs.attach_device(
                d.device_id,
                lamfold_erofs::OffsetSource::new(FuzzSource::Pattern(len), 0).ok()?,
            );
        }
    }
    let mut files = Vec::new();
    let mut queue = VecDeque::from([fs.root()]);
    let mut seen = HashSet::new();
    while let Some(node) = queue.pop_front() {
        if seen.len() >= MAX_NODES || files.len() >= 32 || !seen.insert(node) {
            continue;
        }
        if let Ok(entries) = fs.read_dir(node, &mut cx) {
            queue.extend(entries.into_iter().take(64).map(|e| e.node));
        }
        if let Ok(md) = fs.metadata(node, &mut cx) {
            if md.kind == FileKind::Regular {
                files.push((node, md.size));
            }
        }
    }
    if files.is_empty() {
        return Some(Vec::new());
    }
    Some(
        read_ops(ops)
            .into_iter()
            .map(|op| {
                let (node, size) = files[usize::from(op.pick) % files.len()];
                let offset = if op.raw_offset {
                    op.offset
                } else {
                    op.offset % size.saturating_add(1)
                };
                let mut buf = vec![0u8; usize::from(op.len)];
                match fs.read_at(node, offset, &mut buf, &mut cx) {
                    Ok(n) => {
                        assert!(
                            n <= buf.len(),
                            "read_at returned {n} for a {} byte buffer",
                            buf.len()
                        );
                        buf.truncate(n);
                        (node, offset, Some(buf))
                    }
                    Err(_) => (node, offset, None),
                }
            })
            .collect(),
    )
}

/// An image mounted in place and again `offset` bytes into a larger source must
/// read identically: Everything is relative to the image. Extra devices are
/// attached as patterns. Panics if the two differ.
pub fn erofs_offset_invariance(image: &[u8], offset: usize, ops: &[u8]) {
    let mut embedded = vec![0xA5u8; offset];
    // Nothing follows the image: The window runs to the end of the source, so
    // trailing bytes would be part of one mount and not of the other.
    embedded.extend_from_slice(image);
    let here = erofs_results_at(image, 0, ops);
    let there = erofs_results_at(&embedded, offset as u64, ops);
    assert_eq!(
        here.is_some(),
        there.is_some(),
        "open differs at offset {offset}"
    );
    assert_eq!(here, there, "reads differ at offset {offset}");
}
