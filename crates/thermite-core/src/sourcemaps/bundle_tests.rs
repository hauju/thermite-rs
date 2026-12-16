use super::*;
use crate::sourcemaps::map::Position;

const SENTRY_CLI: &[u8] = include_bytes!("../../tests/fixtures/source_maps/sentry-cli.bundle");
const VITE_PLUGIN: &[u8] = include_bytes!("../../tests/fixtures/source_maps/vite-plugin.bundle");
const NO_DEBUG_IDS: &[u8] = include_bytes!("../../tests/fixtures/source_maps/no-debug-ids.bundle");

/// The positions are where V8 reported the crash when the recorded builds were run.
#[test]
fn bundles_from_both_tools_resolve_the_crash_that_was_recorded() {
    for (tool, bundle, crash, call) in [
        ("sentry-cli", SENTRY_CLI, (3, 78), (3, 141)),
        ("vite-plugin", VITE_PLUGIN, (1, 424), (1, 487)),
    ] {
        let artifacts = read(bundle).unwrap();
        assert_eq!(artifacts.len(), 1, "{tool}");

        let map = decompress(&artifacts[0].map).unwrap();
        let js = decompress(artifacts[0].minified.as_ref().unwrap()).unwrap();
        let map = Map::decode(&map, Some(&js)).unwrap();
        let at = |(line, column)| Position { line, column };

        let crash = at(crash);
        let original = map.original(crash).unwrap();
        assert_eq!(original.filename, "src/cart.ts", "{tool}");
        assert_eq!(original.line, 6, "{tool}");
        assert_eq!(
            original.context_line.as_deref(),
            Some(r#"    throw new TypeError("Cannot apply discount " + code);"#),
            "{tool}"
        );
        assert_eq!(
            map.declared_name(crash, "e"),
            Some("applyDiscount"),
            "{tool}"
        );

        let call = at(call);
        let caller = map.original(call).unwrap();
        assert_eq!(
            (caller.filename.as_str(), caller.line),
            ("src/main.ts", 4),
            "{tool}"
        );
        assert_eq!(map.called_name(call, "e"), Some("applyDiscount"), "{tool}");
    }
}

#[test]
fn a_build_without_debug_ids_is_told_how_to_add_them() {
    let error = read(NO_DEBUG_IDS).unwrap_err();
    assert!(error.contains("sourcemaps inject"), "{error}");
}

#[test]
fn junk_is_an_error_not_a_panic() {
    assert!(read(b"").is_err());
    assert!(read(b"SYSB\x02\0\0\0").is_err());
    assert!(read(&SENTRY_CLI[..SENTRY_CLI.len() / 2]).is_err());
    // Every single-byte corruption: some still read, none may panic.
    for i in 0..SENTRY_CLI.len() {
        let mut broken = SENTRY_CLI.to_vec();
        broken[i] ^= 0xff;
        let _ = read(&broken);
    }
}

#[test]
fn a_directory_of_countless_files_is_refused_before_it_is_loaded() {
    let error = read(&b"PK\x01\x02".repeat(MAX_FILES + 1)).unwrap_err();
    assert!(error.contains("more than 20000 files"), "{error}");
}
