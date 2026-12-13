//! Delivering alerts to humans: email, a webhook, or both.
//!
//! The notifications outbox already records exactly one row per new issue or regression; agents
//! drain it through the triage API. This loop is the other consumer — it polls for undelivered
//! rows (`thermite_core::alerts`) and pushes them to whatever channels are configured:
//!
//! - `THERMITE_ALERT_EMAIL` — comma-separated recipients, sent through the same SMTP settings as
//!   the rest of the application. Both environment defaults apply only to the instance org.
//! - `THERMITE_ALERT_WEBHOOK` — a URL POSTed one JSON object per alert, which is enough for
//!   Slack/Discord/ntfy-style receivers behind a small adapter.
//! - A project's own `alert_email` / `alert_webhook`, when set, replace the two above for that
//!   project's alerts — routing, not fan-out.
//!
//! A row is marked delivered only after every configured channel succeeded, so delivery is
//! at-least-once: a crash or an unreachable receiver re-sends on a later tick rather than losing
//! the alert. Each channel's success is recorded separately, so retrying a failed webhook does
//! not re-send the email that already went out; rows claim a lease first (one replica delivers,
//! not all of them), retries back off exponentially, and a row that keeps failing is
//! dead-lettered with a loud log line instead of blocking the queue head forever. The loop always
//! runs — project routing can appear at runtime — and while nothing is configured anywhere the
//! backlog floor rides with the clock, so enabling alerting later starts clean.

use std::net::IpAddr;
use std::time::Duration;

use serde_json::json;
use smtp::AsyncSmtpClient;
use sqlx::PgPool;
use thermite_core::alerts::{Alert, Channel};
use thermite_core::api::admin::MAX_ALERT_RECIPIENTS;

use crate::server::rate_limit::check_n;
use crate::server::state::AppState;

/// How often undelivered alerts are looked for. Alerts are for humans; a minute of latency is
/// invisible next to the time it takes anyone to react.
const POLL_SECONDS: u64 = 60;
/// Alerts per tick. A pathological burst is drained over a few ticks instead of one giant one.
const BATCH: i64 = 50;
/// Attempts before a row is dead-lettered. With the capped exponential backoff this spans about
/// nine hours of trying — plenty for a receiver restart, finite for a permanent rejection.
const MAX_ATTEMPTS: i32 = 10;
/// Ceiling on one SMTP conversation (including the client's internal retries). Without it, a
/// host that neither answers nor resets — a dropped-packet firewall — would hang the whole alert
/// loop indefinitely and silently.
const SMTP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(10);

fn public_address(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_multicast()
                && !ip.is_documentation()
                && !matches!(
                    ip.octets(),
                    [0 | 240.., ..]
                        | [100, 64..=127, ..]
                        | [192, 0, 0, _]
                        | [192, 31, 196, _]
                        | [192, 52, 193, _]
                        | [192, 88, 99, _]
                        | [192, 175, 48, _]
                        | [198, 18..=19, ..]
                )
        }
        // Only 2000::/3, excluding IANA special purposes. This keeps out
        // NAT64, the entire 2001::/23 protocol block (Teredo, ORCHID, etc.),
        // 6to4, AS112 and both documentation ranges.
        IpAddr::V6(ip) => {
            matches!(ip.segments()[0], 0x2000..=0x3fff)
                && !matches!(
                    ip.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..]
                        | [0x2002, ..]
                        | [0x2620, 0x4f, 0x8000, ..]
                        | [0x3fff, 0..=0x0fff, ..]
                )
        }
    }
}

/// Check every answer on every delivery, including literal IPs. Pin the
/// connection to those answers while retaining the hostname for TLS.
async fn public_webhook(raw: &str) -> Option<reqwest::RequestBuilder> {
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let mut client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(WEBHOOK_TIMEOUT);
    match url.host()? {
        url::Host::Domain(host) => {
            let lookup = tokio::net::lookup_host((host, url.port_or_known_default()?));
            let addresses: Vec<_> = tokio::time::timeout(WEBHOOK_TIMEOUT, lookup)
                .await
                .ok()?
                .ok()?
                .collect();
            if addresses.is_empty() || addresses.iter().any(|a| !public_address(a.ip())) {
                return None;
            }
            client = client.resolve_to_addrs(host, &addresses);
        }
        url::Host::Ipv4(ip) if !public_address(ip.into()) => return None,
        url::Host::Ipv6(ip) if !public_address(ip.into()) => return None,
        _ => {}
    }
    Some(client.build().ok()?.post(url))
}

