//! An eviction costs no walk over the whole cache.

use std::time::{Duration, Instant};

use lamfold::BlockCache;

#[test]
fn eviction_does_not_scan_the_cache() {
    const HELD: u64 = 1 << 16;
    const INSERTS: u64 = 200_000;
    let mut cache = BlockCache::new(HELD as usize);
    let start = Instant::now();
    for key in 0..INSERTS {
        cache.insert(key, vec![0u8; 1]);
        // Far under the limit below unless each eviction reads every entry,
        // which takes billions of steps here.
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{key} of {INSERTS} inserts took {:?}",
            start.elapsed()
        );
    }
    assert_eq!(cache.len_bytes(), HELD as usize);
    assert!(cache.get(INSERTS - HELD - 1).is_none());
    assert!(cache.get(INSERTS - HELD).is_some());
}
