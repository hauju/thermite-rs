use super::*;
use org_tests::tool;
use serde_json::json;

#[sqlx::test]
async fn filtered_reports_use_the_same_traces_and_time_window_on_every_panel(pool: PgPool) {
    let token = seed_key(&pool).await;
    service_traces(&pool).await;
    let base = serve(pool.clone()).await;
    let session = mcp_handshake(&base, &token, "2025-06-18").await;
    let (_, trace) = ingest_crew_trace(&pool, &base).await;
    let preview = |args| tool(&base, &token, &session, "build_agent_report", args);
    let params = json!({"project":"store", "panels":["service_map","run_latency","run_heatmap","run_waterfall"],
        "filters":{"service":"pay & risk","window_hours":2,"failed_only":true}});
    let result = preview(params.clone()).await;
    let data = &result["structuredContent"];
    assert_eq!(data["services"]["edges"][0]["spans"], 2, "{result}");
    assert_eq!(data["cards"][1]["labels"].as_array().unwrap().len(), 3);
    assert_eq!(data["trace_id"], "1".repeat(32));
    assert!(
        data["url"]
            .as_str()
            .unwrap()
            .contains("service=pay+%26+risk&failed_only=true")
    );

    let mut earlier = params.clone();
    earlier["filters"] =
        json!({"window_hours":2,"end_utc":chrono::Utc::now()-chrono::Duration::hours(2)});
    let result = preview(earlier).await;
    let data = &result["structuredContent"];
    assert_eq!(data["services"]["edges"][0]["spans"], 1);
    assert_eq!(data["trace_id"], "2".repeat(32));

    let mut crew = json!({"project":"crew","panels":["tool_latency","model_cost","run_heatmap","run_waterfall"],
        "filters":{"model":"model-a","tool":"lookup","failed_only":true}});
    let data = preview(crew.clone()).await;
    let data = &data["structuredContent"];
    assert_eq!(data["stats"]["runs"], 1);
    assert_eq!(data["cards"][0]["rows"][0][0], "lookup");
    assert_eq!(data["cards"][1]["rows"][0][1], "0.25");
    assert_eq!(data["trace_id"], trace);
    crew["filters"]["tool"] = json!("unknown");
    assert_eq!(
        preview(crew.clone()).await["structuredContent"]["stats"]["runs"],
        0
    );
    crew["trace_id"] = json!(trace);
    assert_eq!(preview(crew).await["isError"], true);

    for filters in [
        json!({"window_hours":0}),
        json!({"window_hours":25}),
        json!({"end_utc":"tomorrow"}),
        json!({"end_utc":"2999-01-01T00:00:00Z"}),
        json!({"service":"   "}),
    ] {
        let mut bad = params.clone();
        bad["filters"] = filters;
        assert_eq!(preview(bad).await["isError"], true);
    }
    let save = |args| tool(&base, &token, &session, "save_agent_report", args);
    for notes in [
        json!({"title":"report","findings":[]}),
        json!({"title":"  ","findings":["test"]}),
        json!({"title":"report","findings":["a".repeat(601)]}),
    ] {
        assert_eq!(
            save(json!({"report":params,"notes":notes})).await["isError"],
            true
        );
    }
    let mut bad = params.clone();
    bad["project"] = json!("other/store");
    assert_eq!(
        save(json!({"report":bad,"notes":{"title":"Private","findings":["test"]}})).await["isError"],
        true
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("select count(*) from saved_agent_reports")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

// Called from the sole test with Topcoat's global session state.
pub(super) async fn saved_investigation(pool: &PgPool, base: &str, cookie: &str) {
    let owner = sqlx::query_scalar(
        "select user_id from organization_members where org_id=1 and role='owner'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let (token, _) =
        crate::server::api_key::create(&Database::from_pool(pool.clone()), owner, 1, "reports")
            .await
            .unwrap();
    let session = mcp_handshake(base, &token, "2025-06-18").await;
    let mut selection = json!({"project":"store","panels":["service_map","run_latency","run_heatmap","run_waterfall"],
        "filters":{"window_hours":2,"service":"pay & risk","failed_only":true}});
    let preview = tool(
        base,
        &token,
        &session,
        "build_agent_report",
        selection.clone(),
    )
    .await;
    let data = &preview["structuredContent"];
    selection["filters"]["end_utc"] = data["end_utc"].clone();
    let save = tool(base,&token,&session,"save_agent_report",json!({
        "report":selection,
        "notes":{"title":"Checkout delays","findings":["<script>unsafe()</script>","Payment retries"],
            "recommendation":"Check the payment provider"}
    })).await;
    let saved = &save["structuredContent"];
    assert_eq!(saved["end_utc"], data["end_utc"], "{save}");
    let path = format!(
        "/projects/store/reports?org=1&id={}",
        saved["id"].as_str().unwrap()
    );
    assert!(saved["url"].as_str().unwrap().ends_with(&path));
    let http = client();
    let get = |path: &str| http.get(format!("{base}{path}")).header("cookie", cookie);
    let html = get(&path)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains("Checkout delays") && html.contains("Check the payment provider"));
    assert!(
        html.contains("&lt;script&gt;unsafe()&lt;/script&gt;")
            && !html.contains("<script>unsafe()")
    );
    assert!(html.contains("Span waterfall · order") && html.contains("pay &amp; risk"));
    assert!(html.contains("data-genui=\"dependencies\""));
    assert!(html.contains("end_utc=") && html.contains("service=pay+%26+risk"));
    let html = html.replace("&amp;", "&");
    let cell = html
        .split("href=\"")
        .filter_map(|s| s.split_once('"'))
        .map(|(href, _)| href)
        .find(|href| href.contains("&band=2#runs"))
        .unwrap();
    assert!(
        cell.contains("caller=checkout&callee=pay+%26+risk")
            && cell.contains("window_hours=2&end_utc=")
    );
    let clicked = get(cell)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(clicked.contains("Span waterfall · order") && clicked.contains("Failed traces only"));
    let list = get("/projects/store/reports?org=1")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(list.contains("Checkout delays"));
    assert_eq!(
        get(&path.replace("/store/", "/other-store/"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        get(&path.replace("org=1", "org=999"))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    let snapshot: String = sqlx::query_scalar("select snapshot::text from saved_agent_reports")
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(!snapshot.contains("intervals") && !snapshot.contains("charge"));
    sqlx::query("delete from trace_spans where project_id=(select id from projects where slug='store' and org_id=1)").execute(pool).await.unwrap();
    let expired = get(&path)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        expired.contains("This trace is no longer available.")
            && expired.contains("Checkout delays")
    );
    assert!(
        expired.contains("data-genui=\"dependencies\"")
            && !expired.contains("Span waterfall · order")
    );
}
