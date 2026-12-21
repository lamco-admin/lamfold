//! What a frontend is handed on every call. No block cache is shared through
//! it: Its keys were bare numbers each format chose for itself, so two formats
//! nested over one cache could read each other's blocks.

use lamfold::{NoVerifier, SubstrateCtx};

#[test]
fn the_context_carries_the_verifier_alone() {
    let verifier = NoVerifier;
    let cx = SubstrateCtx {
        verifier: &verifier,
    };
    // Every field is named, so a new one has to be looked at here.
    let SubstrateCtx { verifier: _ } = cx;
}
