use super::*;

fn at(line: u32, column: u32) -> Position {
    Position { line, column }
}

/// `sources` and `contents` are JSON arrays.
fn map(sources: &str, names: &str, mappings: &str, contents: &str) -> Vec<u8> {
    format!(
        r#"{{"version":3,"sources":{sources},"names":{names},"mappings":"{mappings}","sourcesContent":{contents}}}"#
    )
    .into_bytes()
}

#[test]
fn a_position_past_the_end_of_the_map_resolves_to_nothing() {
    let map = Map::decode(&map(r#"["a.ts"]"#, "[]", "AAAA", r#"["one"]"#), None).unwrap();

    assert_eq!(map.original(at(1, 1)).unwrap().filename, "a.ts");
    // The nearest earlier token is on line 1, and says nothing about line 2.
    assert!(map.original(at(2, 1)).is_none());
    assert!(map.original(at(0, 0)).is_none());
}

#[test]
fn context_stops_at_the_edges_of_the_file() {
    // Line 1 of the bundle comes from line 2 of the source.
    let map = map(r#"["a.ts"]"#, "[]", "AACA", r#"["one\ntwo\r\nthree"]"#);
    let original = Map::decode(&map, None).unwrap().original(at(1, 1)).unwrap();

    assert_eq!(original.line, 2);
    assert_eq!(original.pre_context, ["one"]);
    assert_eq!(original.context_line.as_deref(), Some("two"));
    assert_eq!(original.post_context, ["three"]);
}

#[test]
fn a_map_without_source_text_still_gives_the_position() {
    let map = br#"{"version":3,"sources":["a.ts"],"names":[],"mappings":"AACA"}"#;
    let original = Map::decode(map, None).unwrap().original(at(1, 1)).unwrap();

    assert_eq!((original.filename.as_str(), original.line), ("a.ts", 2));
    assert_eq!(original.context_line, None);
}

#[test]
fn an_indexed_map_is_flattened() {
    let map = br#"{"version":3,"sections":[
        {"offset":{"line":0,"column":0},"map":{"version":3,"sources":["a.ts"],"names":[],"mappings":"AAAA"}},
        {"offset":{"line":1,"column":0},"map":{"version":3,"sources":["b.ts"],"names":[],"mappings":"AAAA"}}
    ]}"#;
    let map = Map::decode(map, None).unwrap();

    assert_eq!(map.original(at(1, 1)).unwrap().filename, "a.ts");
    assert_eq!(map.original(at(2, 1)).unwrap().filename, "b.ts");
}

#[test]
fn columns_count_utf16_units() {
    // The emoji is one character, two UTF-16 units and four bytes, so `t` sits at column 14.
    let js = "/*\u{1f600}*/function t(){}";
    let map = map(r#"["a.ts"]"#, r#"["total"]"#, "eAASA", "[null]");
    let map = Map::decode(&map, Some(js.as_bytes())).unwrap();

    assert_eq!(js.encode_utf16().take(15).count(), 15);
    assert_eq!(map.declared_name(at(1, 18), "t"), Some("total"));
    assert_eq!(map.declared_name(at(1, 18), "x"), None);
}

#[test]
fn only_a_declaration_names_a_function() {
    // `t` is mapped to a name at column 0, but it is a call there.
    let map = map(r#"["a.ts"]"#, r#"["total"]"#, "AAAAA", "[null]");
    let map = Map::decode(&map, Some(b"t();notfunction t")).unwrap();

    assert_eq!(map.declared_name(at(1, 5), "t"), None);
    // As a call site it is exactly what is wanted, and only for the function being called.
    assert_eq!(map.called_name(at(1, 1), "t"), Some("total"));
    assert_eq!(map.called_name(at(1, 1), "tt"), None);
    assert_eq!(map.called_name(at(1, 1), ""), None);
}

/// Vite's output for three functions, two of which it gave the same letter.
const REUSED_LETTERS: &str = r#"function e(){function e(t){return t>5?1:e(t+1)+1}return e(0)}var t=e=>{let t=e=>{if(e>1)throw Error(`x`);return t(e+1)+1};return e?t(0)+1:0};function n({a:e,b:t}){if(e)throw Error(`y`+t.c);return{a:e}}var r=()=>[e,()=>t(!0),()=>n({a:1,b:{c:2}})].map(e=>{try{return e()}catch(e){return e.stack}});export{e as first,r as run,t as second,n as third};"#;
const REUSED_LETTERS_MAP: &str = r#"{"version":3,"file":"n.js","names":["first","helper","n","second","go","fail","third","a","b","run","f"],"sources":["../src2/main.ts"],"sourcesContent":["export function first() { function helper(n: number) { if (n > 5) return 1; return helper(n + 1) + 1; } return helper(0); }\nexport const second = (go: boolean) => { const fail = (n: number) => { if (n > 1) throw new Error(\"x\"); return fail(n + 1) + 1; }; return go ? fail(0) + 1 : 0; };\nexport function third({ a, b }: { a: number; b: { c: number } }) { if (a) { throw new Error(\"y\" + b.c); } return { a }; }\nexport const run = () => [first, () => second(true), () => third({ a: 1, b: { c: 2 } })].map(f => { try { return f(); } catch (e: any) { return e.stack; } });\n"],"mappings":"AAAA,SAAgBA,GAAQ,CAAE,SAASC,EAAOC,EAAW,CAAuB,OAAjBA,EAAI,EAAU,EAAUD,EAAOC,EAAI,CAAC,EAAI,CAAG,CAAE,OAAOD,EAAO,CAAC,CAAG,CAC1H,IAAaE,EAAUC,GAAgB,CAAE,IAAMC,EAAQH,GAAc,CAAE,GAAIA,EAAI,EAAG,MAAU,MAAM,GAAG,EAAG,OAAOG,EAAKH,EAAI,CAAC,EAAI,CAAG,EAAG,OAAOE,EAAKC,EAAK,CAAC,EAAI,EAAI,CAAG,EAChK,SAAgBC,EAAM,CAAEC,IAAGC,KAAsC,CAAE,GAAID,EAAK,MAAU,MAAM,IAAMC,EAAE,CAAC,EAAK,MAAO,CAAED,GAAE,CAAG,CACxH,IAAaE,MAAY,CAACT,MAAaG,EAAO,EAAI,MAASG,EAAM,CAAE,EAAG,EAAG,EAAG,CAAE,EAAG,CAAE,CAAE,CAAC,CAAC,CAAC,CAAC,IAAII,GAAK,CAAE,GAAI,CAAE,OAAOA,EAAE,CAAG,OAAS,EAAQ,CAAE,OAAO,EAAE,KAAO,CAAE,CAAC,E"}"#;

#[test]
fn a_function_is_not_named_after_a_neighbour_with_the_same_letter() {
    let map = Map::decode(
        REUSED_LETTERS_MAP.as_bytes(),
        Some(REUSED_LETTERS.as_bytes()),
    )
    .unwrap();
    let name = |code: &str, function: &str| {
        let column = REUSED_LETTERS.find(code).unwrap() as u32 + 1;
        map.declared_name(at(1, column), function)
    };

    // `function e(){function e(t){…}return e(0)}`: past the inner one, `e` is the outer.
    assert_eq!(name("return t>5", "e"), Some("helper"));
    assert_eq!(name("return e(0)", "e"), Some("first"));
    // Braces in the parameters do not close the body.
    assert_eq!(name("throw Error(`y`", "n"), Some("third"));
    // After it has closed there is nothing called `n`, and no name is better than that one.
    assert_eq!(name("return e()}catch", "n"), None);
}

#[test]
fn bundler_paths_become_repository_paths() {
    for (source, expected) in [
        ("../../src/cart.ts", "src/cart.ts"),
        ("./src/cart.ts", "src/cart.ts"),
        ("src/cart.ts", "src/cart.ts"),
        ("webpack://shop/./src/cart.ts", "src/cart.ts"),
        ("webpack:///./src/cart.ts", "src/cart.ts"),
        ("webpack:///src/cart.ts", "src/cart.ts"),
        ("webpack://_N_E/./app/page.tsx?3a1f", "app/page.tsx"),
        ("turbopack:///[project]/src/cart.ts", "src/cart.ts"),
        // Not ours to interpret: an absolute path and a real URL stay what they are.
        ("/srv/app/cart.ts", "/srv/app/cart.ts"),
        (
            "https://cdn.example/cart.ts?v=1",
            "https://cdn.example/cart.ts?v=1",
        ),
    ] {
        assert_eq!(clean_path(source), expected, "{source}");
    }
}

#[test]
fn dependencies_and_bundler_runtime_are_not_the_app() {
    assert!(is_library("../../node_modules/react-dom/index.js"));
    assert!(is_library("webpack://shop/webpack/bootstrap"));
    assert!(!is_library("../../src/webpack/plugin.ts"));
}

#[test]
fn a_long_source_line_keeps_the_part_that_failed() {
    let line = format!("{}throw{}", "a".repeat(5_000), "b".repeat(5_000));
    let snippet = snip(&line, 5_000);

    assert_eq!(snippet.chars().count(), MAX_LINE_CHARS);
    assert!(snippet.contains("throw"));
}

/// Each of these is small on the wire and would take gigabytes to decode.
#[test]
fn maps_that_expand_are_refused_before_decoding() {
    let root = format!(
        r#"{{"version":3,"sourceRoot":"{}","sources":[{}"a"],"mappings":""}}"#,
        "r".repeat(100_000),
        r#""a","#.repeat(50_000)
    );
    let names = format!(
        r#"{{"version":3,"names":[{}1],"mappings":""}}"#,
        "1,".repeat(4_000_000)
    );
    let nested = format!(
        r#"{{"version":3,"sections":[{{"offset":{{"line":0,"column":0}},"map":{root}}}]}}"#
    );

    for (kind, map) in [("root", root), ("names", names), ("nested", nested)] {
        let error = Map::decode(map.as_bytes(), None).err();
        assert_eq!(
            error.as_deref(),
            Some("the map is too large to decode"),
            "{kind}"
        );
    }
}

#[test]
fn junk_is_an_error_not_a_panic() {
    for junk in [
        "".to_string(),
        "null".into(),
        "[]".into(),
        "[".repeat(1_000_000),
        r#"{"version":3,"sources":[],"names":[],"mappings":"AAAAA"}"#.into(),
        r#"{"version":3,"sources":["a"],"names":[],"mappings":"gggggggggggggggE"}"#.into(),
    ] {
        assert!(Map::decode(junk.as_bytes(), None).is_err());
    }

    let hermes =
        br#"{"version":3,"sources":["a"],"names":[],"mappings":"","x_facebook_sources":[null]}"#;
    assert_eq!(Map::decode(hermes, None).err().as_deref(), Some(HERMES));
}

/// The reason the function names are found by scanning text. A real parser aborts the process here.
#[test]
fn deeply_nested_javascript_is_only_text() {
    let js = "(".repeat(5_000_000);
    let map = map(r#"["a.ts"]"#, "[]", "AAAA", "[null]");

    let map = Map::decode(&map, Some(js.as_bytes())).unwrap();
    assert_eq!(map.declared_name(at(1, 4_000_000), "t"), None);
}
