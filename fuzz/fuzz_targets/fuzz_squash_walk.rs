// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Mounts arbitrary bytes as squash and walks the volume, then reads xattrs
//! and looks nodes up by inode number.

#![no_main]

use lamfold::{FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_squash::SquashFs;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    lamfold_fuzz::mount_and_walk::<SquashFs<SliceSource<'_>>>(data);

    let cx = &mut SubstrateCtx {
        verifier: &NoVerifier,
    };
    let Ok(mut fs) = SquashFs::open(SliceSource::new(data), cx) else {
        return;
    };
    let root = fs.root();
    let mut nodes = vec![root];
    if let Ok(list) = fs.read_dir(root, cx) {
        nodes.extend(list.into_iter().take(64).map(|e| e.node));
    }
    nodes.extend((1..=64).filter_map(|n| fs.node_by_inode_number(n).ok()));
    for node in nodes {
        let _ = fs.xattrs(node);
    }
});
