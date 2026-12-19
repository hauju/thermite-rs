//! The alert half of the notifications outbox: rows waiting to be delivered to a *human*.
//!
//! Agents drain the same outbox through `api::triage`, but with different columns — an agent
//! acking its triage work says nothing about whether anyone was told, so the two consumers do not
//! share state. This module only knows which rows need delivering; what "delivering" means
//! (email, a webhook) is the application's business, which is why nothing here touches SMTP or
//! HTTP.
//!
//! Five properties, each the answer to a way alerts used to be lost or multiplied:
//!
//! - **At-least-once**: a row is fully marked only after every configured channel succeeded, so a
//!   crash in between re-sends rather than losing the alert.
//! - **Per-channel success** (`alert_email_at`, `alert_webhook_at`): a healthy channel is not
//!   re-sent every minute because a sibling keeps failing.
//! - **Backoff and a dead-letter** (`alert_attempts`, `alert_failed_at`): a permanently
//!   undeliverable row stops occupying the head of the queue instead of blocking everything
//!   behind it forever.
//! - **A lease** (`alert_lease_until`, the triage queue's pattern): with N replicas, exactly one
//!   delivers a given row per interval instead of all N.
//! - **An hour between alerts about one flapping issue** (`FLAP_MINUTES`): the first reopen is
//!   told at once, later ones wait and share the next alert. They are delayed, never dropped.
//!
//! Eligibility starts at a durable **backlog floor** — the moment alerting was first enabled —
//! not a rolling window: enabling alerting on a months-old instance must not flood the recipient,
//! but an outage longer than any fixed window must lose nothing.

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;

use crate::error::AppResult;

/// How long a claim suppresses rival deliverers. Long enough for a slow SMTP conversation, short
/// enough that a crashed replica's work is retaken promptly.
const LEASE_MINUTES: i64 = 5;

/// How long after telling someone an issue came back before telling them again. Only a regression
/// alert starts this clock, so the first time a fix does not hold is always reported immediately.
const FLAP_MINUTES: i64 = 60;

/// Everything an alert message needs, joined in one query.
#[derive(Debug, sqlx::FromRow)]
pub struct Alert {
    pub org_id: i64,
    pub id: i64,
    /// `new_issue` or `regression`.
    pub kind: String,
    pub created_at: DateTime<Utc>,

    pub issue_id: i64,
    pub project_slug: String,
    pub title: String,
    pub culprit: Option<String>,
    pub level: String,
    pub times_seen: i64,

    pub release: Option<String>,
    pub environment: Option<String>,

    /// Channels that already succeeded on an earlier attempt — skip them, don't re-send.
    pub email_done: bool,
    pub webhook_done: bool,

    /// Per-project routing overrides. Set, they replace the instance-wide recipients for this
    /// alert. Only the instance org can fall back to global configuration.
    pub project_alert_email: Option<String>,
    pub project_alert_webhook: Option<String>,
}

/// A delivery channel, for recording partial success.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Email,
    Webhook,
}

