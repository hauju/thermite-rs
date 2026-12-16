use super::*;

/// A map of `weight` bytes as far as the cache is concerned.
fn sized(weight: usize) -> Option<Arc<Map>> {
    let map = br#"{"version":3,"sources":["a"],"names":[],"mappings":"AAAA"}"#;
    let mut map = Map::decode(map, None).unwrap();
    map.weight = weight;
    Some(Arc::new(map))
}

#[test]
fn the_cache_stays_in_budget_and_drops_what_was_used_longest_ago() {
    let cache = Cache::default();
    let uploaded = Utc::now();
    let key = |n| (1, Uuid::from_u128(n));

    cache.put(key(1), uploaded, sized(CACHE_BYTES / 2 - 4096));
    cache.put(key(2), uploaded, sized(CACHE_BYTES / 2 - 4096));
    assert!(cache.get(key(1), uploaded).is_some());
    cache.put(key(3), uploaded, sized(CACHE_BYTES / 2 - 4096));

    assert!(cache.get(key(1), uploaded).is_some());
    assert!(cache.get(key(2), uploaded).is_none());
    assert!(cache.get(key(3), uploaded).is_some());

    // One map past the budget is still kept, or every event would decode it again.
    cache.put(key(4), uploaded, sized(CACHE_BYTES * 2));
    assert!(cache.get(key(4), uploaded).is_some());
    assert!(cache.get(key(3), uploaded).is_none());
}

#[test]
fn a_newer_upload_is_not_served_from_the_cache() {
    let cache = Cache::default();
    let (key, uploaded) = ((1, Uuid::nil()), Utc::now());
    cache.put(key, uploaded, sized(1));

    assert!(cache.get(key, uploaded).is_some());
    assert!(
        cache
            .get(key, uploaded + chrono::Duration::seconds(1))
            .is_none()
    );
}

#[test]
fn frames_are_found_wherever_an_sdk_puts_them() {
    let stack = json!({ "stacktrace": { "frames": [{ "lineno": 1 }] } });
    let mut event = json!({
        "exception": { "values": [stack, { "type": "NoStack" }, stack] },
        "threads": [stack],
        "stacktrace": { "frames": [{ "lineno": 1 }] },
    });
    assert_eq!(stacks(&mut event).len(), 4);

    for mut junk in [
        json!(null),
        json!([]),
        json!({ "exception": 1, "threads": { "values": 2 }, "stacktrace": { "frames": {} } }),
    ] {
        assert!(stacks(&mut junk).is_empty());
    }
}
