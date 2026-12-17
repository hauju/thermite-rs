//! Source maps end to end: the upload conversation a build tool has, and what a browser event
//! looks like once its frames are resolved.

mod common;

use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use common::*;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use sqlx::PgPool;
use thermite_core::ThermiteState;
use thermite_core::protocol::grouping::group;
use thermite_core::retention::{Policy, sweep};
use tower::ServiceExt;

const SENTRY_CLI: &[u8] = include_bytes!("fixtures/source_maps/sentry-cli.bundle");
const NO_DEBUG_IDS: &[u8] = include_bytes!("fixtures/source_maps/no-debug-ids.bundle");
const DEBUG_ID: &str = "21e10acf-e600-578c-a704-07e2341e6389";
const BUNDLE_URL: &str = "https://shop.example/assets/app.js";

async fn call(state: &ThermiteState, request: Request<Body>) -> Response<Body> {
    thermite_core::source_map_routes(state.clone())
        .layer(axum::Extension(ORG))
        .oneshot(request)
        .await
        .unwrap()
}

fn sha1(bytes: &[u8]) -> String {
    Sha1::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

async fn send_chunk(state: &ThermiteState, chunk: &[u8]) -> StatusCode {
    let mut body =
        b"--x\r\nContent-Disposition: form-data; name=\"file\"; filename=\"chunk\"\r\n\r\n"
            .to_vec();
    body.extend(chunk);
    body.extend(b"\r\n--x--\r\n");
    let request = Request::post("/api/0/organizations/acme/chunk-upload/")
        .header("Content-Type", "multipart/form-data; boundary=x")
        .body(Body::from(body))
        .unwrap();
    call(state, request).await.status()
}

async fn assemble(state: &ThermiteState, project: &str, bundle: &[u8], chunks: &[&[u8]]) -> Value {
    let body = json!({
        "checksum": sha1(bundle),
        "chunks": chunks.iter().map(|c| sha1(c)).collect::<Vec<_>>(),
        "projects": [project],
        "version": "undefined",
    });
    let request = Request::post("/api/0/organizations/acme/artifactbundle/assemble/")
        .header("Content-Type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    body_json(call(state, request).await).await
}

async fn upload(state: &ThermiteState, project: &str, bundle: &[u8]) -> Value {
    assert_eq!(send_chunk(state, bundle).await, StatusCode::OK);
    assemble(state, project, bundle, &[bundle]).await
}

/// The event `@sentry/browser` sent for the recorded build, positions included.
fn browser_event(debug_id: &str) -> Value {
    let frame = |function: &str, colno: u32| json!({ "filename": BUNDLE_URL, "function": function, "in_app": true, "lineno": 3, "colno": colno });
    json!({
        "event_id": uuid::Uuid::new_v4().simple().to_string(),
        "timestamp": hours_ago(1),
        "platform": "javascript",
        "exception": { "values": [{
            "type": "TypeError",
            "value": "Cannot apply discount boom",
            "stacktrace": { "frames": [frame("?", 177), frame("?", 141), frame("e", 78)] },
        }]},
        "debug_meta": { "images": [
            { "type": "sourcemap", "code_file": BUNDLE_URL, "debug_id": debug_id },
        ]},
    })
}

/// Sends one event and returns it as stored.
async fn ingest(state: &ThermiteState, project_id: i64, event: Value) -> Value {
    let id: uuid::Uuid = event["event_id"].as_str().unwrap().parse().unwrap();
    let body = envelope(json!({}), &[(json!({ "type": "event" }), event)]);
    let response = send(
        state.clone(),
        envelope_request(project_id, PUBLIC_KEY, body),
    )
    .await;
    assert_status(&response, StatusCode::OK);
    sqlx::query_scalar("select data from events where event_id = $1")
        .bind(id)
        .fetch_one(&state.db)
        .await
        .unwrap()
}

fn frames(event: &Value) -> &Vec<Value> {
    event["exception"]["values"][0]["stacktrace"]["frames"]
        .as_array()
        .unwrap()
}

async fn stored_maps(db: &PgPool) -> i64 {
    sqlx::query_scalar("select count(*) from source_maps")
        .fetch_one(db)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_uploaded_map_turns_a_minified_stack_into_source(db: PgPool) {
    let project_id = create_project(&db, "shop", PUBLIC_KEY).await;
    let state = state(db.clone());

    // Three frames, one missing bundle. Recording it must not move the issue.
    let event = browser_event(DEBUG_ID);
    let fingerprint = group(&event).hash;
    let before = ingest(&state, project_id, event).await;
    assert_eq!(frames(&before)[2]["filename"], json!(BUNDLE_URL));
    assert_eq!(
        before["errors"],
        json!([
            { "type": "js_no_source", "url": BUNDLE_URL, "debug_id": DEBUG_ID }
        ])
    );
    assert_eq!(group(&before).hash, fingerprint);

    let done = upload(&state, "shop", SENTRY_CLI).await;
    assert_eq!(done, json!({ "state": "ok", "missingChunks": [] }));

    let after = ingest(&state, project_id, browser_event(DEBUG_ID)).await;
    assert!(after.get("errors").is_none());
    let crash = &frames(&after)[2];
    assert_eq!(crash["filename"], json!("src/cart.ts"));
    assert_eq!(crash["function"], json!("applyDiscount"));
    assert_eq!(crash["lineno"], json!(6));
    assert_eq!(
        crash["context_line"],
        json!(r#"    throw new TypeError("Cannot apply discount " + code);"#)
    );
    assert_eq!(crash["pre_context"].as_array().unwrap().len(), 5);
    assert_eq!(crash["in_app"], json!(true));
    assert_eq!(
        crash["data"]["minified"],
        json!(format!("{BUNDLE_URL}:3:78"))
    );
    assert_eq!(frames(&after)[1]["filename"], json!("src/main.ts"));

    // One issue throughout: resolving changes how an event reads, not which bug it is.
    let issues = issues(&db).await;
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].times_seen, 2);
    assert_eq!(
        issues[0].culprit.as_deref(),
        Some("src/cart.ts in applyDiscount")
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn only_bundles_in_the_stack_are_reported_after_the_sdks_own_errors(db: PgPool) {
    let project_id = create_project(&db, "shop", PUBLIC_KEY).await;
    let state = state(db);
    let mut event = browser_event(DEBUG_ID);
    let sdk = json!({"type": "invalid_data", "name": "timestamp"});
    event["errors"] = json!([sdk]);
    let outer = uuid::Uuid::new_v4();
    event["debug_meta"]["images"].as_array_mut().unwrap().extend([
        json!({"type": "sourcemap", "code_file": "outer.js", "debug_id": outer}),
        json!({"type": "sourcemap", "code_file": "unused.js", "debug_id": uuid::Uuid::new_v4()}),
        json!({"type": "sourcemap", "code_file": "mirror.js", "debug_id": DEBUG_ID}),
    ]);
    event["exception"]["values"][0]["stacktrace"]["frames"][0]["filename"] = json!("outer.js");
    event["exception"]["values"][0]["stacktrace"]["frames"][1]["filename"] = json!("mirror.js");

    let stored = ingest(&state, project_id, event).await;
    assert_eq!(
        stored["errors"],
        json!([
            sdk,
            { "type": "js_no_source", "url": BUNDLE_URL, "debug_id": DEBUG_ID },
            { "type": "js_no_source", "url": "outer.js", "debug_id": outer },
        ])
    );

    let mut event = browser_event(DEBUG_ID);
    event["errors"] = json!({"unexpected": true});
    let stored = ingest(&state, project_id, event).await;
    assert_eq!(stored["errors"], json!({"unexpected": true}));
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_event_survives_whatever_its_maps_look_like(db: PgPool) {
    let project_id = create_project(&db, "shop", PUBLIC_KEY).await;
    let state = state(db.clone());
    upload(&state, "shop", SENTRY_CLI).await;

    // A debug ID nobody uploaded, one that is not a UUID, and a position outside the bundle.
    let unknown = browser_event("00000000-0000-0000-0000-000000000000");
    let invalid = browser_event("nope");
    let mut outside = browser_event(DEBUG_ID);
    outside["exception"]["values"][0]["stacktrace"]["frames"][2]["lineno"] = json!(9_000);
    let stored = ingest(&state, project_id, unknown).await;
    assert_eq!(frames(&stored)[2]["filename"], json!(BUNDLE_URL));
    assert_eq!(stored["errors"][0]["type"], "js_no_source");
    for event in [invalid, outside] {
        let stored = ingest(&state, project_id, event).await;
        assert_eq!(frames(&stored)[2]["filename"], json!(BUNDLE_URL));
        assert!(stored.get("errors").is_none());
    }

    // A row that no longer decodes, as a bad write or a format change would leave it.
    sqlx::query("update source_maps set map = 'x', uploaded_at = now() + interval '1 second'")
        .execute(&db)
        .await
        .unwrap();
    let stored = ingest(&state, project_id, browser_event(DEBUG_ID)).await;
    assert_eq!(frames(&stored)[2]["filename"], json!(BUNDLE_URL));
    assert_eq!(
        stored["errors"],
        json!([
            { "type": "js_invalid_source", "url": BUNDLE_URL, "debug_id": DEBUG_ID }
        ])
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn maps_are_not_shared_between_projects(db: PgPool) {
    create_project(&db, "shop", "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").await;
    let other = create_project(&db, "other", PUBLIC_KEY).await;
    let state = state(db.clone());
    upload(&state, "shop", SENTRY_CLI).await;

    // Anyone can read a debug ID out of a public bundle; it must not fetch someone's source.
    let stored = ingest(&state, other, browser_event(DEBUG_ID)).await;
    assert_eq!(frames(&stored)[2]["filename"], json!(BUNDLE_URL));
}

#[sqlx::test(migrations = "../../migrations")]
async fn chunks_are_asked_for_then_put_back_together(db: PgPool) {
    create_project(&db, "shop", PUBLIC_KEY).await;
    let state = state(db.clone());
    let (first, second) = SENTRY_CLI.split_at(700);

    let answer = assemble(&state, "shop", SENTRY_CLI, &[first, second]).await;
    assert_eq!(
        answer,
        json!({ "state": "not_found", "missingChunks": [sha1(first), sha1(second)] })
    );

    send_chunk(&state, second).await;
    let answer = assemble(&state, "shop", SENTRY_CLI, &[first, second]).await;
    assert_eq!(answer["missingChunks"], json!([sha1(first)]));

    send_chunk(&state, first).await;
    // In the wrong order they are not the file that was promised.
    let answer = assemble(&state, "shop", SENTRY_CLI, &[second, first]).await;
    assert_eq!(answer["state"], json!("error"));
    assert_eq!(stored_maps(&db).await, 0);

    let answer = assemble(&state, "shop", SENTRY_CLI, &[first, second]).await;
    assert_eq!(answer["state"], json!("ok"));
    assert_eq!(stored_maps(&db).await, 1);

    let left: i64 = sqlx::query_scalar("select count(*) from upload_chunks")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_useless_upload_fails_and_says_why(db: PgPool) {
    create_project(&db, "shop", PUBLIC_KEY).await;
    let state = state(db.clone());

    let answer = upload(&state, "shop", NO_DEBUG_IDS).await;
    assert_eq!(answer["state"], json!("error"));
    assert!(answer["detail"].as_str().unwrap().contains("inject"));

    let answer = upload(&state, "typo", SENTRY_CLI).await;
    assert_eq!(
        answer["detail"],
        json!(r#"there is no project "typo" in this organization"#)
    );
    assert_eq!(stored_maps(&db).await, 0);
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_advertised_options_are_the_ones_that_work(db: PgPool) {
    let state = state(db.clone());
    let options = call(
        &state,
        Request::get("/api/0/organizations/acme/chunk-upload/")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let options = body_json(options).await;
    assert_eq!(
        options["url"],
        json!("http://localhost:9000/api/0/organizations/acme/chunk-upload/")
    );

    // `sentry-cli` 2 falls back to an upload method this server lacks unless all of these are here.
    for method in ["release_files", "artifact_bundles", "artifact_bundles_v2"] {
        assert!(
            options["accept"]
                .as_array()
                .unwrap()
                .contains(&json!(method))
        );
    }

    // axum's own default limit is 2 MB, which would fail exactly the uploads worth splitting.
    let size = options["chunkSize"].as_u64().unwrap() as usize;
    assert_eq!(send_chunk(&state, &vec![0; size]).await, StatusCode::OK);
    assert_eq!(
        send_chunk(&state, &vec![0; size + 1]).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn retention_drops_unused_maps_and_abandoned_chunks(db: PgPool) {
    create_project(&db, "shop", PUBLIC_KEY).await;
    let state = state(db.clone());
    upload(&state, "shop", SENTRY_CLI).await;
    send_chunk(&state, b"abandoned").await;

    // Uploaded long ago but needed yesterday: a release that is still live.
    sqlx::query(
        "update source_maps set uploaded_at = now() - interval '2 years',
                                last_used_at = now() - interval '1 day'",
    )
    .execute(&db)
    .await
    .unwrap();
    let swept = sweep(&db, &Policy::default()).await.unwrap();
    assert_eq!((swept.source_maps, swept.upload_chunks), (0, 0));

    sqlx::query("update source_maps set last_used_at = now() - interval '91 days'")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("update upload_chunks set created_at = now() - interval '2 hours'")
        .execute(&db)
        .await
        .unwrap();
    let swept = sweep(&db, &Policy::default()).await.unwrap();
    assert_eq!((swept.source_maps, swept.upload_chunks), (1, 1));
}

#[sqlx::test(migrations = "../../migrations")]
async fn using_a_map_keeps_it(db: PgPool) {
    let project_id = create_project(&db, "shop", PUBLIC_KEY).await;
    let state = state(db.clone());
    upload(&state, "shop", SENTRY_CLI).await;
    sqlx::query("update source_maps set last_used_at = now() - interval '30 days'")
        .execute(&db)
        .await
        .unwrap();

    ingest(&state, project_id, browser_event(DEBUG_ID)).await;

    let fresh: bool =
        sqlx::query_scalar("select last_used_at > now() - interval '1 minute' from source_maps")
            .fetch_one(&db)
            .await
            .unwrap();
    assert!(fresh);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_full_project_loses_the_maps_it_has_not_needed(db: PgPool) {
    let project_id = create_project(&db, "shop", PUBLIC_KEY).await;
    let other = create_project(&db, "other", "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").await;
    // Ten bytes each. The first is the oldest upload but was needed today.
    for (project, id, uploaded, used) in [
        (project_id, 1, 300, 0),
        (project_id, 2, 20, 20),
        (project_id, 3, 10, 10),
        (other, 4, 400, 400),
    ] {
        sqlx::query(
            "insert into source_maps (project_id, debug_id, map, uploaded_at, last_used_at)
             values ($1, $2, 'ten bytes!', now() - make_interval(days => $3),
                                           now() - make_interval(days => $4))",
        )
        .bind(project)
        .bind(uuid::Uuid::from_u128(id))
        .bind(uploaded)
        .bind(used)
        .execute(&db)
        .await
        .unwrap();
    }

    let mut conn = db.acquire().await.unwrap();
    let evicted = thermite_core::sourcemaps::upload::evict(&mut conn, project_id, 25)
        .await
        .unwrap();
    assert_eq!(evicted, 1);

    let left: Vec<uuid::Uuid> =
        sqlx::query_scalar("select debug_id from source_maps order by debug_id")
            .fetch_all(&db)
            .await
            .unwrap();
    assert_eq!(left, [1, 3, 4].map(uuid::Uuid::from_u128));
}

/// Each map is as large as an upload may make it. The DSN and the debug IDs are public, so an event
/// naming many of them must not decode them all into memory together.
#[sqlx::test(migrations = "../../migrations")]
async fn one_event_cannot_hold_every_map_in_memory(db: PgPool) {
    let project_id = create_project(&db, "shop", PUBLIC_KEY).await;
    let state = state(db.clone());
    let map = format!(
        r#"{{"version":3,"sources":["src/a.ts"],"names":[],"mappings":"{}AAAA"}}"#,
        "AAAA,".repeat(2_000_000)
    );
    let stored = zstd::encode_all(map.as_bytes(), 3).unwrap();
    assert!(
        stored.len() < 10_000,
        "cheap to store, so the stored size is no defence"
    );

    let mut event = browser_event(DEBUG_ID);
    let (mut frames_in, mut images) = (Vec::new(), Vec::new());
    for n in 1..=4u128 {
        let (id, url) = (
            uuid::Uuid::from_u128(n),
            format!("https://shop.example/{n}.js"),
        );
        sqlx::query("insert into source_maps (project_id, debug_id, map) values ($1, $2, $3)")
            .bind(project_id)
            .bind(id)
            .bind(&stored)
            .execute(&db)
            .await
            .unwrap();
        frames_in.push(json!({ "filename": url, "lineno": 1, "colno": 1 }));
        images.push(json!({ "type": "sourcemap", "code_file": url, "debug_id": id }));
    }
    event["exception"]["values"][0]["stacktrace"]["frames"] = json!(frames_in);
    event["debug_meta"]["images"] = json!(images);

    let stored = ingest(&state, project_id, event).await;
    let resolved: Vec<bool> = frames(&stored)
        .iter()
        .map(|frame| frame["filename"] == json!("src/a.ts"))
        .collect();
    // Only one fits, and it is the one that crashed.
    assert_eq!(resolved, [false, false, false, true]);
    assert_eq!(stored["errors"].as_array().unwrap().len(), 3);
    assert_eq!(stored["errors"][0]["type"], "js_too_many_sources");
    assert_eq!(stored["errors"][0]["url"], "https://shop.example/3.js");
}