/// Records the backlog floor, once. Rows created before it are never offered. Must run before
/// the first [`claim`]; without a floor nothing is eligible at all — failing closed, so a missed
/// call cannot flood anyone.
pub async fn ensure_backlog_floor(db: &PgPool) -> AppResult<()> {
    sqlx::query(
        "insert into alert_state (id, backlog_floor) values (1, now()) on conflict (id) do nothing",
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Rides the floor along with the clock while alerting is entirely unconfigured — no global
/// channel (`globally_configured` is the application's word for that) and no per-project
/// override anywhere. The moment configuration appears the floor stops moving, so "enable
/// alerting months into an instance's life" floods nobody, while an *outage* of a configured
/// channel (which does not move the floor) still loses nothing.
pub async fn advance_floor_while_unconfigured(
    db: &PgPool,
    globally_configured: bool,
) -> AppResult<()> {
    sqlx::query(
        "update alert_state
            set backlog_floor = now()
          where not $1
            and not exists (
                select 1 from projects
                 where alert_email is not null or alert_webhook is not null
            )",
    )
    .bind(globally_configured)
    .execute(db)
    .await?;
    Ok(())
}

/// Claims up to `limit` deliverable alerts, oldest first, leasing them against rival replicas.
///
/// Deliverable means: not fully alerted, not dead-lettered, not under a live lease, past its
/// backoff, created after the backlog floor — and *addressable*: when no global channel is
/// configured (`globally_configured` false), only projects with their own routing override are
/// claimed, so rows nobody could deliver are not burned through the attempt counter. A claimed
/// row the caller never resolves (crash, hang) is re-offered when its lease expires.
///
/// A row not yet tried also waits for an older untried one of the same issue, and for the flap
/// window. A *retry* waits for neither and holds nobody up: a dead webhook must not delay the
/// email about the next reopen. Rows below the floor are never sent, so nothing waits for them.
///
/// The first claim of a regression folds the issue's held rows into it, for good: their
/// `alerted_at` is set here because from now on the claimed row alone owes the message, through
/// every retry and the dead-letter. A reopen that arrives later was not in the message and gets
/// its own, even if the lease expires: the first claimer may yet settle the row with its older
/// message. A new issue folds nothing, since its message does not say that a fix failed.
pub async fn claim(db: &PgPool, limit: i64, globally_configured: bool) -> AppResult<Vec<Alert>> {
    let alerts: Vec<Alert> = sqlx::query_as(
        "with due as (
             select n.id,
                    n.kind = 'regression' and n.alert_lease_until is null
                        and n.alert_attempts = 0 and n.alert_next_attempt_at is null as folds
               from notifications n
               join projects p on p.id = n.project_id
              where n.alerted_at is null
                and n.alert_failed_at is null
                and (n.alert_lease_until is null or n.alert_lease_until < now())
                and (n.alert_next_attempt_at is null or n.alert_next_attempt_at <= now())
                and n.created_at >= coalesce(
                        (select backlog_floor from alert_state), 'infinity')
                and (n.alert_attempts > 0 or n.alert_next_attempt_at is not null or not exists (
                        select from notifications o
                         where o.issue_id = n.issue_id and o.id <> n.id
                           and ((o.kind = 'regression'
                                 and greatest(o.alert_email_at, o.alert_webhook_at)
                                     > now() - make_interval(mins => $4))
                             or (o.id < n.id and o.alerted_at is null
                                 and o.alert_failed_at is null
                                 and o.alert_attempts = 0 and o.alert_next_attempt_at is null
                                 and o.created_at >= (select backlog_floor from alert_state)))))
                and exists (select from organization_members where org_id = p.org_id)
                and (($3 and p.org_id = 1) or p.alert_email is not null or p.alert_webhook is not null)
              order by n.created_at
              limit $1
              for update of n skip locked
         ), claimed as (
             update notifications
                set alert_lease_until = now() + make_interval(secs => $2)
              where id in (select id from due)
              returning *
         ), folded as (
             update notifications o
                set alerted_at = now()
               from claimed n join due on due.id = n.id
              where due.folds
                and o.issue_id = n.issue_id and o.id > n.id
                and o.alerted_at is null and o.alert_failed_at is null
                and o.alert_attempts = 0 and o.alert_next_attempt_at is null
         )
         select p.org_id, n.id, n.kind, n.created_at,
                i.id as issue_id, p.slug as project_slug,
                i.title, i.culprit, i.level, i.times_seen,
                (select e.release     from events e where e.issue_id = i.id
                  order by e.timestamp desc, e.id desc limit 1) as release,
                (select e.environment from events e where e.issue_id = i.id
                  order by e.timestamp desc, e.id desc limit 1) as environment,
                n.alert_email_at   is not null as email_done,
                n.alert_webhook_at is not null as webhook_done,
                p.alert_email   as project_alert_email,
                p.alert_webhook as project_alert_webhook
           from claimed n
           join issues   i on i.id = n.issue_id
           join projects p on p.id = n.project_id
          order by n.created_at",
    )
    .bind(limit.clamp(1, 500))
    .bind((LEASE_MINUTES * 60) as f64)
    .bind(globally_configured)
    .bind(FLAP_MINUTES as i32)
    .fetch_all(db)
    .await?;

    Ok(alerts)
}

/// Records that one channel took the alert, so a retry of its siblings will not re-send it.
/// Idempotent, and keeps the first delivery time.
pub async fn mark_channel(db: &PgPool, id: i64, channel: Channel) -> AppResult<()> {
    let sql = match channel {
        Channel::Email => {
            "update notifications set alert_email_at = coalesce(alert_email_at, now()) where id = $1"
        }
        Channel::Webhook => {
            "update notifications set alert_webhook_at = coalesce(alert_webhook_at, now()) where id = $1"
        }
    };
    sqlx::query(sql).bind(id).execute(db).await?;
    Ok(())
}

/// Records that an alert was fully delivered. Idempotent, and keeps the first delivery time.
pub async fn mark_alerted(db: &PgPool, id: i64) -> AppResult<()> {
    sqlx::query("update notifications set alerted_at = coalesce(alerted_at, now()) where id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// Records a failed attempt: exponential backoff (1, 2, 4 … capped at 60 minutes), the lease
/// released so the retry is not also gated on it, and the row dead-lettered once `max_attempts`
/// is spent. Returns `true` when this failure was the one that dead-lettered the row — the
/// caller's cue to log loudly, because from here on nobody will be told.
pub async fn record_failure(db: &PgPool, id: i64, max_attempts: i32) -> AppResult<bool> {
    let (_, failed): (i32, bool) = sqlx::query_as(
        "update notifications
            set alert_attempts        = alert_attempts + 1,
                alert_next_attempt_at = now() + least(
                    power(2, alert_attempts) * interval '1 minute', interval '1 hour'),
                alert_failed_at       = case when alert_attempts + 1 >= $2 then now() end,
                alert_lease_until     = null
          where id = $1
          returning alert_attempts, alert_failed_at is not null",
    )
    .bind(id)
    .bind(max_attempts.max(1))
    .fetch_one(db)
    .await?;

    Ok(failed)
}

/// An alert that exhausted retries on at least one channel. The dashboard
/// lets a person requeue it without repeating successful deliveries.
#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct DeadLetter {
    pub id: i64,
    /// `new_issue` or `regression`.
    pub kind: String,
    pub issue_id: i64,
    pub project_slug: String,
    pub project_name: String,
    pub title: String,
    pub level: String,
    pub attempts: i32,
    pub failed_at: DateTime<Utc>,
    /// Channels that did get through before the row was abandoned.
    pub email_done: bool,
    pub webhook_done: bool,
}

/// Every dead-lettered alert, most recent failure first.
pub async fn dead_lettered(db: &PgPool, org: crate::api::OrgId) -> AppResult<Vec<DeadLetter>> {
    let rows: Vec<DeadLetter> = sqlx::query_as(
        "select n.id, n.kind, n.issue_id,
                p.slug as project_slug, p.name as project_name,
                i.title, i.level,
                n.alert_attempts as attempts,
                n.alert_failed_at as failed_at,
                n.alert_email_at is not null as email_done,
                n.alert_webhook_at is not null as webhook_done
           from notifications n
           join issues i on i.id = n.issue_id
           join projects p on p.id = n.project_id
          where p.org_id = $1 and n.alert_failed_at is not null
            and n.alerted_at is null
          order by n.alert_failed_at desc
          limit 100",
    )
    .bind(org.0)
    .fetch_all(db)
    .await?;
    Ok(rows)
}

/// Puts a dead-lettered alert back in the queue with a fresh attempt budget, due now. Setting the
/// time rather than clearing it keeps the row a retry, which does not wait for the flap window.
/// Channels that
/// already succeeded stay marked, so the retry sends only what never arrived. Returns whether
/// there was a dead-lettered row to reset.
pub async fn retry(db: &PgPool, org: crate::api::OrgId, id: i64) -> AppResult<bool> {
    let reset = sqlx::query(
        "update notifications
            set alert_failed_at = null,
                alert_attempts = 0,
                alert_next_attempt_at = now(),
                alert_lease_until = null
          where id = $1 and project_id in (select id from projects where org_id = $2)
            and alert_failed_at is not null
            and alerted_at is null",
    )
    .bind(id)
    .bind(org.0)
    .execute(db)
    .await?
    .rows_affected();
    Ok(reset > 0)
}
