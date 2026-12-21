//! Walk an EROFS image and print one line per node, sorted, in the format
//! `tests/fixtures/tree-manifest.py` prints for the source tree, so the two can
//! be diffed. A node that fails to read prints as `ERR path: error`.
//!
//! `cargo run --release --example walk --features lz4,deflate,zstd,lzma -- [--offset N] [--device FILE]... IMAGE`
//!
//! Each `--device` is attached, in order, as extra device 1, 2, and so on. A
//! volume that lists devices prints their table to stderr first.

use lamfold::{
    BlockCache, DirEntry, FileKind, FoldFrontend, NoVerifier, SliceSource, SubstrateCtx,
};
use lamfold_erofs::{Erofs, OffsetSource, ReadPolicy};
use sha2::{Digest, Sha256};

type Fs<'a> = Erofs<OffsetSource<SliceSource<'a>>>;

fn walk(fs: &mut Fs<'_>, cx: &mut SubstrateCtx<'_>, dir: u64, path: &str, out: &mut Vec<String>) {
    let entries: Vec<DirEntry> = match fs.read_dir(dir, cx) {
        Ok(e) => e,
        Err(e) => {
            out.push(format!("ERR {path}: read_dir {e:?}"));
            return;
        }
    };
    for e in entries {
        let p = format!("{path}/{}", e.name);
        let md = match fs.metadata(e.node, cx) {
            Ok(m) => m,
            Err(err) => {
                out.push(format!("ERR {p}: metadata {err:?}"));
                continue;
            }
        };
        match md.kind {
            FileKind::Directory => {
                out.push(format!("D {p} mode={:o}", md.mode));
                walk(fs, cx, e.node, &p, out);
            }
            FileKind::Regular => out.push(read_file(fs, cx, e.node, &p, md.size, md.mode)),
            FileKind::Symlink => match fs.read_link(e.node, cx) {
                Ok(Some(t)) => out.push(format!("L {p} -> {}", String::from_utf8_lossy(&t))),
                other => out.push(format!("ERR {p}: read_link {other:?}")),
            },
            _ => out.push(format!("O {p} mode={:o} size={}", md.mode, md.size)),
        }
    }
}

fn read_file(
    fs: &mut Fs<'_>,
    cx: &mut SubstrateCtx<'_>,
    node: u64,
    path: &str,
    size: u64,
    mode: u32,
) -> String {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut got = 0u64;
    while got < size {
        let want = buf.len().min((size - got) as usize);
        match fs.read_at(node, got, &mut buf[..want], cx) {
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buf[..n]);
                got += n as u64;
            }
            Err(e) => return format!("ERR {path}: read {e:?}"),
        }
    }
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("F {path} size={size} mode={mode:o} sha256={digest}")
}

fn main() {
    let mut devices = Vec::new();
    let mut offset = 0u64;
    let mut image_path = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--offset" {
            offset = args
                .next()
                .expect("--offset needs a number")
                .parse()
                .expect("number");
        } else if a == "--device" {
            let path = args.next().expect("--device needs a file");
            devices.push(std::fs::read(path).expect("read the device"));
        } else {
            image_path = Some(a);
        }
    }
    let image = std::fs::read(image_path.expect("usage: walk [--device FILE]... IMAGE"))
        .expect("read the image");
    let mut cache = BlockCache::new(1 << 20);
    let nov = NoVerifier;
    let mut cx = SubstrateCtx {
        cache: &mut cache,
        verifier: &nov,
    };
    let mut fs = match Erofs::open_at(SliceSource::new(&image), offset, ReadPolicy::default()) {
        Ok(fs) => fs,
        Err(e) => {
            println!("OPEN-ERR {e:?}");
            return;
        }
    };
    for d in fs.extra_devices() {
        eprintln!(
            "device {} tag={:?} blocks={} unified_start_block={}",
            d.device_id,
            String::from_utf8_lossy(d.tag()),
            d.blocks,
            d.unified_start_block
        );
    }
    for (i, dev) in devices.iter().enumerate() {
        let id = u16::try_from(i + 1).expect("device id");
        if let Err(e) = fs.attach_device(
            id,
            OffsetSource::new(SliceSource::new(dev), 0).expect("offset 0"),
        ) {
            println!("ATTACH-ERR {id} {e:?}");
            return;
        }
    }
    let mut out = Vec::new();
    let root = fs.root();
    walk(&mut fs, &mut cx, root, "", &mut out);
    out.sort();
    for line in out {
        println!("{line}");
    }
}
