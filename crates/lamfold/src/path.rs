//! Path-based access over a [`FoldFrontend`] — the host-consumable surface.
//!
//! A frontend is node-based (`root` → `lookup` → `read_at`), but a bootloader
//! asks for files **by path** ("read `/boot/vmlinuz`"). This module turns a path
//! into a node by walking components through `lookup`, following symlinks
//! POSIX-style (so `/vmlinuz` → `vmlinuz-6.12` resolves), and offers
//! `read_path` / `read_dir_path` / `metadata_path` on top.
//!
//! It is frontend-agnostic — the same code drives iso, udf, squashfs, erofs,
//! cramfs, romfs, and cpio — so it is the seam a host (LamBoot's `FsBackend`)
//! adapts to: build the frontend over a `BlockSource`, then read by path here.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::error::{FoldError, Result};
use crate::frontend::{DirEntry, FileKind, FoldFrontend, Metadata, NodeId, SubstrateCtx};
use crate::read_cap::checked_full_read_len;
use crate::source::BlockSource;

/// Maximum symlinks followed while resolving one path (loop/`ELOOP` guard), the number Linux
/// follows.
pub const MAX_SYMLINKS: u32 = 40;

/// Most directories a path can be below the root: What `..` can walk back up.
const MAX_PATH_DEPTH: usize = 1024;

/// Most components one resolution processes, symlink targets included. A
/// target's length comes from the image, so the link count alone doesn't bound
/// the work or the memory.
const MAX_PATH_COMPONENTS: usize = 4096;

