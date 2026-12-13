use axum::Json;
use axum::routing::post;
use chrono::Utc;
use serde_json::Value;
use sqlx::PgPool;

use super::*;

fn alert() -> Alert {
    Alert {
        org_id: 1,
        id: 1,
        kind: "new_issue".into(),
        created_at: Utc::now(),
        issue_id: 42,
        project_slug: "api".into(),
        title: "ValueError: bad <input>".into(),
        culprit: Some("handler.rs in handle".into()),
        level: "error".into(),
        times_seen: 3,
        release: Some("abc123".into()),
        environment: Some("production".into()),
        email_done: false,
        webhook_done: false,
        project_alert_email: None,
        project_alert_webhook: None,
    }
}

#[test]
fn messages_carry_what_a_reader_needs_and_escape_markup() {
    let alert = alert();

    assert_eq!(subject(&alert), "[api] New issue: ValueError: bad <input>");

    let body = email_body(&alert, "http://localhost:8099");
    assert!(body.contains("ValueError: bad &lt;input&gt;"), "{body}");
    assert!(!body.contains("bad <input>"), "unescaped payload text");
    assert!(body.contains("http://localhost:8099/issues/42"));
    assert!(body.contains("production"));
    assert!(body.contains("Thermite</strong>"));
    assert!(body.contains("handler.rs in handle"));

    let payload = payload(&alert, "http://localhost:8099");
    assert_eq!(payload["url"], "http://localhost:8099/issues/42");
    assert_eq!(payload["title"], "ValueError: bad <input>");

    let regression = Alert {
        kind: "regression".into(),
        ..self::alert()
    };
    assert!(subject(&regression).contains("Regression"));
}

/// Seeds one issue with one event and its outbox notification, the way digest writes them.
/// Records the backlog floor first, as `spawn` does — without it nothing is eligible.
async fn seed_alert(pool: &PgPool) -> i64 {
    seed_alert_for(pool, "api").await
}

async fn seed_alert_for(pool: &PgPool, slug: &str) -> i64 {
    thermite_core::alerts::ensure_backlog_floor(pool)
        .await
        .unwrap();

    sqlx::query(
        "WITH account AS (INSERT INTO users(sub,email) VALUES ('operator','owner@example.test')
         ON CONFLICT DO NOTHING RETURNING id)
         INSERT INTO organization_members SELECT 1,id,'owner' FROM account",
    )
    .execute(pool)
    .await
    .unwrap();
    let project_id: i64 = sqlx::query_scalar(
        "insert into projects (org_id, slug, name, public_key) values (1, $1, $1, $1) returning id",
    )
    .bind(slug)
    .fetch_one(pool)
    .await
    .unwrap();

    let issue_id: i64 = sqlx::query_scalar(
        "insert into issues (project_id, fingerprint_hash, title, level, first_seen, last_seen, times_seen)
         values ($1, '\\x00', 'ValueError: bad input', 'error', now(), now(), 1) returning id",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .unwrap();

    sqlx::query(
        "insert into events (event_id, project_id, issue_id, timestamp, level, environment, data)
         values (gen_random_uuid(), $1, $2, now(), 'error', 'production', '{}'::jsonb)",
    )
    .bind(project_id)
    .bind(issue_id)
    .execute(pool)
    .await
    .unwrap();

    sqlx::query(
        "insert into notifications (project_id, issue_id, kind) values ($1, $2, 'new_issue')",
    )
    .bind(project_id)
    .bind(issue_id)
    .execute(pool)
    .await
    .unwrap();

    issue_id
}

fn webhook_sink(url: String) -> Sink {
    Sink {
        global_emails: Vec::new(),
        smtp: None,
        global_webhook: Some(url),
        http: reqwest::Client::new(),
        base_url: "http://localhost:8099".into(),
    }
}

