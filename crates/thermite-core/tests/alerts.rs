//! The alert queue: which outbox rows are offered for delivery, and how the lease, backoff,
//! dead-letter and backlog floor behave.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use serde_json::{Value, json};
use sqlx::PgPool;
use thermite_core::alerts::{self, Channel};

async fn alert_project(db: &PgPool) -> i64 {
    sqlx::query(
        "WITH account AS (INSERT INTO users(sub,email) VALUES ('operator','owner@example.test') RETURNING id)
         INSERT INTO organization_members SELECT 1,id,'owner' FROM account",
    ).execute(db).await.unwrap();
    create_project(db, "demo", PUBLIC_KEY).await
}

async fn ingest(db: &PgPool, project_id: i64, mut event: Value) {
    event["environment"] = json!("production");
    event["release"] = json!("abc123");
    let body = envelope(json!({}), &[(json!({ "type": "event" }), event)]);
    let response = send(
        state(db.clone()),
        envelope_request(project_id, PUBLIC_KEY, body),
    )
    .await;
    assert_status(&response, StatusCode::OK);
}

fn post(uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header("Content-Type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// Lets a leased or backed-off row become claimable again, as the passage of time would.
async fn expire_holds(db: &PgPool) {
    sqlx::query(
        "update notifications
            set alert_lease_until = null, alert_next_attempt_at = null",
    )
    .execute(db)
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_new_issue_is_claimed_exactly_once(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    ingest(
        &db,
        project_id,
        error_event(&"1".repeat(32), "ValueError", "boom"),
    )
    .await;

    let claimed = alerts::claim(&db, 50, true).await.unwrap();
    assert_eq!(claimed.len(), 1);

    let alert = &claimed[0];
    assert_eq!(alert.kind, "new_issue");
    assert_eq!(alert.project_slug, "demo");
    assert_eq!(alert.title, "ValueError: boom");
    assert_eq!(alert.environment.as_deref(), Some("production"));
    assert_eq!(alert.release.as_deref(), Some("abc123"));
    assert!(!alert.email_done);
    assert!(!alert.webhook_done);

    // The claim leases the row, so a rival replica polling now gets nothing.
    assert!(alerts::claim(&db, 50, true).await.unwrap().is_empty());

    // A second event on a known issue queues nothing new.
    ingest(
        &db,
        project_id,
        error_event(&"2".repeat(32), "ValueError", "boom"),
    )
    .await;
    assert!(alerts::claim(&db, 50, true).await.unwrap().is_empty());

    // Marking is what settles the row; doing it twice is harmless, and an expired lease then
    // re-offers nothing.
    alerts::mark_alerted(&db, alert.id).await.unwrap();
    alerts::mark_alerted(&db, alert.id).await.unwrap();
    expire_holds(&db).await;
    assert!(alerts::claim(&db, 50, true).await.unwrap().is_empty());
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_expired_lease_re_offers_the_row(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    ingest(
        &db,
        project_id,
        error_event(&"1".repeat(32), "ValueError", "boom"),
    )
    .await;

    assert_eq!(alerts::claim(&db, 50, true).await.unwrap().len(), 1);
    assert!(alerts::claim(&db, 50, true).await.unwrap().is_empty());

    // The claimer crashed; its lease runs out; the work is retaken.
    sqlx::query("update notifications set alert_lease_until = now() - interval '1 second'")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(alerts::claim(&db, 50, true).await.unwrap().len(), 1);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_regression_is_offered_again(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    ingest(
        &db,
        project_id,
        error_event(&"1".repeat(32), "ValueError", "boom"),
    )
    .await;

    let first = &alerts::claim(&db, 50, true).await.unwrap()[0];
    let issue_id = first.issue_id;
    alerts::mark_alerted(&db, first.id).await.unwrap();

    let response = send(
        state(db.clone()),
        post(
            &format!("/api/v1/issues/{issue_id}/status"),
            json!({ "status": "resolved" }),
        ),
    )
    .await;
    assert_status(&response, StatusCode::OK);

    ingest(
        &db,
        project_id,
        error_event(&"2".repeat(32), "ValueError", "boom"),
    )
    .await;

    let claimed = alerts::claim(&db, 50, true).await.unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].kind, "regression");
    assert_eq!(claimed[0].issue_id, issue_id);
}

/// Resolves the issue and lets it happen again.
async fn reopen(db: &PgPool, project_id: i64, n: u32) {
    sqlx::query("update issues set status = 'resolved'")
        .execute(db)
        .await
        .unwrap();
    ingest(
        db,
        project_id,
        error_event(&format!("{n:032x}"), "ValueError", "boom"),
    )
    .await;
}

/// Claims the one alert on offer and delivers it.
async fn deliver(db: &PgPool) -> alerts::Alert {
    let mut claimed = alerts::claim(db, 50, true).await.unwrap();
    assert_eq!(claimed.len(), 1);
    let alert = claimed.remove(0);
    alerts::mark_channel(db, alert.id, Channel::Email)
        .await
        .unwrap();
    alerts::mark_alerted(db, alert.id).await.unwrap();
    alert
}

async fn pass_an_hour(db: &PgPool) {
    sqlx::query(
        "update notifications
            set alerted_at = alerted_at - interval '61 minutes',
                alert_email_at = alert_email_at - interval '61 minutes'",
    )
    .execute(db)
    .await
    .unwrap();
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_flapping_issue_alerts_once_an_hour_and_is_never_dropped(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    reopen(&db, project_id, 1).await;
    assert_eq!(deliver(&db).await.kind, "new_issue");

    // The first return is news and goes out at once. The next ones wait.
    reopen(&db, project_id, 2).await;
    assert_eq!(deliver(&db).await.kind, "regression");
    for n in 3..6 {
        reopen(&db, project_id, n).await;
    }
    assert!(alerts::claim(&db, 50, true).await.unwrap().is_empty());

    // Then one alert speaks for all three.
    pass_an_hour(&db).await;
    assert_eq!(deliver(&db).await.kind, "regression");
    pass_an_hour(&db).await;
    assert!(alerts::claim(&db, 50, true).await.unwrap().is_empty());
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_reopen_after_the_claim_still_alerts(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    reopen(&db, project_id, 1).await;

    let first = alerts::claim(&db, 50, true).await.unwrap().remove(0);
    reopen(&db, project_id, 2).await;
    assert!(alerts::claim(&db, 50, true).await.unwrap().is_empty());
    alerts::mark_alerted(&db, first.id).await.unwrap();

    assert_eq!(deliver(&db).await.kind, "regression");
}

/// A webhook that is down retries on its own schedule. It must not hold back the email about
/// the next reopen, and that email must not hold back the webhook's retry.
#[sqlx::test(migrations = "../../migrations")]
async fn a_broken_channel_does_not_hold_back_the_next_alert(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    reopen(&db, project_id, 1).await;

    let first = alerts::claim(&db, 50, true).await.unwrap().remove(0);
    alerts::mark_channel(&db, first.id, Channel::Email)
        .await
        .unwrap();
    alerts::record_failure(&db, first.id, 10).await.unwrap();

    reopen(&db, project_id, 2).await;
    assert_eq!(deliver(&db).await.kind, "regression");

    expire_holds(&db).await;
    let retry = alerts::claim(&db, 50, true).await.unwrap();
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].id, first.id);
}

/// New and already back before the first poll: the new-issue alert does not say the fix failed.
#[sqlx::test(migrations = "../../migrations")]
async fn a_new_issue_alert_does_not_speak_for_its_regression(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    reopen(&db, project_id, 1).await;
    reopen(&db, project_id, 2).await;

    assert_eq!(deliver(&db).await.kind, "new_issue");
    assert_eq!(deliver(&db).await.kind, "regression");
}

/// `created_at` is when the ingest transaction began, so a slow one can commit during delivery
/// carrying a time from before the claim. The message did not include it.
#[sqlx::test(migrations = "../../migrations")]
async fn a_reopen_that_committed_during_delivery_still_alerts(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    reopen(&db, project_id, 1).await;
    deliver(&db).await;
    reopen(&db, project_id, 2).await;

    let sent = alerts::claim(&db, 50, true).await.unwrap().remove(0);
    reopen(&db, project_id, 3).await;
    sqlx::query("update notifications set created_at = (select backlog_floor from alert_state)")
        .execute(&db)
        .await
        .unwrap();
    alerts::mark_alerted(&db, sent.id).await.unwrap();

    pass_an_hour(&db).await;
    assert_eq!(deliver(&db).await.kind, "regression");
}

/// The retry sends only the webhook, so the email still owes the reader the later reopen.
#[sqlx::test(migrations = "../../migrations")]
async fn a_retried_channel_does_not_settle_a_later_reopen(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    reopen(&db, project_id, 1).await;
    deliver(&db).await;

    reopen(&db, project_id, 2).await;
    let partial = alerts::claim(&db, 50, true).await.unwrap().remove(0);
    alerts::mark_channel(&db, partial.id, Channel::Email)
        .await
        .unwrap();
    alerts::record_failure(&db, partial.id, 1).await.unwrap();
    reopen(&db, project_id, 3).await;

    // Requeued by a person, which also clears the attempt count.
    assert!(alerts::retry(&db, ORG, partial.id).await.unwrap());
    let retried = alerts::claim(&db, 50, true).await.unwrap();
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].id, partial.id);
    alerts::mark_alerted(&db, retried[0].id).await.unwrap();

    pass_an_hour(&db).await;
    assert!(deliver(&db).await.id > partial.id);
}

/// One message spoke for three reopens. Its webhook failing must not split them up again and
/// repeat the email.
#[sqlx::test(migrations = "../../migrations")]
async fn a_retry_still_speaks_for_the_reopens_it_covered(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    for n in 1..3 {
        reopen(&db, project_id, n).await;
        deliver(&db).await;
    }
    for n in 3..6 {
        reopen(&db, project_id, n).await;
    }
    pass_an_hour(&db).await;

    let sent = alerts::claim(&db, 50, true).await.unwrap().remove(0);
    alerts::mark_channel(&db, sent.id, Channel::Email)
        .await
        .unwrap();
    alerts::record_failure(&db, sent.id, 10).await.unwrap();
    expire_holds(&db).await;
    assert_eq!(deliver(&db).await.id, sent.id);

    pass_an_hour(&db).await;
    assert!(alerts::claim(&db, 50, true).await.unwrap().is_empty());
}

/// A worker overruns its lease and a replacement takes the row over. The first one can still
/// settle it with a message that predates the latest reopen, so the takeover must not fold that in.
#[sqlx::test(migrations = "../../migrations")]
async fn a_taken_over_alert_folds_in_nothing_new(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    reopen(&db, project_id, 1).await;
    deliver(&db).await;
    reopen(&db, project_id, 2).await;

    let first = alerts::claim(&db, 50, true).await.unwrap().remove(0);
    reopen(&db, project_id, 3).await;
    sqlx::query(
        "update notifications set alert_lease_until = now() - interval '1 second' where id = $1",
    )
    .bind(first.id)
    .execute(&db)
    .await
    .unwrap();
    assert_eq!(alerts::claim(&db, 50, true).await.unwrap()[0].id, first.id);
    alerts::mark_alerted(&db, first.id).await.unwrap();

    assert!(deliver(&db).await.id > first.id);
}

/// A retry and a newer reopen can be in one batch. Settling one must leave the other alone.
#[sqlx::test(migrations = "../../migrations")]
async fn a_retry_does_not_settle_an_alert_claimed_beside_it(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    reopen(&db, project_id, 1).await;
    deliver(&db).await;
    reopen(&db, project_id, 2).await;
    let failed = alerts::claim(&db, 50, true).await.unwrap().remove(0);
    alerts::record_failure(&db, failed.id, 10).await.unwrap();
    reopen(&db, project_id, 3).await;
    expire_holds(&db).await;

    let batch = alerts::claim(&db, 50, true).await.unwrap();
    assert_eq!(batch.len(), 2);
    assert_eq!(batch[0].id, failed.id);
    alerts::mark_alerted(&db, batch[0].id).await.unwrap();
    let settled: bool =
        sqlx::query_scalar("select alerted_at is not null from notifications where id = $1")
            .bind(batch[1].id)
            .fetch_one(&db)
            .await
            .unwrap();
    assert!(!settled);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_requested_retry_does_not_wait_for_the_flap_window(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    reopen(&db, project_id, 1).await;
    deliver(&db).await;
    reopen(&db, project_id, 2).await;
    let failed = alerts::claim(&db, 50, true).await.unwrap().remove(0);
    alerts::record_failure(&db, failed.id, 1).await.unwrap();
    reopen(&db, project_id, 3).await;
    deliver(&db).await;

    assert!(alerts::retry(&db, ORG, failed.id).await.unwrap());
    assert_eq!(deliver(&db).await.id, failed.id);
}

/// A row from before alerting was enabled is never sent, so nothing may wait for it.
#[sqlx::test(migrations = "../../migrations")]
async fn an_alert_does_not_wait_for_one_from_before_the_floor(db: PgPool) {
    let project_id = alert_project(&db).await;
    reopen(&db, project_id, 1).await;
    sqlx::query("update notifications set created_at = now() - interval '2 days'")
        .execute(&db)
        .await
        .unwrap();
    alerts::ensure_backlog_floor(&db).await.unwrap();

    reopen(&db, project_id, 2).await;
    assert_eq!(deliver(&db).await.kind, "regression");
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_agent_acking_its_triage_work_does_not_silence_the_alert(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    ingest(
        &db,
        project_id,
        error_event(&"1".repeat(32), "ValueError", "boom"),
    )
    .await;

    let notification_id: i64 = sqlx::query_scalar("select id from notifications")
        .fetch_one(&db)
        .await
        .unwrap();

    // The agent does its triage loop to completion...
    let response = send(
        state(db.clone()),
        post(&format!("/api/v1/triage/{notification_id}/ack"), json!({})),
    )
    .await;
    assert_status(&response, StatusCode::OK);

    // ...and the human still gets told: the two consumers of the outbox are independent.
    assert_eq!(alerts::claim(&db, 50, true).await.unwrap().len(), 1);
}

#[sqlx::test(migrations = "../../migrations")]
async fn enabling_alerting_late_does_not_flood_with_old_news(db: PgPool) {
    let project_id = alert_project(&db).await;
    ingest(
        &db,
        project_id,
        error_event(&"1".repeat(32), "ValueError", "boom"),
    )
    .await;

    // An instance that ran for months without alerting has a backlog like this; only then is
    // alerting switched on, recording the floor.
    sqlx::query("update notifications set created_at = now() - interval '2 days'")
        .execute(&db)
        .await
        .unwrap();
    alerts::ensure_backlog_floor(&db).await.unwrap();

    assert!(alerts::claim(&db, 50, true).await.unwrap().is_empty());

    // And with no floor recorded at all, nothing is eligible — failing closed.
    sqlx::query("delete from alert_state")
        .execute(&db)
        .await
        .unwrap();
    assert!(alerts::claim(&db, 50, true).await.unwrap().is_empty());
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_outage_longer_than_a_day_loses_nothing(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    ingest(
        &db,
        project_id,
        error_event(&"1".repeat(32), "ValueError", "boom"),
    )
    .await;

    // The receiver was down for two days after the alert was queued. The old rolling 24h window
    // silently discarded exactly this row.
    sqlx::query("update alert_state set backlog_floor = now() - interval '10 days'")
        .execute(&db)
        .await
        .unwrap();
    sqlx::query("update notifications set created_at = now() - interval '2 days'")
        .execute(&db)
        .await
        .unwrap();

    assert_eq!(alerts::claim(&db, 50, true).await.unwrap().len(), 1);
}

#[sqlx::test(migrations = "../../migrations")]
async fn failures_back_off_and_eventually_dead_letter(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    ingest(
        &db,
        project_id,
        error_event(&"1".repeat(32), "ValueError", "boom"),
    )
    .await;

    let alert_id = alerts::claim(&db, 50, true).await.unwrap()[0].id;

    // First failure: backed off, not dead yet, and not claimable right now.
    assert!(!alerts::record_failure(&db, alert_id, 3).await.unwrap());
    assert!(alerts::claim(&db, 50, true).await.unwrap().is_empty());

    // Time passes; it is offered again.
    expire_holds(&db).await;
    assert_eq!(alerts::claim(&db, 50, true).await.unwrap().len(), 1);

    // The remaining attempts burn out; the third is the dead-lettering one.
    assert!(!alerts::record_failure(&db, alert_id, 3).await.unwrap());
    assert!(alerts::record_failure(&db, alert_id, 3).await.unwrap());

    // A dead row stays dead, however much time passes.
    expire_holds(&db).await;
    assert!(alerts::claim(&db, 50, true).await.unwrap().is_empty());
}

/// A dead-lettered alert is listed for a person, and a retry puts it back in the queue with
/// what already got through still marked.
#[sqlx::test(migrations = "../../migrations")]
async fn a_dead_letter_is_listed_and_a_retry_requeues_it(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    ingest(
        &db,
        project_id,
        error_event(&"1".repeat(32), "ValueError", "boom"),
    )
    .await;
    let alert_id = alerts::claim(&db, 50, true).await.unwrap()[0].id;
    alerts::mark_channel(&db, alert_id, alerts::Channel::Email)
        .await
        .unwrap();
    assert!(alerts::record_failure(&db, alert_id, 1).await.unwrap());

    let dead = alerts::dead_lettered(&db, common::ORG).await.unwrap();
    assert_eq!(dead.len(), 1);
    assert_eq!(dead[0].id, alert_id);
    assert_eq!(dead[0].project_slug, "demo");
    assert_eq!(dead[0].title, "ValueError: boom");
    assert_eq!(dead[0].attempts, 1);
    assert!(dead[0].email_done && !dead[0].webhook_done);

    assert!(alerts::retry(&db, common::ORG, alert_id).await.unwrap());
    assert!(
        alerts::dead_lettered(&db, common::ORG)
            .await
            .unwrap()
            .is_empty()
    );
    let again = alerts::claim(&db, 50, true).await.unwrap();
    assert_eq!(
        again.len(),
        1,
        "the retry must be offered to the loop again"
    );
    assert!(
        again[0].email_done,
        "the channel that got through stays done"
    );

    // Nothing dead-lettered under that id any more: a second retry is a no-op, and says so.
    assert!(!alerts::retry(&db, common::ORG, alert_id).await.unwrap());
}

#[sqlx::test(migrations = "../../migrations")]
async fn channel_success_survives_into_the_retry(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    ingest(
        &db,
        project_id,
        error_event(&"1".repeat(32), "ValueError", "boom"),
    )
    .await;

    let alert_id = alerts::claim(&db, 50, true).await.unwrap()[0].id;

    // The webhook took it, the email did not: partial success, then a failed attempt.
    alerts::mark_channel(&db, alert_id, Channel::Webhook)
        .await
        .unwrap();
    alerts::record_failure(&db, alert_id, 10).await.unwrap();

    expire_holds(&db).await;
    let retry = &alerts::claim(&db, 50, true).await.unwrap()[0];
    assert!(retry.webhook_done, "the retry must know not to re-send it");
    assert!(!retry.email_done);
}

#[sqlx::test(migrations = "../../migrations")]
async fn without_a_global_channel_only_projects_with_routing_are_claimed(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    ingest(
        &db,
        project_id,
        error_event(&"1".repeat(32), "ValueError", "boom"),
    )
    .await;

    // No global channel and no override: the row is not claimable — burning its attempt
    // counter on undeliverable work would dead-letter it before anyone could be told.
    assert!(alerts::claim(&db, 50, false).await.unwrap().is_empty());

    // A project-level override makes it deliverable, and the claim carries the routing.
    sqlx::query("update projects set alert_webhook = 'https://hooks.example.test/demo'")
        .execute(&db)
        .await
        .unwrap();
    let claimed = alerts::claim(&db, 50, false).await.unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(
        claimed[0].project_alert_webhook.as_deref(),
        Some("https://hooks.example.test/demo")
    );
    assert_eq!(claimed[0].project_alert_email, None);
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_floor_rides_along_until_any_channel_is_configured(db: PgPool) {
    let project_id = alert_project(&db).await;
    alerts::ensure_backlog_floor(&db).await.unwrap();
    ingest(
        &db,
        project_id,
        error_event(&"1".repeat(32), "ValueError", "boom"),
    )
    .await;

    // Nothing configured anywhere: the floor advances past the queued row, so configuring
    // alerting later starts clean instead of replaying a backlog.
    alerts::advance_floor_while_unconfigured(&db, false)
        .await
        .unwrap();
    assert!(alerts::claim(&db, 50, true).await.unwrap().is_empty());

    // With a project override present the floor holds still — from here on, an undelivered
    // row is an outage to recover from, not backlog to discard.
    ingest(
        &db,
        project_id,
        error_event(&"2".repeat(32), "OtherError", "boom"),
    )
    .await;
    sqlx::query("update projects set alert_webhook = 'https://hooks.example.test/demo'")
        .execute(&db)
        .await
        .unwrap();
    alerts::advance_floor_while_unconfigured(&db, false)
        .await
        .unwrap();
    assert_eq!(alerts::claim(&db, 50, false).await.unwrap().len(), 1);
}
