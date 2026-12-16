//! Alertmanager webhooks, driven through the real router with bodies recorded from Alertmanager
//! 0.35.0 (`group_by: [alertname, namespace]`, two pods of one Deployment).

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

use common::{PUBLIC_KEY, create_project, envelope, envelope_request, error_event, send, state};

const FIRING: &str = include_str!("fixtures/alertmanager/firing.json");
const PARTLY_RESOLVED: &str = include_str!("fixtures/alertmanager/partly_resolved.json");
const RESOLVED: &str = include_str!("fixtures/alertmanager/resolved.json");

fn parse(fixture: &str) -> Value {
    serde_json::from_str(fixture).expect("fixture is JSON")
}

fn request(project_id: i64, key: &str, body: impl Into<Body>) -> Request<Body> {
    Request::post(format!("/api/{project_id}/alertmanager?sentry_key={key}"))
        .header("content-type", "application/json")
        .body(body.into())
        .expect("failed to build request")
}

async fn deliver(db: &PgPool, project_id: i64, body: impl Into<Body>) -> StatusCode {
    send(state(db.clone()), request(project_id, PUBLIC_KEY, body))
        .await
        .status()
}

/// `(title, level, status, times_seen)` of every issue.
async fn issues(db: &PgPool) -> Vec<(String, String, String, i64)> {
    sqlx::query_as("select title, level, status, times_seen from issues order by id")
        .fetch_all(db)
        .await
        .expect("failed to read issues")
}

async fn statuses(db: &PgPool) -> Vec<String> {
    issues(db).await.into_iter().map(|issue| issue.2).collect()
}

async fn queued(db: &PgPool) -> Vec<String> {
    sqlx::query_scalar("select kind from notifications order by id")
        .fetch_all(db)
        .await
        .expect("failed to read notifications")
}