/// A webhook receiver that records every delivery it gets.
async fn webhook_receiver() -> (String, tokio::sync::mpsc::UnboundedReceiver<Value>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let receiver = axum::Router::new().route(
        "/hook",
        post(move |Json(body): Json<Value>| {
            let tx = tx.clone();
            async move {
                tx.send(body).unwrap();
                "ok"
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, receiver).await.unwrap() });
    (format!("http://{addr}/hook"), rx)
}

#[sqlx::test]
async fn blocked_instance_project_webhook_never_falls_back_to_the_global_webhook(pool: PgPool) {
    let (global_url, mut global_rx) = webhook_receiver().await;
    let (project_url, mut project_rx) = webhook_receiver().await;

    // Two projects: "routed" carries its own webhook, "plain" falls back to the global one.
    seed_alert_for(&pool, "routed").await;
    seed_alert_for(&pool, "plain").await;
    sqlx::query("update projects set alert_webhook = $1 where slug = 'routed'")
        .bind(&project_url)
        .execute(&pool)
        .await
        .unwrap();

    let sink = webhook_sink(global_url);
    assert_eq!(tick(&pool, &sink).await.unwrap(), 1);

    let to_global = global_rx.recv().await.unwrap();
    assert_eq!(to_global["project"], "plain");

    // Only the operator's environment webhook may reach loopback.
    assert!(project_rx.try_recv().is_err());
    assert!(global_rx.try_recv().is_err());
}

#[sqlx::test]
async fn a_blocked_project_override_stays_pending_without_a_global_channel(pool: PgPool) {
    let (project_url, mut project_rx) = webhook_receiver().await;

    seed_alert_for(&pool, "routed").await;
    sqlx::query("update projects set alert_webhook = $1 where slug = 'routed'")
        .bind(&project_url)
        .execute(&pool)
        .await
        .unwrap();

    // No global email, no global webhook — before per-project routing this loop would not
    // even have been spawned.
    let sink = Sink {
        global_emails: Vec::new(),
        smtp: None,
        global_webhook: None,
        http: reqwest::Client::new(),
        base_url: "http://localhost:8099".into(),
    };
    assert!(!sink.globally_configured());

    assert_eq!(tick(&pool, &sink).await.unwrap(), 0);
    assert!(project_rx.try_recv().is_err());
    let attempts: i32 = sqlx::query_scalar("SELECT alert_attempts FROM notifications")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(attempts, 1);
}

#[sqlx::test]
async fn a_pending_alert_reaches_the_webhook_exactly_once(pool: PgPool) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let receiver = axum::Router::new().route(
        "/hook",
        post(move |Json(body): Json<Value>| {
            let tx = tx.clone();
            async move {
                tx.send(body).unwrap();
                "ok"
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, receiver).await.unwrap() });

    let issue_id = seed_alert(&pool).await;
    let sink = webhook_sink(format!("http://{addr}/hook"));

    assert_eq!(tick(&pool, &sink).await.unwrap(), 1);

    let body = rx.recv().await.unwrap();
    assert_eq!(body["kind"], "new_issue");
    assert_eq!(body["title"], "ValueError: bad input");
    assert_eq!(body["environment"], "production");
    assert_eq!(
        body["url"],
        format!("http://localhost:8099/issues/{issue_id}")
    );

    // Delivered means delivered: the next tick must find nothing.
    assert_eq!(tick(&pool, &sink).await.unwrap(), 0);
    assert!(rx.try_recv().is_err());
}

#[sqlx::test]
async fn a_failed_delivery_is_retried_rather_than_marked(pool: PgPool) {
    // Bind-then-drop guarantees a port nothing answers on.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);

    seed_alert(&pool).await;
    let sink = webhook_sink(format!("http://{addr}/hook"));

    assert_eq!(tick(&pool, &sink).await.unwrap(), 0);

    let (unalerted, attempts): (i64, i32) = sqlx::query_as(
        "select count(*) filter (where alerted_at is null), max(alert_attempts)
           from notifications",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(unalerted, 1, "the row must stay pending for a later tick");
    assert_eq!(
        attempts, 1,
        "the failure must be counted toward the dead-letter"
    );
}

#[sqlx::test]
async fn a_healthy_channel_is_not_re_sent_while_its_sibling_fails(pool: PgPool) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let receiver = axum::Router::new().route(
        "/hook",
        post(move |Json(body): Json<Value>| {
            let tx = tx.clone();
            async move {
                tx.send(body).unwrap();
                "ok"
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, receiver).await.unwrap() });

    seed_alert(&pool).await;

    // Email pointed at a port nothing answers on; the webhook is healthy.
    let smtp = smtp::AsyncSmtpClientImpl::new(smtp::SmtpConfig {
        from: "thermite@example.test".into(),
        host: "127.0.0.1".into(),
        port: 1,
        user: secrecy::SecretString::from(String::new()),
        password: secrecy::SecretString::from(String::new()),
        security: smtp::SmtpSecurity::None,
    })
    .unwrap();
    let sink = Sink {
        global_emails: vec!["oncall@example.test".parse().unwrap()],
        smtp: Some(smtp),
        global_webhook: Some(format!("http://{addr}/hook")),
        http: reqwest::Client::new(),
        base_url: "http://localhost:8099".into(),
    };

    // The webhook is delivered, the email fails, the row stays open.
    assert_eq!(tick(&pool, &sink).await.unwrap(), 0);
    assert!(rx.recv().await.is_some());

    let (webhook_done, alerted): (bool, bool) = sqlx::query_as(
        "select alert_webhook_at is not null, alerted_at is not null from notifications",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(webhook_done, "the webhook's success must be recorded");
    assert!(
        !alerted,
        "the row is not settled while a channel is failing"
    );

    // An immediate retry claims nothing — the failure backed the row off — so the healthy
    // webhook is not spammed every tick.
    assert_eq!(tick(&pool, &sink).await.unwrap(), 0);
    assert!(rx.try_recv().is_err());

    // The backoff elapses and the broken recipient has been removed from the config: the
    // row completes without the webhook ever being re-sent.
    sqlx::query("update notifications set alert_next_attempt_at = null, alert_lease_until = null")
        .execute(&pool)
        .await
        .unwrap();
    let email_removed = webhook_sink(format!("http://{addr}/hook"));
    assert_eq!(tick(&pool, &email_removed).await.unwrap(), 1);
    assert!(rx.try_recv().is_err(), "the webhook already had this alert");
}

#[sqlx::test]
async fn memberless_orgs_skip_claim_and_in_flight_delivery(pool: PgPool) {
    let (url, mut rx) = webhook_receiver().await;
    let sink = webhook_sink(url);
    seed_alert(&pool).await;
    let claimed = thermite_core::alerts::claim(&pool, 1, true).await.unwrap();
    sqlx::raw_sql(
        "DELETE FROM organization_members;
         UPDATE notifications SET alert_lease_until=NULL;
         UPDATE projects SET alert_email='visitor@example.test', alert_webhook='https://visitor.test'"
    ).execute(&pool).await.unwrap();
    assert!(sink.deliver(&pool, &claimed[0]).await.unwrap().is_none());
    assert!(rx.try_recv().is_err());
    assert!(
        thermite_core::alerts::claim(&pool, 1, true)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(tick(&pool, &sink).await.unwrap(), 0);
    let attempts: i32 = sqlx::query_scalar("SELECT alert_attempts FROM notifications")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(attempts, 0);
}

#[sqlx::test]
async fn global_channels_never_receive_another_orgs_alerts(pool: PgPool) {
    let (url, mut rx) = webhook_receiver().await;
    let sink = webhook_sink(url);
    seed_alert_for(&pool, "private").await;
    sqlx::query(
        "WITH team AS (INSERT INTO organizations(slug) VALUES ('team') RETURNING id),
        member AS (INSERT INTO organization_members SELECT team.id,users.id,'owner' FROM team, users)
        UPDATE projects SET org_id=team.id FROM team",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(tick(&pool, &sink).await.unwrap(), 0);
    // An override for one channel must not enable global fallback for the other.
    sqlx::query("UPDATE projects SET alert_email='team@example.test'")
        .execute(&pool)
        .await
        .unwrap();
    tick(&pool, &sink).await.unwrap();
    assert!(rx.try_recv().is_err());
}

#[test]
fn public_addresses_exclude_local_and_special_networks_including_mapped_ipv4() {
    for ip in [
        "0.0.0.0",
        "0.0.0.1",
        "127.0.0.1",
        "127.9.8.7",
        "10.1.2.3",
        "172.16.0.1",
        "172.31.255.255",
        "192.0.0.0",
        "192.0.0.9",
        "192.0.0.255",
        "192.0.2.1",
        "192.31.196.1",
        "192.52.193.1",
        "192.88.99.2",
        "192.175.48.1",
        "198.19.255.255",
        "198.51.100.1",
        "203.0.113.1",
        "240.0.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "100.127.255.255",
        "224.1.1.1",
        "255.255.255.255",
    ] {
        let v4: std::net::Ipv4Addr = ip.parse().unwrap();
        assert!(!public_address(v4.into()), "{ip}");
        assert!(!public_address(v4.to_ipv6_mapped().into()), "{ip}");
    }
    for ip in [
        "::",
        "::1",
        "fe80::1",
        "febf::1",
        "fc00::1",
        "fd12::1",
        "ff02::1",
        "64:ff9b::a00:1",
        "64:ff9b:1::1",
        "100:0:0:1::1",
        "2001::1",
        "2001:20::1",
        "2001:2f::1",
        "2001:1ff::1",
        "2001:db8::1",
        "2002::1",
        "2620:4f:8000::1",
        "3fff:fff::1",
        "5f00::1",
    ] {
        assert!(!public_address(ip.parse().unwrap()), "{ip}");
    }
    for ip in [
        "1.1.1.1",
        "192.0.1.1",
        "2001:200::1",
        "2620:4f:8001::1",
        "3fff:1000::1",
        "100.63.255.255",
        "100.128.0.0",
        "::ffff:8.8.8.8",
        "2606:4700:4700::1111",
    ] {
        assert!(public_address(ip.parse().unwrap()), "{ip}");
    }
}

#[tokio::test]
async fn delivery_rechecks_the_scheme_and_both_dns_and_literal_hosts() {
    for url in [
        "http://1.1.1.1/hook",
        "https://localhost/hook",
        "https://127.1/",
        "https://[::1]:8080/",
        "https://[::ffff:10.1.1.1]/",
    ] {
        assert!(public_webhook(url).await.is_none(), "{url}");
    }
    assert!(public_webhook("https://1.1.1.1:8443/hook").await.is_some());
}

#[sqlx::test]
async fn mail_quota_counts_recipients_across_projects_and_leaves_webhooks_running(pool: PgPool) {
    use crate::server::{db::Database, test_support::test_state};
    let (url, mut rx) = webhook_receiver().await;
    let mut sink = Sink::build(&test_state(Database::from_pool(pool.clone())));
    sink.global_webhook = Some(url);
    let db = Database::from_pool(pool.clone());
    let owner = crate::server::test_support::seed_user(&db, "owner").await;
    sqlx::query("INSERT INTO organization_members VALUES (1,$1,'owner')")
        .bind(owner)
        .execute(&pool)
        .await
        .unwrap();
    assert!(reserve_mail(&pool, 1, 59).await.unwrap());
    let mut a = alert();
    a.project_alert_email = Some("one@example.test,two@example.test".into());
    let result = sink.deliver(&pool, &a).await.unwrap().unwrap();
    assert_eq!(result.email, Some(false));
    assert_eq!(result.webhook, Some(true));
    assert!(rx.try_recv().is_ok());
    let count: i32 = sqlx::query_scalar("SELECT count FROM rate_limits WHERE key='alert-mail:1'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 59);
    assert!(reserve_mail(&pool, 1, 1).await.unwrap());
    assert!(!reserve_mail(&pool, 1, 1).await.unwrap());
}

#[sqlx::test]
async fn mail_budget_follows_the_owner_across_teams_and_personal_projects(pool: PgPool) {
    use crate::server::{db::Database, org, test_support::seed_user};
    let db = Database::from_pool(pool.clone());
    let alice = seed_user(&db, "alice").await;
    let bob = seed_user(&db, "bob").await;
    let personal = org::memberships(&db, alice).await.unwrap()[0].id;
    let team = org::create(&db, alice, "team").await.unwrap();
    let other = org::create(&db, bob, "other").await.unwrap();
    assert!(reserve_mail(&pool, personal, 59).await.unwrap());
    assert!(!reserve_mail(&pool, team, 2).await.unwrap());
    assert!(reserve_mail(&pool, team, 1).await.unwrap());
    // A transfer changes which owner pays, but cannot reset the team's
    // own budget. A failed reservation must not consume either budget.
    let orgs = org::memberships(&db, alice).await.unwrap();
    let from = org::resolve(&orgs, Some(team)).unwrap();
    let invite = org::create_invite(&db, from, "bob@example.test", "member")
        .await
        .unwrap();
    org::accept_invite(&db, bob, &invite).await.unwrap();
    org::change_member(&db, from, bob, org::Action::Transfer)
        .await
        .unwrap();
    assert!(!reserve_mail(&pool, team, 1).await.unwrap());
    let orgs = org::memberships(&db, bob).await.unwrap();
    let target = org::resolve(&orgs, Some(team)).unwrap();
    let transfer = crate::server::test_support::pending_transfer(&db, target).await;
    org::decide_transfer(&db, target, transfer, org::TransferDecision::Accept)
        .await
        .unwrap();
    assert!(!reserve_mail(&pool, team, 60).await.unwrap());
    assert!(reserve_mail(&pool, team, 59).await.unwrap());
    assert!(reserve_mail(&pool, other, 1).await.unwrap());
    assert!(!reserve_mail(&pool, other, 1).await.unwrap());
}

#[sqlx::test]
async fn only_ownerless_instance_mail_can_use_just_the_org_budget(pool: PgPool) {
    assert!(reserve_mail(&pool, 1, 60).await.unwrap());
    assert!(!reserve_mail(&pool, 1, 1).await.unwrap());
    let team = sqlx::query_scalar("INSERT INTO organizations(slug) VALUES ('team') RETURNING id")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(reserve_mail(&pool, team, 1).await.is_err());
}
