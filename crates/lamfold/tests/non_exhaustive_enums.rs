//! The public enums that can gain variants are `#[non_exhaustive]`, so adding
//! one is not a breaking change.
//!
//! This is an external crate, so for an exhaustive enum the wildcard arm below
//! would be unreachable, and `deny(unreachable_patterns)` would fail the build.

#![deny(unreachable_patterns)]

use lamfold::{Codec, FileKind, FoldError, StreamCodec};

#[test]
fn a_downstream_match_needs_a_wildcard_arm() {
    let error = match FoldError::NotFound {
        FoldError::NotFound
        | FoldError::NotDirectory
        | FoldError::IsDirectory
        | FoldError::InvalidPath(_)
        | FoldError::Corrupt(_)
        | FoldError::Unsupported(_)
        | FoldError::FileTooLarge { .. }
        | FoldError::Decompress(_)
        | FoldError::VerifyFailed(_)
        | FoldError::Io(_) => "known",
        _ => "future",
    };
    let codec = match Codec::Zstd {
        Codec::Deflate | Codec::Zlib | Codec::Lz4 | Codec::Xz | Codec::Zstd | Codec::Lzo => "known",
        _ => "future",
    };
    let kind = match FileKind::Regular {
        FileKind::Regular | FileKind::Directory | FileKind::Symlink | FileKind::Other => "known",
        _ => "future",
    };
    let stream = match StreamCodec::Gzip {
        StreamCodec::Gzip
        | StreamCodec::Zstd
        | StreamCodec::Xz
        | StreamCodec::Lzma
        | StreamCodec::Lz4Legacy
        | StreamCodec::Bzip2
        | StreamCodec::Lzo => "known",
        _ => "future",
    };
    assert_eq!([error, codec, kind, stream], ["known"; 4]);
}

#[cfg(feature = "verify")]
#[test]
fn a_hash_algorithm_match_needs_a_wildcard_arm() {
    use lamfold::HashAlgorithm;
    let algorithm = match HashAlgorithm::Sha256 {
        HashAlgorithm::Sha256 | HashAlgorithm::Sha512 => "known",
        _ => "future",
    };
    assert_eq!(algorithm, "known");
}