/// The delivery machinery plus the instance organization's default channels. Per-project overrides on the
/// claimed alert replace the defaults for that alert (routing, not fan-out).
struct Sink {
    global_emails: Vec<smtp::Mailbox>,
    smtp: Option<smtp::AsyncSmtpClientImpl>,
    global_webhook: Option<String>,
    http: reqwest::Client,
    base_url: String,
}

/// Parse a comma-separated recipient list, logging (and skipping) what does not parse.
fn parse_mailboxes(raw: &str) -> Vec<smtp::Mailbox> {
    raw.split(',')
        .filter_map(|addr| {
            let addr = addr.trim();
            if addr.is_empty() {
                return None;
            }
            match addr.parse() {
                Ok(mailbox) => Some(mailbox),
                Err(error) => {
                    tracing::error!(%error, addr, "ignoring unparseable alert recipient");
                    None
                }
            }
        })
        .collect()
}

// Resolve the owner at delivery, including on retries. Hold the role stable
// until both reservations commit. Only instance can start without an owner.
async fn reserve_mail(db: &PgPool, org: i64, amount: i32) -> Result<bool, sqlx::Error> {
    let mut tx = db.begin().await?;
    let owner = sqlx::query_scalar!(
        "SELECT user_id FROM organization_members WHERE org_id=$1 AND role='owner' FOR SHARE",
        org
    )
    .fetch_optional(&mut *tx)
    .await?;
    if owner.is_none() && org != 1 {
        return Err(sqlx::Error::RowNotFound);
    }
    if !check_n(&mut tx, &format!("alert-mail:{org}"), 60, amount).await? {
        return Ok(false);
    }
    if let Some(owner) = owner
        && !check_n(&mut tx, &format!("alert-owner:{owner}"), 60, amount).await?
    {
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}

impl Sink {
    /// Always builds: even with no global channel, a project can carry its own routing, so the
    /// machinery has to exist. Whether anything is deliverable is decided per alert.
    fn build(state: &AppState) -> Self {
        let global_emails =
            parse_mailboxes(state.config.alert_email.as_deref().unwrap_or_default());

        // `None` when the deployment has no SMTP at all — a local-mode instance need not
        // configure one. Webhook delivery is unaffected.
        let smtp = state.config.smtp.as_ref().and_then(|settings| {
            let config = smtp::SmtpConfig {
                from: settings.from.clone(),
                host: settings.host.clone(),
                port: settings.port,
                user: state.secrets.smtp_user.clone(),
                password: state.secrets.smtp_password.clone(),
                security: settings.security,
            };
            match smtp::AsyncSmtpClientImpl::new(config) {
                Ok(client) => Some(client),
                Err(error) => {
                    tracing::error!(%error, "alert email disabled: SMTP client failed to build");
                    None
                }
            }
        });

        Self {
            global_emails,
            smtp,
            global_webhook: state.config.alert_webhook.clone(),
            http: reqwest::Client::builder()
                .timeout(WEBHOOK_TIMEOUT)
                .build()
                .expect("reqwest client"),
            base_url: state.config.base_url.trim_end_matches('/').to_string(),
        }
    }

    /// Whether any alert could be delivered with the instance-wide configuration alone. Drives
    /// the backlog floor and the claim filter — not per-alert channel resolution.
    fn globally_configured(&self) -> bool {
        (self.smtp.is_some() && !self.global_emails.is_empty()) || self.global_webhook.is_some()
    }

    /// Attempts every configured channel that has not already succeeded, concurrently — one slow
    /// channel must not delay the other. `None` per channel means "nothing to do" (unconfigured,
    /// or done on an earlier attempt); `Some(ok)` is this attempt's outcome.
    async fn deliver(&self, db: &PgPool, alert: &Alert) -> Result<Option<Delivery>, sqlx::Error> {
        // A batch can outlive the last membership. Leave the lease to expire
        // without sending either channel or consuming an attempt.
        if !sqlx::query_scalar!(
            r#"SELECT EXISTS(SELECT FROM organization_members WHERE org_id=$1) AS "exists!""#,
            alert.org_id
        )
        .fetch_one(db)
        .await?
        {
            return Ok(None);
        }
        let recipients = match &alert.project_alert_email {
            Some(overridden) => parse_mailboxes(overridden),
            None if alert.org_id == 1 => self.global_emails.clone(),
            None => Vec::new(),
        };

        let email = async {
            if alert.email_done || recipients.is_empty() {
                return None;
            }
            let Some(smtp) = self.smtp.as_ref() else {
                // A recipient with no transport. Settling the row silently would look exactly
                // like an instance nobody configured alerting on.
                tracing::warn!(
                    alert = alert.id,
                    "alert email skipped: recipients are configured but SMTP_HOST is not"
                );
                return None;
            };

            if alert.project_alert_email.is_some() && recipients.len() > MAX_ALERT_RECIPIENTS {
                tracing::warn!(alert = alert.id, "project exceeds alert recipient limit");
                return Some(false);
            }
            match reserve_mail(db, alert.org_id, recipients.len() as i32).await {
                Ok(true) => {}
                Ok(false) => {
                    tracing::warn!(org = alert.org_id, "hourly alert mail limit reached");
                    return Some(false);
                }
                Err(error) => {
                    tracing::warn!(%error, org = alert.org_id, "could not reserve alert email quota");
                    return Some(false);
                }
            }

            let mut ok = true;
            for mailbox in &recipients {
                let email = smtp::Email::builder(mailbox.clone())
                    .subject(subject(alert))
                    .body(email_body(alert, &self.base_url))
                    .build();
                match tokio::time::timeout(SMTP_TIMEOUT, smtp.send_email(email)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        tracing::warn!(%error, alert = alert.id, "alert email failed; will retry");
                        ok = false;
                    }
                    Err(_) => {
                        tracing::warn!(alert = alert.id, "alert email timed out; will retry");
                        ok = false;
                    }
                }
            }
            Some(ok)
        };

        let webhook = async {
            if alert.webhook_done {
                return None;
            }

            let request = match alert.project_alert_webhook.as_deref() {
                Some(url) => {
                    let Some(request) = public_webhook(url).await else {
                        tracing::warn!(alert = alert.id, "cannot resolve a public HTTPS webhook");
                        return Some(false);
                    };
                    request
                }
                None if alert.org_id == 1 => self.http.post(self.global_webhook.as_deref()?),
                None => return None,
            };
            let ok = request
                .json(&payload(alert, &self.base_url))
                .send()
                .await
                .map(|res| res.status().is_success())
                .unwrap_or(false);
            if !ok {
                tracing::warn!(alert = alert.id, "alert webhook failed; will retry");
            }
            Some(ok)
        };

        let (email, webhook) = tokio::join!(email, webhook);
        Ok(Some(Delivery { email, webhook }))
    }
}

