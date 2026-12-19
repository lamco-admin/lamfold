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

use lamfold::{BlockCache, FileKind, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};

// A hostile image can describe an unbounded tree. The budget keeps one input
// fast enough for the fuzzer without hiding anything: depth is not limited, so
// directory loops and deep chains are still walked until the node budget runs out.
const MAX_NODES: usize = 512;
const MAX_READ_BYTES: usize = 64 * 1024;

pub fn mount_and_walk<'a, F: FoldFrontend<SliceSource<'a>>>(image: &'a [u8]) {
    let mut cache = BlockCache::new(1 << 20);
    let verifier = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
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

        let Ok(metadata) = fs.metadata(node, &mut cx) else {
            continue;
        };
        let _ = fs.read_link(node, &mut cx);

        let mut buf = vec![0u8; usize::try_from(metadata.size).map_or(MAX_READ_BYTES, |n| n.min(MAX_READ_BYTES))];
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
