//! Replays the inputs kept in `fuzz/regression/fuzz_squash_walk` in an ordinary
//! build. Their checksums are right, so each reaches the code it was kept for
//! without `--cfg fuzzing`, which makes the zlib decoder skip them.

use lamfold::{FoldFrontend, NoVerifier, SliceSource, SubstrateCtx};
use lamfold_squash::SquashFs;

/// The first error met when mounting `img` and walking it, or "ok".
fn outcome(img: &[u8]) -> String {
    let cx = &mut SubstrateCtx {
        verifier: &NoVerifier,
    };
    let mut fs = match SquashFs::open(SliceSource::new(img), cx) {
        Ok(fs) => fs,
        Err(e) => return format!("open: {e:?}"),
    };
    let mut dirs = vec![fs.root()];
    let mut seen = 0;
    while let Some(dir) = dirs.pop() {
        let list = match fs.read_dir(dir, cx) {
            Ok(l) => l,
            Err(e) => return format!("read_dir: {e:?}"),
        };
        for entry in list {
            seen += 1;
            if seen > 100 {
                return "endless".into();
            }
            let md = match fs.metadata(entry.node, cx) {
                Ok(m) => m,
                Err(e) => return format!("metadata: {e:?}"),
            };
            if let Err(e) = fs.read_link(entry.node, cx) {
                return format!("read_link: {e:?}");
            }
            match md.kind {
                lamfold::FileKind::Directory => dirs.push(entry.node),
                lamfold::FileKind::Regular => {
                    for at in [0, md.size.saturating_sub(1), u64::MAX] {
                        if let Err(e) = fs.read_at(entry.node, at, &mut [0u8; 64], cx) {
                            return format!("read_at: {e:?}");
                        }
                    }
                }
                _ => {}
            }
        }
    }
    "ok".into()
}

#[test]
fn every_kept_input_is_handled() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fuzz/regression/fuzz_squash_walk");
    let expected: &[(&str, &str, &str)] = &[
        ("inode-reference-overflow", "open: Corrupt", "table offset"),
        (
            "directory-table-and-read-end-overflow",
            "open: Corrupt",
            "table offset",
        ),
        ("version-3", "open: Unsupported", "version 4.0"),
        ("block-log", "open: Corrupt", "block_log"),
        ("block-size-one", "open: Corrupt", "block size"),
        (
            "block-list-root",
            "open: Corrupt",
            "root is not a directory",
        ),
        ("xz-dictionary-zero", "open: Corrupt", "compressor options"),
        // The claimed size is read as far as the image goes, then refused.
        ("block-list-claim", "read_at: ", ""),
        (
            "symlink-target-claim",
            "metadata: Corrupt",
            "target too long",
        ),
        ("directory-size-claim", "read_dir: Corrupt", ""),
        ("name-dot-dot", "read_dir: Corrupt", "bad name"),
        ("name-slash", "read_dir: Corrupt", "bad name"),
        ("name-twice", "read_dir: Corrupt", "duplicate name"),
        ("directory-self-loop", "read_dir: Corrupt", "directory loop"),
        (
            "directory-loop-called-a-file",
            "metadata: Corrupt",
            "does not match",
        ),
        ("fragment-index", "read_at: Corrupt", "fragment index"),
        ("owner-index", "metadata: Corrupt", "owner index"),
        ("xz-stream-dictionary", "read_at: ", ""),
    ];
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        expected.len(),
        "every kept input has an expectation"
    );
    let mut wrong = Vec::new();
    for (name, start, part) in expected {
        let img = std::fs::read(dir.join(format!("{name}.bin"))).unwrap();
        let got = std::panic::catch_unwind(|| outcome(&img)).unwrap_or_else(|_| "panic".into());
        // Without its codec a stream is refused before anything else is seen.
        let disabled = got.contains("feature disabled");
        if !(disabled || got.starts_with(start) && got.contains(part)) {
            wrong.push(format!("{name}: {got}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