/// Per-channel outcome of one delivery attempt.
struct Delivery {
    email: Option<bool>,
    webhook: Option<bool>,
}

impl Delivery {
    /// True when nothing remains undelivered — every configured channel has succeeded, now or
    /// on an earlier attempt.
    fn complete(&self) -> bool {
        self.email.unwrap_or(true) && self.webhook.unwrap_or(true)
    }
}

/// One poll: claim what is deliverable, attempt it, record what happened. Returns how many rows
/// were fully delivered.
async fn tick(db: &PgPool, sink: &Sink) -> Result<usize, thermite_core::AppError> {
    let mut delivered = 0;

    // While nothing is configured anywhere, the floor rides with the clock — so configuring
    // alerting later (globally or on one project) starts from that moment, not from a backlog.
    let globally_configured = sink.globally_configured();
    thermite_core::alerts::advance_floor_while_unconfigured(db, globally_configured).await?;

    for alert in thermite_core::alerts::claim(db, BATCH, globally_configured).await? {
        let Some(outcome) = sink.deliver(db, &alert).await? else {
            continue;
        };

        // Channel successes are recorded even when the row as a whole failed, so the retry only
        // re-sends what actually needs re-sending.
        if outcome.email == Some(true) {
            thermite_core::alerts::mark_channel(db, alert.id, Channel::Email).await?;
        }
        if outcome.webhook == Some(true) {
            thermite_core::alerts::mark_channel(db, alert.id, Channel::Webhook).await?;
        }

        if outcome.complete() {
            thermite_core::alerts::mark_alerted(db, alert.id).await?;
            delivered += 1;
        } else if thermite_core::alerts::record_failure(db, alert.id, MAX_ATTEMPTS).await? {
            tracing::error!(
                alert = alert.id,
                issue = alert.issue_id,
                title = %alert.title,
                email_failed = outcome.email == Some(false),
                webhook_failed = outcome.webhook == Some(false),
                "alert delivery incomplete after {MAX_ATTEMPTS} attempts, retries stopped"
            );
        }
    }

    Ok(delivered)
}