/// Resolve an absolute-or-relative `path` to a node, following symlinks, with
/// the volume root as both the starting directory and the limit of the walk.
///
/// Components resolve left to right as Linux does (`path_resolution(7)`):
///
/// * Empty components and `.` change nothing, but like every component they
///   need a directory before them: `file/`, `file/.` and `file/..` are errors,
///   also when the `/` or `.` ends a symlink target. A trailing `/` after a
///   link to a directory follows the link.
/// * `..` is the parent of the directory reached so far, and stays at the root
///   there, as under `openat2` with `RESOLVE_IN_ROOT`. The parent is the one
///   the walk came through: An on-disk `..` entry is never looked up.
/// * A relative symlink target resolves from the directory containing the link,
///   an absolute one from the root. `..` after a link is therefore the parent of
///   the link's target, not of the link.
///
/// # Errors
///
/// [`FoldError::NotFound`] for a missing component, [`FoldError::NotDirectory`]
/// for anything after something that isn't a directory, and
/// [`FoldError::InvalidPath`] for more than [`MAX_SYMLINKS`] links, more than
/// 4096 components (link targets included), more than 1024 levels below the
/// root, or a target that isn't UTF-8.
pub fn resolve<S, F>(fs: &mut F, cx: &mut SubstrateCtx<'_>, path: &str) -> Result<NodeId>
where
    S: BlockSource,
    F: FoldFrontend<S>,
{
    let mut node = fs.root();
    let mut is_dir = true;
    // The directories above `node`. `..` comes from here, never from the image.
    let mut parents: Vec<NodeId> = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    let mut budget = MAX_PATH_COMPONENTS;
    push_components(path, &mut pending, &mut budget)?;
    let mut links = 0u32;

    while let Some(comp) = pending.pop() {
        // Nothing, not even `.` or `..`, can follow a non-directory.
        if !is_dir {
            return Err(FoldError::NotDirectory);
        }
        if comp == "." {
            continue;
        }
        if comp == ".." {
            node = parents.pop().unwrap_or_else(|| fs.root());
            continue;
        }
        let child = fs.lookup(node, &comp, cx)?.ok_or(FoldError::NotFound)?;
        let kind = fs.metadata(child, cx)?.kind;

        if kind == FileKind::Symlink {
            links += 1;
            if links > MAX_SYMLINKS {
                return Err(FoldError::InvalidPath("too many symlinks"));
            }
            let target = fs
                .read_link(child, cx)?
                .ok_or(FoldError::Corrupt("symlink without a target"))?;
            let target = core::str::from_utf8(&target)
                .map_err(|_| FoldError::InvalidPath("non-UTF-8 symlink"))?;
            // An absolute target restarts from the root; a relative one resolves
            // against the directory the link lives in (node stays put). The rest
            // of the original path stays queued after the target's components.
            if target.starts_with('/') {
                node = fs.root();
                is_dir = true;
                parents.clear();
            }
            push_components(target, &mut pending, &mut budget)?;
        } else {
            if parents.len() >= MAX_PATH_DEPTH {
                return Err(FoldError::InvalidPath("path too deep"));
            }
            parents.push(node);
            node = child;
            is_dir = kind == FileKind::Directory;
        }
    }
    Ok(node)
}

/// The most a file's buffer grows by at once, and the most one `read_at` call is
/// asked for. A multiple of every block size the frontends use.
const READ_STEP: usize = 1 << 20;

/// Read a whole file by path (symlinks followed), bounded by the substrate read
/// cap. Errors with [`FoldError::IsDirectory`] if the path is a directory, and
/// with [`FoldError::Corrupt`] if the file ends before the size its metadata
/// records: What comes back is the whole file or an error, never a prefix of a
/// kernel or an initrd.
///
/// The size comes from the image and a hostile one can claim the whole cap while
/// holding a few kilobytes, so the buffer isn't sized from it: It grows as the
/// frontend produces bytes (doubling, never past the claim or the cap), and an
/// allocation that fails is [`FoldError::Io`] rather than an abort. Memory used
/// is therefore at most twice the bytes the file really yields.
pub fn read_path<S, F>(fs: &mut F, cx: &mut SubstrateCtx<'_>, path: &str) -> Result<Vec<u8>>
where
    S: BlockSource,
    F: FoldFrontend<S>,
{
    let node = resolve(fs, cx, path)?;
    let md = fs.metadata(node, cx)?;
    if md.kind == FileKind::Directory {
        return Err(FoldError::IsDirectory);
    }
    let total = checked_full_read_len(md.size)?;
    let mut out: Vec<u8> = Vec::new();
    let mut done = 0usize;
    while done < total {
        let want = core::cmp::min(total - done, READ_STEP);
        grow_to(&mut out, done + want, total)?;
        let window = out
            .get_mut(done..done + want)
            .ok_or(FoldError::Corrupt("read_path: buffer window"))?;
        let n = fs.read_at(node, done as u64, window, cx)?;
        if n == 0 {
            return Err(FoldError::Corrupt("read_path: file ends early"));
        }
        done += n;
    }
    out.truncate(done);
    Ok(out)
}

/// Make `out` exactly `len` bytes (zero-filled where it grew), reserving room by
/// doubling but never beyond `cap`.
fn grow_to(out: &mut Vec<u8>, len: usize, cap: usize) -> Result<()> {
    if out.capacity() < len {
        let target = core::cmp::min(cap, core::cmp::max(len, out.capacity().saturating_mul(2)));
        out.try_reserve_exact(target - out.len())
            .map_err(|_| FoldError::Io("read_path: out of memory"))?;
    }
    out.resize(len, 0);
    Ok(())
}

/// Directory listing by path (symlinks followed).
pub fn read_dir_path<S, F>(
    fs: &mut F,
    cx: &mut SubstrateCtx<'_>,
    path: &str,
) -> Result<Vec<DirEntry>>
where
    S: BlockSource,
    F: FoldFrontend<S>,
{
    let node = resolve(fs, cx, path)?;
    fs.read_dir(node, cx)
}

/// Metadata by path (symlinks followed — so this reports the *target's* kind).
pub fn metadata_path<S, F>(fs: &mut F, cx: &mut SubstrateCtx<'_>, path: &str) -> Result<Metadata>
where
    S: BlockSource,
    F: FoldFrontend<S>,
{
    let node = resolve(fs, cx, path)?;
    fs.metadata(node, cx)
}

/// Push `path`'s components onto `stack` reversed, so `stack.pop()` yields them
/// left-to-right (and a symlink's target is processed before the queued rest).
/// Each one is taken from `budget`.
///
/// A trailing `/` or `.` asks for a directory, in a path and in a link target
/// alike, so it's kept as one `.` for the walk to check. That one isn't taken
/// from `budget`: There's at most one per path or target.
fn push_components(path: &str, stack: &mut Vec<String>, budget: &mut usize) -> Result<()> {
    if !path.is_empty() && matches!(path.rsplit('/').next(), Some("" | ".")) {
        stack.push(".".to_string());
    }
    for c in path.split('/').filter(|c| !c.is_empty() && *c != ".").rev() {
        *budget = budget
            .checked_sub(1)
            .ok_or(FoldError::InvalidPath("path too long"))?;
        stack.push(c.to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::SliceSource;
    use alloc::collections::BTreeMap;

    // A minimal in-memory frontend: a fixed tree with files and symlinks, to
    // exercise path resolution independently of any on-disk format.
    struct MockNode {
        kind: FileKind,
        data: Vec<u8>,
        children: BTreeMap<String, NodeId>,
    }
    struct MockFs {
        nodes: Vec<MockNode>,
    }
    impl MockFs {
        fn build() -> Self {
            // 0=/ ; 1=/a (dir) ; 2=/a/file "hello" ; 3=/rel -> a/file ;
            // 4=/abs -> /a/file ; 5=/loop -> loop ; 6=/a/up -> ../a/file
            let mut nodes = vec![
                MockNode {
                    kind: FileKind::Directory,
                    data: vec![],
                    children: BTreeMap::new(),
                },
                MockNode {
                    kind: FileKind::Directory,
                    data: vec![],
                    children: BTreeMap::new(),
                },
                MockNode {
                    kind: FileKind::Regular,
                    data: b"hello".to_vec(),
                    children: BTreeMap::new(),
                },
                MockNode {
                    kind: FileKind::Symlink,
                    data: b"a/file".to_vec(),
                    children: BTreeMap::new(),
                },
                MockNode {
                    kind: FileKind::Symlink,
                    data: b"/a/file".to_vec(),
                    children: BTreeMap::new(),
                },
                MockNode {
                    kind: FileKind::Symlink,
                    data: b"loop".to_vec(),
                    children: BTreeMap::new(),
                },
            ];
            nodes[0].children.insert("a".into(), 1);
            nodes[0].children.insert("rel".into(), 3);
            nodes[0].children.insert("abs".into(), 4);
            nodes[0].children.insert("loop".into(), 5);
            nodes[1].children.insert("file".into(), 2);
            MockFs { nodes }
        }
    }
    impl FoldFrontend<SliceSource<'_>> for MockFs {
        const TAG: &'static str = "mock";
        fn probe(_s: &mut SliceSource<'_>) -> Result<bool> {
            Ok(true)
        }
        fn open(_s: SliceSource<'_>, _cx: &mut SubstrateCtx<'_>) -> Result<Self> {
            Ok(MockFs::build())
        }
        fn root(&self) -> NodeId {
            0
        }
        fn lookup(
            &mut self,
            dir: NodeId,
            name: &str,
            _cx: &mut SubstrateCtx<'_>,
        ) -> Result<Option<NodeId>> {
            Ok(self.nodes[dir as usize].children.get(name).copied())
        }
        fn read_dir(&mut self, dir: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Vec<DirEntry>> {
            Ok(self.nodes[dir as usize]
                .children
                .iter()
                .map(|(n, &c)| DirEntry {
                    name: n.clone(),
                    node: c,
                    kind: self.nodes[c as usize].kind,
                })
                .collect())
        }
        fn metadata(&mut self, node: NodeId, _cx: &mut SubstrateCtx<'_>) -> Result<Metadata> {
            let n = &self.nodes[node as usize];
            Ok(Metadata {
                kind: n.kind,
                size: n.data.len() as u64,
                mode: 0,
            })
        }
        fn read_at(
            &mut self,
            node: NodeId,
            off: u64,
            buf: &mut [u8],
            _cx: &mut SubstrateCtx<'_>,
        ) -> Result<usize> {
            let d = &self.nodes[node as usize].data;
            let start = off as usize;
            let n = core::cmp::min(buf.len(), d.len().saturating_sub(start));
            buf[..n].copy_from_slice(&d[start..start + n]);
            Ok(n)
        }
        fn read_link(
            &mut self,
            node: NodeId,
            _cx: &mut SubstrateCtx<'_>,
        ) -> Result<Option<Vec<u8>>> {
            let n = &self.nodes[node as usize];
            Ok((n.kind == FileKind::Symlink).then(|| n.data.clone()))
        }
    }

    #[test]
    fn resolves_plain_and_symlinks() {
        let nov = crate::NoVerifier;
        let mut cx = SubstrateCtx { verifier: &nov };
        let mut fs = MockFs::build();
        assert_eq!(read_path(&mut fs, &mut cx, "/a/file").unwrap(), b"hello");
        assert_eq!(read_path(&mut fs, &mut cx, "a/file").unwrap(), b"hello"); // leading slash optional
        assert_eq!(
            read_path(&mut fs, &mut cx, "/./a/./file").unwrap(),
            b"hello"
        ); // '.' ignored
           // relative symlink resolves against its directory
        assert_eq!(read_path(&mut fs, &mut cx, "/rel").unwrap(), b"hello");
        // absolute symlink restarts at root
        assert_eq!(read_path(&mut fs, &mut cx, "/abs").unwrap(), b"hello");
    }

    #[test]
    fn rejects_loops_and_missing() {
        let nov = crate::NoVerifier;
        let mut cx = SubstrateCtx { verifier: &nov };
        let mut fs = MockFs::build();
        assert!(matches!(
            read_path(&mut fs, &mut cx, "/loop"),
            Err(FoldError::InvalidPath(_))
        ));
        assert!(matches!(
            read_path(&mut fs, &mut cx, "/missing"),
            Err(FoldError::NotFound)
        ));
        assert!(matches!(
            read_path(&mut fs, &mut cx, "/a"),
            Err(FoldError::IsDirectory)
        ));
        // read_dir by path
        let names: Vec<String> = read_dir_path(&mut fs, &mut cx, "/a")
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, vec!["file".to_string()]);
    }

    impl MockFs {
        fn add(&mut self, dir: NodeId, name: &str, kind: FileKind, data: &str) -> NodeId {
            let id = self.nodes.len() as NodeId;
            self.nodes.push(MockNode {
                kind,
                data: data.as_bytes().to_vec(),
                children: BTreeMap::new(),
            });
            self.nodes[dir as usize].children.insert(name.into(), id);
            id
        }

        /// `/top`, `/d/f`, `/d/e/g`, and links that reach them through `..`.
        fn parents() -> Self {
            use FileKind::{Directory, Regular, Symlink};
            let mut fs = MockFs::build();
            fs.nodes.truncate(1);
            fs.nodes[0].children.clear();
            fs.add(0, "top", Regular, "top");
            fs.add(0, "f", Regular, "root f");
            let d = fs.add(0, "d", Directory, "");
            fs.add(d, "f", Regular, "in d");
            let e = fs.add(d, "e", Directory, "");
            fs.add(e, "g", Regular, "in e");
            fs.add(e, "same", Symlink, "../e/g");
            fs.add(e, "up1", Symlink, "../f");
            fs.add(e, "up2", Symlink, "../../top");
            fs.add(e, "past", Symlink, "../../../../../top");
            fs.add(e, "abs", Symlink, "/d/../top");
            fs.add(e, "absup", Symlink, "/../d/f");
            fs.add(0, "to_e", Symlink, "d/e");
            fs.add(0, "to_top", Symlink, "top");
            fs.add(d, "chain", Symlink, "e/../e/up1");
            fs.add(d, "spin", Symlink, "../d/spin");
            fs
        }
    }

    fn read(fs: &mut MockFs, path: &str) -> Result<Vec<u8>> {
        let nov = crate::NoVerifier;
        let mut cx = SubstrateCtx { verifier: &nov };
        read_path(fs, &mut cx, path)
    }

    fn assert_reads(cases: &[(&str, &str)]) {
        let mut fs = MockFs::parents();
        for &(path, want) in cases {
            assert_eq!(read(&mut fs, path).unwrap(), want.as_bytes(), "{path}");
        }
    }

    #[test]
    fn dotdot_in_a_path_is_the_parent() {
        assert_reads(&[
            ("/d/../top", "top"),
            ("/d/e/../f", "in d"),
            ("d/e/../../top", "top"),
        ]);
    }

    #[test]
    fn dotdot_stays_at_the_root() {
        assert_reads(&[("..//../top", "top"), ("/d/../../../top", "top")]);
    }

    #[test]
    fn relative_link_targets_resolve_from_the_links_directory() {
        assert_reads(&[
            ("/d/e/same", "in e"),
            ("/d/e/up1", "in d"),
            ("/d/e/up2", "top"),
            ("/d/e/past", "top"),
            ("/to_e/up1", "in d"),
            ("/d/chain", "in d"),
        ]);
    }

    #[test]
    fn absolute_link_targets_restart_at_the_root() {
        assert_reads(&[("/d/e/abs", "top"), ("/d/e/absup", "in d")]);
    }

    #[test]
    fn dotdot_after_a_link_is_the_parent_of_its_target() {
        // `/to_e/..` is `/d`; taken lexically it would be `/`.
        assert_reads(&[("/to_e/../f", "in d"), ("/to_e/../../f", "root f")]);
    }

    #[test]
    fn empty_and_dot_components_around_dotdot() {
        assert_reads(&[(".//d///.././d/./e/..//f", "in d"), ("/d/e/../f", "in d")]);
    }

    #[test]
    fn dotdot_after_a_non_directory_is_refused() {
        let mut fs = MockFs::parents();
        for path in ["/top/..", "/d/f/../f", "/to_top/..", "/d/f/./.."] {
            assert!(
                matches!(read(&mut fs, path), Err(FoldError::NotDirectory)),
                "{path}"
            );
        }
        assert!(matches!(
            read(&mut fs, "/missing/../top"),
            Err(FoldError::NotFound)
        ));
    }

    #[test]
    fn a_loop_through_dotdot_hits_the_link_limit() {
        let mut fs = MockFs::parents();
        assert!(matches!(
            read(&mut fs, "/d/spin"),
            Err(FoldError::InvalidPath("too many symlinks"))
        ));
    }

    #[test]
    fn link_targets_cannot_expand_a_path_without_bound() {
        let mut fs = MockFs::parents();
        fs.add(0, "long", FileKind::Symlink, &"d/../".repeat(3000));
        // Each of these is within the budget alone; following one twice isn't.
        fs.add(0, "half", FileKind::Symlink, &"d/../".repeat(1500));
        for path in ["/long/top", "/half/half/top"] {
            assert!(
                matches!(
                    read(&mut fs, path),
                    Err(FoldError::InvalidPath("path too long"))
                ),
                "{path}"
            );
        }
        assert_eq!(read(&mut fs, "/half/top").unwrap(), b"top");
    }

    #[test]
    fn depth_below_the_root_is_bounded() {
        let mut fs = MockFs::parents();
        // A directory that contains itself, as a hostile image can.
        fs.nodes[0].children.insert("self".into(), 0);
        let deep = |n| "self/".repeat(n) + "top";
        assert_eq!(read(&mut fs, &deep(MAX_PATH_DEPTH - 1)).unwrap(), b"top");
        assert!(matches!(
            read(&mut fs, &deep(MAX_PATH_DEPTH)),
            Err(FoldError::InvalidPath("path too deep"))
        ));
    }

    #[test]
    fn on_disk_dotdot_entries_are_ignored() {
        let mut fs = MockFs::parents();
        let top = fs.nodes[0].children["top"];
        let d = fs.nodes[0].children["d"];
        fs.nodes[d as usize].children.insert("..".into(), top);
        fs.nodes[0].children.insert("..".into(), d);
        assert_eq!(read(&mut fs, "/d/../f").unwrap(), b"root f");
        assert_eq!(read(&mut fs, "/../f").unwrap(), b"root f");
    }

    /// Links whose targets end in `/` or `/.`, on top of [`MockFs::parents`].
    fn slashed() -> MockFs {
        use FileKind::Symlink;
        let mut fs = MockFs::parents();
        fs.add(0, "file_slash", Symlink, "top/");
        fs.add(0, "file_dot", Symlink, "top/.");
        fs.add(0, "onward", Symlink, "file_slash");
        fs.add(0, "dir_slash", Symlink, "d/");
        fs.add(0, "nowhere", Symlink, "gone");
        fs
    }

    #[test]
    fn a_trailing_slash_or_dot_needs_a_directory() {
        let mut fs = slashed();
        for path in [
            "/top/",
            "/top/.",
            "/top//",
            "/top/./",
            "/d/f/",
            "/to_top/",
            "/to_top/.",
            "/file_slash",
            "/file_dot",
            "/onward",
            "/top/x",
        ] {
            assert!(
                matches!(read(&mut fs, path), Err(FoldError::NotDirectory)),
                "{path}"
            );
        }
        for path in ["/gone/", "/nowhere/", "/nowhere/."] {
            assert!(
                matches!(read(&mut fs, path), Err(FoldError::NotFound)),
                "{path}"
            );
        }
    }

    #[test]
    fn a_trailing_slash_follows_a_link_to_a_directory() {
        let nov = crate::NoVerifier;
        let mut cx = SubstrateCtx { verifier: &nov };
        let mut fs = slashed();
        for path in ["/to_e/", "/to_e/.", "/to_e//"] {
            let names = read_dir_path(&mut fs, &mut cx, path).unwrap();
            assert!(names.iter().any(|e| e.name == "g"), "{path}");
        }
        for path in ["/", ".", "/dir_slash", "/dir_slash/"] {
            let md = metadata_path(&mut fs, &mut cx, path).unwrap();
            assert_eq!(md.kind, FileKind::Directory, "{path}");
        }
        assert_eq!(read(&mut fs, "/dir_slash/f").unwrap(), b"in d");
    }

    #[test]
    fn follows_as_many_links_as_linux_does() {
        // `l1` is one link from `top`, `lN` is N.
        let mut fs = MockFs::parents();
        let mut target = String::from("top");
        for n in 1..=41 {
            let name = alloc::format!("l{n}");
            fs.add(0, &name, FileKind::Symlink, &target);
            target = name;
        }
        assert_eq!(read(&mut fs, "/l40").unwrap(), b"top");
        assert!(matches!(
            read(&mut fs, "/l41"),
            Err(FoldError::InvalidPath("too many symlinks"))
        ));
    }
}
