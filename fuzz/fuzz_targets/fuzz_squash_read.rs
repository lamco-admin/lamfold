// Copyright 2026 Lamco Development LLC
//
// Licensed under the MIT license <LICENSE-MIT or
// https://opensource.org/licenses/MIT> or the Apache License, Version 2.0.

//! Looks up every listed name in a squashfs volume and reads its files at
//! offsets the input chooses, once with the default caches and once with none.
//! The two have to agree on every result, and in a sorted listing a lookup has
//! to find the node the listing gave, through the directory index where there is
//! one. Owners, times and xattrs are read, nodes are asked for by inode number
//! through the export table, and the volume is mounted again behind a few bytes
//! through `open_at`.

#![no_main]

use lamfold::{FileKind, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_squash::{ReadPolicy, SquashFs};
use libfuzzer_sys::fuzz_target;

const MAX_NODES: usize = 256;
const MAX_READ: usize = 48 * 1024;

/// Both mounts have to agree, and a node that comes back has to have the number
/// asked for.
fn by_number(a: &mut SquashFs<SliceSource<'_>>, b: &mut SquashFs<SliceSource<'_>>, number: u32) {
    let found = a.node_by_inode_number(number);
    assert_eq!(
        format!("{found:?}"),
        format!("{:?}", b.node_by_inode_number(number))
    );
    if let Ok(node) = found {
        assert_eq!(
            a.attributes(node)
                .map(|x| x.inode_number)
                .ok()
                .unwrap_or(number),
            number
        );
        assert_eq!(
            format!("{:?}", a.xattrs(node)),
            format!("{:?}", b.xattrs(node))
        );
    }
}

fuzz_target!(|data: &[u8]| {
    // The whole input is the image, and its tail also steers the reads: Bytes
    // past `bytes_used` are padding, so a mksquashfs image is a seed as it is.
    let Some(control) = data.last_chunk::<16>() else {
        return;
    };
    let policy = ReadPolicy::default().with_max_dir_entries(4096);
    let uncached = policy
        .clone()
        .with_metadata_cache_bytes(0)
        .with_data_cache_bytes(0)
        .with_fragment_cache_bytes(0);
    let open = |p: ReadPolicy| SquashFs::open_with_policy(SliceSource::new(data), p);
    let (mut a, mut b) = match (open(policy), open(uncached)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(x), Err(y)) => {
            assert_eq!(format!("{x:?}"), format!("{y:?}"));
            return;
        }
        _ => panic!("the caches changed whether the volume opens"),
    };
    let cx = &mut SubstrateCtx {
        verifier: &NoVerifier,
    };

    let before = usize::from(control[0]) + 1;
    let mut behind = vec![0x5A; before];
    behind.extend_from_slice(data);
    let mut moved = SquashFs::open_at(
        SliceSource::new(&behind),
        before as u64,
        ReadPolicy::default().with_max_dir_entries(4096),
    )
    .expect("the offset changed whether the volume opens");
    let root = moved.root();
    let listed = moved.read_dir(root, cx);
    assert_eq!(format!("{listed:?}"), format!("{:?}", a.read_dir(root, cx)));

    // Numbers the input chooses, small ones included.
    let top = a.root();
    assert_eq!(
        format!("{:?}", a.xattrs(top)),
        format!("{:?}", b.xattrs(top))
    );
    let chosen = u32::from_le_bytes(control[4..8].try_into().unwrap());
    for number in (0..8).chain([chosen, chosen % 4096]) {
        by_number(&mut a, &mut b, number);
    }

    let mut dirs = vec![a.root()];
    let mut nodes = 0;
    let mut turn = 0usize;
    while let Some(dir) = dirs.pop() {
        let list = a.read_dir(dir, cx);
        assert_eq!(format!("{list:?}"), format!("{:?}", b.read_dir(dir, cx)));
        let Ok(list) = list else {
            // A lookup may still find a name in a listing that can't be read.
            let name = String::from_utf8_lossy(&control[..4]);
            let found = a.lookup(dir, &name, cx);
            assert_eq!(
                format!("{found:?}"),
                format!("{:?}", b.lookup(dir, &name, cx))
            );
            continue;
        };
        // A lookup through an index rests on the order, so only a sorted listing
        // promises that it finds every name. Names that aren't UTF-8 are shown
        // altered, which hides their order.
        let sorted = list.windows(2).all(|w| w[0].name < w[1].name)
            && list.iter().all(|e| !e.name.contains('\u{FFFD}'));
        let step = list.len() / 64 + 1;
        let first = usize::from(control[1]) % step;
        for entry in list.into_iter().skip(first).step_by(step) {
            nodes += 1;
            if nodes > MAX_NODES {
                return;
            }
            // Two names that aren't UTF-8 may be shown alike.
            for name in [entry.name.clone(), format!("{}~", entry.name)] {
                let found = a.lookup(dir, &name, cx);
                assert_eq!(
                    format!("{found:?}"),
                    format!("{:?}", b.lookup(dir, &name, cx))
                );
                if sorted && name == entry.name {
                    assert_eq!(found.unwrap(), Some(entry.node));
                }
            }
            let owner = a.attributes(entry.node);
            assert_eq!(
                format!("{owner:?}"),
                format!("{:?}", b.attributes(entry.node))
            );
            let xattrs = a.xattrs(entry.node);
            assert_eq!(format!("{xattrs:?}"), format!("{:?}", b.xattrs(entry.node)));
            if let Ok(owner) = owner {
                by_number(&mut a, &mut b, owner.inode_number);
            }
            let md = a.metadata(entry.node, cx);
            assert_eq!(
                format!("{md:?}"),
                format!("{:?}", b.metadata(entry.node, cx))
            );
            let link = a.read_link(entry.node, cx);
            assert_eq!(
                format!("{link:?}"),
                format!("{:?}", b.read_link(entry.node, cx))
            );
            let Ok(md) = md else { continue };
            match md.kind {
                FileKind::Directory => dirs.push(entry.node),
                FileKind::Regular => {
                    for _ in 0..3 {
                        turn = (turn + 5) % 12;
                        let word = u32::from_le_bytes(control[turn..turn + 4].try_into().unwrap());
                        let at = match word % 4 {
                            0 => u64::from(word >> 2) % md.size.saturating_add(1),
                            1 => md.size.saturating_sub(u64::from(word >> 16)),
                            2 => u64::from(word >> 2),
                            _ => u64::from(word >> 24) * 4096,
                        };
                        let len = (word as usize >> 8) % MAX_READ + 1;
                        let mut whole = vec![0u8; len];
                        let got = a.read_at(entry.node, at, &mut whole, cx);
                        let mut other = vec![0u8; len];
                        let same = b.read_at(entry.node, at, &mut other, cx);
                        assert_eq!(format!("{got:?}"), format!("{same:?}"));
                        let Ok(n) = got else { continue };
                        assert_eq!(whole[..n], other[..n]);
                        // Two halves give what one call gave.
                        let half = n / 2;
                        let mut split = vec![0u8; n];
                        let (front, back) = split.split_at_mut(half);
                        assert_eq!(a.read_at(entry.node, at, front, cx).unwrap(), half);
                        let rest = a.read_at(entry.node, at + half as u64, back, cx);
                        assert_eq!(rest.unwrap(), n - half);
                        assert_eq!(split[..], whole[..n]);
                    }
                }
                _ => {}
            }
        }
    }
});