/// Polls forever. Failures are logged and retried on the next tick — alerting being down is bad,
/// but taking ingest down with it would be worse.
///
/// Spawned even with no global channel configured: projects can carry their own routing, set at
/// runtime, so the loop has to be there to notice.
pub fn spawn(state: AppState) {
    let sink = Sink::build(&state);

    tracing::info!(
        global_email_recipients = sink.global_emails.len(),
        global_webhook = sink.global_webhook.is_some(),
        "alert loop running (projects may add their own routing)"
    );

    let db = state.db.background_pool.clone();
    let defaults_set = state.config.alert_email.is_some() || state.config.alert_webhook.is_some();
    tokio::spawn(async move {
        if defaults_set {
            match sqlx::query_scalar!(
                r#"SELECT EXISTS(SELECT 1 FROM projects WHERE org_id=1) AS "present!""#
            )
            .fetch_one(&db)
            .await
            {
                Ok(false) => tracing::warn!(
                    "THERMITE_ALERT_EMAIL / THERMITE_ALERT_WEBHOOK configured but instance (org 1) has no projects to receive these defaults"
                ),
                Err(error) => {
                    tracing::warn!(%error, "could not check instance projects for alert defaults")
                }
                Ok(true) => {}
            }
        }
        // The floor is what keeps a months-old backlog from flooding the recipient the first
        // time alerting is switched on; until it is recorded, nothing is eligible.
        while let Err(error) = thermite_core::alerts::ensure_backlog_floor(&db).await {
            tracing::error!(%error, "failed to record the alert backlog floor; retrying");
            tokio::time::sleep(std::time::Duration::from_secs(POLL_SECONDS)).await;
        }

        loop {
            match tick(&db, &sink).await {
                Ok(0) => {}
                Ok(count) => tracing::info!(count, "alerts delivered"),
                Err(error) => tracing::error!(%error, "alert tick failed"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(POLL_SECONDS)).await;
        }
    });
}

fn kind_label(alert: &Alert) -> &'static str {
    match alert.kind.as_str() {
        "regression" => "Regression",
        _ => "New issue",
    }
}

fn issue_url(alert: &Alert, base_url: &str) -> String {
    format!("{base_url}/issues/{}", alert.issue_id)
}

fn subject(alert: &Alert) -> String {
    format!(
        "[{}] {}: {}",
        alert.project_slug,
        kind_label(alert),
        alert.title
    )
}

/// Titles and culprits come from crash payloads — attacker-influenced text that must not become
/// markup in a mail client.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn email_body(alert: &Alert, base_url: &str) -> String {
    let mut facts = vec![
        escape(&alert.project_slug),
        escape(&alert.level),
        format!("{} events", alert.times_seen),
    ];
    if let Some(environment) = &alert.environment {
        facts.push(escape(environment));
    }
    if let Some(release) = &alert.release {
        facts.push(format!("release {}", escape(release)));
    }

    let culprit = alert
        .culprit
        .as_deref()
        .map(|culprit| format!("<p><code>{}</code></p>", escape(culprit)))
        .unwrap_or_default();

    let heading = format!("{}: {}", kind_label(alert), escape(&alert.title));
    let body = format!(
        r#"<p>{}</p>{culprit}
<p style="margin:24px 0 0;"><a href="{}" style="display:inline-block;padding:10px 18px;border-radius:8px;background:#171717;color:#fff;text-decoration:none;">Open in Thermite</a></p>"#,
        facts.join(" · "),
        escape(&issue_url(alert, base_url)),
    );
    super::email::layout(auth::locale::Locale::En, &heading, &body)
}

fn payload(alert: &Alert, base_url: &str) -> serde_json::Value {
    json!({
        "kind": alert.kind,
        "project": alert.project_slug,
        "issue_id": alert.issue_id,
        "title": alert.title,
        "culprit": alert.culprit,
        "level": alert.level,
        "times_seen": alert.times_seen,
        "environment": alert.environment,
        "release": alert.release,
        "url": issue_url(alert, base_url),
    })
}

#[cfg(test)]
#[path = "alerts_tests.rs"]
mod tests;