async fn outcome_count(db: &PgPool, outcome: &str) -> i64 {
    sqlx::query_scalar(
        "select coalesce(sum(count), 0)::bigint from ingest_outcomes where outcome = $1",
    )
    .bind(outcome)
    .fetch_one(db)
    .await
    .expect("failed to read outcomes")
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_firing_group_is_one_issue_queued_once(db: PgPool) {
    let project_id = create_project(&db, "infra", PUBLIC_KEY).await;

    assert_eq!(deliver(&db, project_id, FIRING).await, StatusCode::OK);

    assert_eq!(
        issues(&db).await,
        vec![(
            "ContainerRestarting: shop/checkout-x2k4 restarted 4 times in 6 hours".into(),
            "warning".into(),
            "unresolved".into(),
            2,
        )]
    );
    assert_eq!(queued(&db).await, vec!["new_issue"]);
    assert_eq!(outcome_count(&db, "accepted").await, 2);

    let data: Value = sqlx::query_scalar("select data from events order by id limit 1")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(data["extra"]["labels"]["pod"], "checkout-7d9f");
    assert_eq!(
        data["extra"]["annotations"]["description"],
        "Check the previous container log."
    );

    // Pod names change forever and the tag rollup outlives the events.
    let tags: Vec<String> = sqlx::query_scalar("select distinct key from issue_tags order by key")
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(tags, vec!["alertname", "namespace", "severity"]);
}

/// `repeat_interval` sends the same body again for as long as the alert fires.
#[sqlx::test(migrations = "../../migrations")]
async fn a_repeated_notification_counts_nothing_twice(db: PgPool) {
    let project_id = create_project(&db, "infra", PUBLIC_KEY).await;

    deliver(&db, project_id, FIRING).await;
    deliver(&db, project_id, FIRING).await;

    assert_eq!(issues(&db).await[0].3, 2);
    assert_eq!(queued(&db).await, vec!["new_issue"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_issue_resolves_once_nothing_in_the_group_fires(db: PgPool) {
    let project_id = create_project(&db, "infra", PUBLIC_KEY).await;
    deliver(&db, project_id, FIRING).await;

    deliver(&db, project_id, PARTLY_RESOLVED).await;
    assert_eq!(statuses(&db).await, vec!["unresolved"]);

    assert_eq!(deliver(&db, project_id, RESOLVED).await, StatusCode::OK);
    assert_eq!(statuses(&db).await, vec!["resolved"]);

    let history: Vec<(Option<String>, Value)> =
        sqlx::query_as("select actor, detail from issue_activity")
            .fetch_all(&db)
            .await
            .unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].0.as_deref(), Some("Alertmanager"));
    assert_eq!(history[0].1["to"], "resolved");

    // The next episode starts at another time, and is news again.
    let mut again = parse(FIRING);
    for alert in again["alerts"].as_array_mut().unwrap() {
        alert["startsAt"] = json!(chrono::Utc::now().to_rfc3339());
    }
    deliver(&db, project_id, again.to_string()).await;
    assert_eq!(statuses(&db).await, vec!["unresolved"]);
    assert_eq!(queued(&db).await, vec!["new_issue", "regression"]);
}

/// With `max_alerts` set, the alerts left out may still be firing.
#[sqlx::test(migrations = "../../migrations")]
async fn a_truncated_notification_resolves_nothing(db: PgPool) {
    let project_id = create_project(&db, "infra", PUBLIC_KEY).await;
    deliver(&db, project_id, FIRING).await;

    let mut truncated = parse(RESOLVED);
    truncated["truncatedAlerts"] = json!(3);
    deliver(&db, project_id, truncated.to_string()).await;

    assert_eq!(statuses(&db).await, vec!["unresolved"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_ignored_issue_stays_ignored(db: PgPool) {
    let project_id = create_project(&db, "infra", PUBLIC_KEY).await;
    deliver(&db, project_id, FIRING).await;
    sqlx::query("update issues set status = 'ignored'")
        .execute(&db)
        .await
        .unwrap();

    deliver(&db, project_id, RESOLVED).await;

    assert_eq!(statuses(&db).await, vec!["ignored"]);
}

/// The DSN key is public, so it must not be a way to close an application's issues.
#[sqlx::test(migrations = "../../migrations")]
async fn a_resolved_alert_cannot_touch_another_issue(db: PgPool) {
    let project_id = create_project(&db, "app", PUBLIC_KEY).await;
    let mut event = error_event(
        "11111111111111111111111111111111",
        "ContainerRestarting",
        "",
    );
    event["fingerprint"] = json!(["alertname=ContainerRestarting", "namespace=shop"]);
    let body = envelope(json!({}), &[(json!({ "type": "event" }), event)]);
    send(
        state(db.clone()),
        envelope_request(project_id, PUBLIC_KEY, body),
    )
    .await;

    assert_eq!(deliver(&db, project_id, RESOLVED).await, StatusCode::OK);

    assert_eq!(statuses(&db).await, vec!["unresolved"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_oversized_group_is_capped_and_says_so(db: PgPool) {
    let project_id = create_project(&db, "infra", PUBLIC_KEY).await;
    let mut body = parse(FIRING);
    let alert = body["alerts"][0].clone();
    body["alerts"] = (0..1001)
        .map(|n| {
            let mut alert = alert.clone();
            // All but the last are over, so only the cap keeps the issue's fate open.
            alert["status"] = json!(if n < 1000 { "resolved" } else { "firing" });
            alert["labels"]["pod"] = json!(format!("pod-{n}"));
            alert
        })
        .collect();

    deliver(&db, project_id, FIRING).await;
    assert_eq!(
        deliver(&db, project_id, body.to_string()).await,
        StatusCode::OK
    );

    assert_eq!(statuses(&db).await, vec!["unresolved"]);
    assert_eq!(outcome_count(&db, "over_quota").await, 1);
}

#[sqlx::test(migrations = "../../migrations")]
async fn bad_requests_are_refused(db: PgPool) {
    let project_id = create_project(&db, "infra", PUBLIC_KEY).await;

    let wrong_key = send(
        state(db.clone()),
        request(project_id, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", FIRING),
    )
    .await;
    assert_eq!(wrong_key.status(), StatusCode::UNAUTHORIZED);

    assert_eq!(
        deliver(&db, project_id, r#"{"status":"firing"}"#).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(outcome_count(&db, "invalid").await, 1);
    assert!(issues(&db).await.is_empty());
}
