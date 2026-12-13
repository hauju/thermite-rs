mod common;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use common::{
    PUBLIC_KEY, body_json, create_project, envelope, envelope_request, error_event, send, state,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use thermite_core::{
    api::traces,
    retention::{Policy, sweep},
};

const ID: &str = "1234567890abcdef1234567890abcdef";
const ROOT: &str = "1234567890abcdef";
fn span(id: &str, failed: bool) -> Value {
    json!({"traceId":ID,"spanId":id,"name":"crew.delegate","startTimeUnixNano":"1000000","endTimeUnixNano":2000000,
        "status":{"code":if failed{2}else{0},"message":"private error"}})
}
fn request(project: i64, key: &str, spans: Vec<Value>) -> Request<Body> {
    let data = json!({"resourceSpans":[{"resource":{"attributes":[{"key":"service.name","value":{"stringValue":"oxidt-ci"}}]},"scopeSpans":[{"spans":spans}]}]});
    Request::post(format!("/api/{project}/otlp/v1/traces"))
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", "application/json")
        .body(Body::from(data.to_string()))
        .unwrap()
}

#[sqlx::test(migrations = "../../migrations")]
async fn late_parent_and_retries_preserve_cost_and_project_scoped_errors(db: PgPool) {
    let a = create_project(&db, "crew", PUBLIC_KEY).await;
    let b = create_project(&db, "other", &"b".repeat(32)).await;
    let state = state(db.clone());
    let mut child = span("8888888888888888", true);
    child["parentSpanId"] = json!(ROOT);
    child["name"] = json!("oxidt.agent.usage");
    child["attributes"] = json!([
        {"key":"oxidt.agent.input_tokens","value":{"intValue":"42"}},
        {"key":"oxidt.agent.cost_usd","value":{"doubleValue":0.12}},
        {"key":"gen_ai.prompt","value":{"stringValue":"private prompt"}}
    ]);
    for spans in [vec![child.clone()], vec![span(ROOT, false), child]] {
        let response = send(state.clone(), request(a, PUBLIC_KEY, spans)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_json(response).await, json!({}));
    }
    assert!(
        traces::recent(&db, common::ORG, "other", false, Some(5))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        traces::get(&db, common::ORG, "other", ID).await,
        Err(thermite_core::AppError::NotFound)
    ));
    assert_eq!(
        send(
            state.clone(),
            request(b, &"b".repeat(32), vec![span(ROOT, false)])
        )
        .await
        .status(),
        200
    );
    let mut error = error_event(&"3".repeat(32), "Timeout", "slow");
    error["contexts"] = json!({"trace":{"trace_id":ID.to_uppercase(),"span_id":ROOT}});
    let response = send(
        state.clone(),
        envelope_request(
            a,
            PUBLIC_KEY,
            envelope(json!({}), &[(json!({"type":"event"}), error)]),
        ),
    )
    .await;
    assert_eq!(response.status(), 200);
    let item = traces::get(&db, common::ORG, "crew", ID).await.unwrap();
    assert_eq!(item.issue_ids.len(), 1);
    assert_eq!(item.summary.spans, 2);
    assert_eq!(item.summary.name, "crew.delegate");
    assert_eq!(item.summary.input_tokens, Some(42));
    assert_eq!(item.summary.cost_usd, Some(0.12));
    assert!(item.summary.failed);
    assert!(!serde_json::to_string(&item).unwrap().contains("private"));
    assert!(
        traces::get(&db, common::ORG, "other", ID)
            .await
            .unwrap()
            .issue_ids
            .is_empty()
    );
    assert!(
        traces::recent(&db, common::ORG, "other", true, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        traces::recent(&db, common::ORG, "crew", true, None)
            .await
            .unwrap()
            .len(),
        1
    );
    sqlx::query("update trace_spans set received_at=now()-interval '25 hours'")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(sweep(&db, &Policy::default()).await.unwrap().trace_spans, 1);
    assert_eq!(
        traces::get(&db, common::ORG, "crew", ID)
            .await
            .unwrap()
            .spans
            .len(),
        2
    );
    sqlx::query("update trace_spans set received_at=now()-interval '8 days'")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(sweep(&db, &Policy::default()).await.unwrap().trace_spans, 2);
}

#[sqlx::test(migrations = "../../migrations")]
async fn bad_batches_store_nothing_and_trace_quota_cannot_starve_errors(db: PgPool) {
    let project = create_project(&db, "test", PUBLIC_KEY).await;
    let mut config = common::config();
    config.rate_limit_per_minute = Some(1);
    let state = thermite_core::ThermiteState::new(db.clone(), config);
    let valid = span(ROOT, false);
    assert_eq!(
        send(state.clone(), request(project, "wrong", vec![]))
            .await
            .status(),
        401
    );
    for bad in [
        span("0000000000000000", false),
        span("bad", false),
        span(ROOT, false),
    ] {
        let mut bad = bad;
        if bad["spanId"] == ROOT {
            bad["endTimeUnixNano"] = json!(2);
        }
        assert_eq!(
            send(
                state.clone(),
                request(project, PUBLIC_KEY, vec![valid.clone(), bad])
            )
            .await
            .status(),
            400
        );
    }
    assert_eq!(
        send(
            state.clone(),
            request(
                project,
                PUBLIC_KEY,
                vec![valid.clone(), span("8888888888888888", false)]
            )
        )
        .await
        .status(),
        429
    );
    assert!(
        traces::recent(&db, common::ORG, "test", false, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        send(
            state.clone(),
            request(project, PUBLIC_KEY, vec![valid.clone()])
        )
        .await
        .status(),
        200
    );
    assert_eq!(
        send(state.clone(), request(project, PUBLIC_KEY, vec![valid]))
            .await
            .status(),
        429
    );
    assert!(state.rate_limiter.check(project).is_ok());
}

#[sqlx::test(migrations = "../../migrations")]
async fn project_budget_drops_a_whole_older_trace_even_when_event_cleanup_is_off(db: PgPool) {
    let a = create_project(&db, "busy", PUBLIC_KEY).await;
    let b = create_project(&db, "quiet", &"b".repeat(32)).await;
    // 100,001 spans in the busy project. The oldest trace has two spans.
    sqlx::query("insert into trace_spans(project_id,trace_id,span_id,service,name,start_ns,end_ns,failed,received_at)
    select $1,md5((n/2)::text),lpad(to_hex(n+1),16,'0'),'crew','delegate',1,2,false,now() - case when n<2 then interval '1 hour' else interval '0 hours' end
    from generate_series(0,100000) as n").bind(a).execute(&db).await.unwrap();
    let response = send(
        state(db.clone()),
        request(b, &"b".repeat(32), vec![span(ROOT, false)]),
    )
    .await;
    assert_eq!(response.status(), 200);
    let sweep = sweep(
        &db,
        &Policy {
            max_age_days: None,
            max_events_per_project: None,
            batch: 100,
        },
    )
    .await
    .unwrap();
    assert_eq!(sweep.trace_spans, 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "select count(*) from trace_spans where project_id=$1 and trace_id=md5('0')"
        )
        .bind(a)
        .fetch_one(&db)
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        traces::get(&db, common::ORG, "quiet", ID)
            .await
            .unwrap()
            .summary
            .spans,
        1
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn protobuf_accepts_a_failed_span_with_a_dsn(db: PgPool) {
    // Minimal ExportTraceServiceRequest, including a fixed64 start and end.
    let project = create_project(&db, "proto", PUBLIC_KEY).await;
    let mut span = vec![0x0a, 16];
    span.extend([0xab; 16]);
    span.extend([0x12, 8]);
    span.extend([0xcd; 8]);
    span.extend([0x2a, 1, b'x', 0x39]);
    span.extend(10u64.to_le_bytes());
    span.push(0x41);
    span.extend(20u64.to_le_bytes());
    span.extend([0x7a, 2, 0x18, 2]);
    for tag in [0x12, 0x12, 0x0a] {
        let mut outer = vec![tag, span.len() as u8];
        outer.extend(span);
        span = outer;
    }
    let req = Request::post(format!(
        "/api/{project}/otlp/v1/traces?sentry_key={PUBLIC_KEY}"
    ))
    .header("content-type", "application/x-protobuf")
    .body(Body::from(span))
    .unwrap();
    let response = send(state(db.clone()), req).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "application/x-protobuf");
    let trace = traces::get(&db, common::ORG, "proto", &"ab".repeat(16))
        .await
        .unwrap();
    assert!(trace.summary.failed);
    assert_eq!(trace.summary.end_ns, 20);
}

#[sqlx::test(migrations = "../../migrations")]
async fn empty_json_batches_and_null_parents_match_protobuf_defaults(db: PgPool) {
    let project = create_project(&db, "demo", PUBLIC_KEY).await;
    let state = state(db.clone());
    for (body, status) in [
        (json!({}), 200),
        (json!({"resourceSpans":null}), 200),
        (
            json!({"resourceSpans":[{},{"scopeSpans":[{},{"spans":null}]}]}),
            200,
        ),
        (json!({"resourceSpans":[null]}), 400),
        (json!({"resourceSpans":[{"scopeSpans":false}]}), 400),
        (json!([]), 400),
    ] {
        let mut req = request(project, PUBLIC_KEY, vec![]);
        *req.body_mut() = Body::from(body.to_string());
        assert_eq!(send(state.clone(), req).await.status(), status, "{body}");
    }
    let mut root = span(ROOT, false);
    root["parentSpanId"] = Value::Null;
    assert_eq!(
        send(state, request(project, PUBLIC_KEY, vec![root]))
            .await
            .status(),
        200
    );
    assert!(
        traces::get(&db, common::ORG, "demo", ID)
            .await
            .unwrap()
            .spans[0]
            .parent_id
            .is_none()
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn expired_successes_cannot_evict_recent_failures(db: PgPool) {
    let project = create_project(&db, "demo", PUBLIC_KEY).await;
    sqlx::query("insert into trace_spans(project_id,trace_id,span_id,service,name,start_ns,end_ns,failed,received_at)
    select $1,md5((n/50000)::text),lpad(to_hex(n+1),16,'0'),'crew','delegate',1,2,n=100000,
    now()-case when n<50000 then interval '1 hour' when n<100000 then interval '25 hours' else interval '48 hours' end
    from generate_series(0,100000) as n").bind(project).execute(&db).await.unwrap();
    assert_eq!(
        sweep(&db, &Policy::default()).await.unwrap().trace_spans,
        50_000
    );
    assert_eq!(
        traces::recent(&db, common::ORG, "demo", true, None)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn retention_batches_count_spans_without_splitting_traces(db: PgPool) {
    let project = create_project(&db, "demo", PUBLIC_KEY).await;
    sqlx::raw_sql(
        "create table batches(size bigint);
        create function log_batch() returns trigger language plpgsql as $$
        begin insert into batches select count(*) from removed; return null; end $$;
        create trigger log_batch after delete on trace_spans referencing old table as removed
        for each statement execute function log_batch()",
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::query("insert into trace_spans(project_id,trace_id,span_id,service,name,start_ns,end_ns,failed,received_at)
    select $1,md5((n/2)::text),lpad(to_hex(n+1),16,'0'),'crew','delegate',1,2,false,now()-interval '25 hours'
    from generate_series(0,5) as n").bind(project).execute(&db).await.unwrap();
    let policy = Policy {
        batch: 3,
        ..Policy::default()
    };
    assert_eq!(sweep(&db, &policy).await.unwrap().trace_spans, 6);
    let sizes = sqlx::query_scalar::<_, i64>("select size from batches")
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(sizes, [2, 2, 2]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn analytics_count_runs_once_and_keep_only_recent_project_metadata(db: PgPool) {
    use thermite_core::api::{agents, overview};
    let project = create_project(&db, "crew", PUBLIC_KEY).await;
    let other = create_project(&db, "other", &"b".repeat(32)).await;
    let state = state(db.clone());
    let mut chat = span(ROOT, false);
    chat["attributes"] = json!([
        {"key":"gen_ai.operation.name","value":{"stringValue":"chat"}},
        {"key":"gen_ai.request.model","value":{"stringValue":"alias"}},
        {"key":"gen_ai.response.model","value":{"stringValue":"model-a"}},
        {"key":"gen_ai.provider.name","value":{"stringValue":"provider"}},
        {"key":"gen_ai.usage.input_tokens","value":{"intValue":"40"}},
        {"key":"gen_ai.usage.cache_read.input_tokens","value":{"intValue":"15"}},
        {"key":"gen_ai.prompt","value":{"stringValue":"private"}}
    ]);
    let mut tool = span("1111111111111111", true);
    tool["parentSpanId"] = json!(ROOT);
    tool["endTimeUnixNano"] = json!(9_000_000);
    tool["attributes"] = json!([
        {"key":"gen_ai.tool.name","value":{"stringValue":"search"}},
        {"key":"gen_ai.tool.call.arguments","value":{"stringValue":"private"}},
        {"key":"gen_ai.agent.name","value":{"stringValue":"scout"}},
        {"key":"oxidt.task.repairs_total","value":{"intValue":"2"}},
        {"key":"oxidt.agent.cost_usd","value":{"doubleValue":0.25}}
    ]);
    let mut retry = tool.clone();
    retry["traceId"] = json!("2".repeat(32));
    retry["endTimeUnixNano"] = json!(2_000_000);
    retry["status"] = json!({"code":1});
    retry["attributes"] = json!([{"key":"gen_ai.tool.name","value":{"stringValue":"search"}}]);
    let mut ordinary = span(ROOT, false);
    ordinary["traceId"] = json!("3".repeat(32));
    ordinary["name"] = json!("GET /");
    let batch = vec![chat, tool, retry, ordinary];
    for (p, key) in [
        (project, PUBLIC_KEY),
        (project, PUBLIC_KEY),
        (other, &"b".repeat(32)),
    ] {
        assert_eq!(
            send(state.clone(), request(p, key, batch.clone()))
                .await
                .status(),
            200
        );
    }
    let projects = overview::all(&db, common::ORG).await.unwrap();
    for row in &projects {
        assert_eq!(row.traces_last_24h, 3);
        assert_eq!(row.agent_runs_last_24h, 2);
    }
    let report = agents::report(&db, common::ORG, "crew").await.unwrap();
    assert_eq!(report.stats.runs, 2);
    assert_eq!(report.stats.runs_with_failed_spans, 1);
    assert_eq!(report.stats.p95_ns, Some(8_000_000));
    assert_eq!(report.stats.input_tokens, Some(40));
    assert_eq!(report.stats.cached_input_tokens, Some(15));
    assert_eq!(report.stats.cost_usd, Some(0.25));
    assert_eq!(report.stats.runs_with_cost, 1);
    assert_eq!(report.expensive_runs.len(), 1);
    assert_eq!(report.expensive_runs[0].trace_id, ID);
    assert_eq!(report.models.len(), 1);
    assert_eq!(report.models[0].model, "model-a");
    assert_eq!(report.models[0].provider.as_deref(), Some("provider"));
    assert_eq!(report.models[0].cost_usd, None);
    assert_eq!(report.tools[0].calls, 2);
    assert_eq!(report.tools[0].failed, 1);
    assert_eq!(report.tools[0].slowest_trace_id, ID);
    assert_eq!(report.tools[0].p95_ns, 8_000_000);
    let details = traces::get(&db, common::ORG, "crew", ID).await.unwrap();
    assert!(!serde_json::to_string(&details).unwrap().contains("private"));
    assert!(
        details
            .spans
            .iter()
            .any(|s| s.agent.as_deref() == Some("scout") && s.repairs == Some(2))
    );
    sqlx::query("update trace_spans set received_at=now()-interval '25 hours' where project_id=$1")
        .bind(project)
        .execute(&db)
        .await
        .unwrap();
    let projects = overview::all(&db, common::ORG).await.unwrap();
    assert_eq!(projects[0].traces_last_24h, 0);
    assert_eq!(projects[0].agent_runs_last_24h, 0);
    assert_eq!(projects[1].traces_last_24h, 3);
    assert_eq!(projects[1].agent_runs_last_24h, 2);
    let empty = agents::report(&db, common::ORG, "crew").await.unwrap();
    assert_eq!(empty.stats.runs, 0);
    assert_eq!(empty.stats.cost_usd, None);
    assert!(empty.tools.is_empty() && empty.models.is_empty() && empty.expensive_runs.is_empty());
    assert_eq!(
        agents::report(&db, common::ORG, "other")
            .await
            .unwrap()
            .stats
            .runs,
        2
    );
}
