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

#[test]
fn the_frame_limit_spares_the_crash_and_reports_even_a_partly_skipped_bundle() {
    let frame = |file| json!({"filename": file, "lineno": 1, "colno": 1});
    let mut event = json!({
        "exception": {"stacktrace": {"frames": vec![frame("app.js"); MAX_FRAMES + 1]}},
        "threads": [{"stacktrace": {"frames": [frame("worker.js")]}}],
    });
    let images = HashMap::from([
        ("app.js".into(), Uuid::new_v4()),
        ("worker.js".into(), Uuid::new_v4()),
    ]);
    let (lookups, wanted, bundles) = lookups(&mut event, &images);
    assert_eq!(wanted, [images["app.js"]]);
    assert_eq!(lookups.len(), MAX_FRAMES);
    assert_eq!(lookups.last().unwrap().frame, MAX_FRAMES);
    record_errors(&mut event, bundles);
    assert_eq!(
        event["errors"],
        json!([
            {"type": "js_too_many_sources", "debug_id": images["app.js"], "url": "app.js"},
            {"type": "js_too_many_sources", "debug_id": images["worker.js"], "url": "worker.js"},
        ])
    );
}

#[test]
fn only_the_ten_nearest_bundles_past_the_map_limit_are_reported() {
    let mut images = HashMap::new();
    let mut frames = Vec::new();
    for i in 0..MAX_MAPS + 12 {
        let file = format!("{i}.js");
        frames.push(json!({"filename": file, "lineno": 1, "colno": 1}));
        images.insert(file, Uuid::new_v4());
    }
    let mut event = json!({"stacktrace": {"frames": frames}});
    let (_, wanted, bundles) = lookups(&mut event, &images);
    assert_eq!(wanted.len(), MAX_MAPS);
    record_errors(&mut event, bundles);
    let errors = event["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 10);
    assert_eq!(errors[0]["url"], "11.js");
    assert_eq!(errors[9]["url"], "2.js");
}
