//! Prometheus Alertmanager webhooks: `POST /api/{project_id}/alertmanager`.
//!
//! Puts "the disk is filling up" in the same list, and the same triage queue, as the exceptions
//! it will cause. Like cron monitoring and OTLP this is a new *source* of events, not a second
//! pipeline: a firing alert becomes an ordinary event and goes through `digest()`.
//!
//! - **One Alertmanager group is one issue**, per alert name. `group_by` is where the operator
//!   already decided which alerts belong together; keying on the full label set instead would open
//!   an issue for every pod name.
//! - **One firing episode is one event.** Alertmanager repeats a notification on every
//!   `repeat_interval` and whenever its group changes, so the event id is derived from the labels
//!   and `startsAt`, and a repeat is deduplicated like an SDK retry.
//! - **A cleared alert resolves its issue**, so the list shows what is wrong now, and the next
//!   episode is a regression that alerts and queues triage again. The DSN key is public, so this
//!   can only ever reach issues this endpoint opened: [`fingerprint`] puts them in a key space of
//!   their own.

use std::collections::BTreeMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{IngestQuery, authorize, check_quota, digest, log_digested, outcomes};
use crate::api::activity;
use crate::error::{AppError, AppResult};
use crate::protocol::{grouping, scrub};
use crate::state::ThermiteState;

/// Alerts read from one notification. Each is a digest, and a group this large is one issue
/// anyway, so the rest is dropped (and counted) rather than the whole notification refused.
const MAX_ALERTS: usize = 1000;

/// Who the issue history says resolved it.
const ACTOR: &str = "Alertmanager";

type Labels = BTreeMap<String, String>;

/// The parts of a version 4 webhook body that are read. `alerts` stays raw JSON so a huge body
/// costs what it costs on `/store/`, not that times the size of an [`Alert`].
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Notification {
    alerts: Vec<Value>,
    #[serde(default)]
    group_labels: Labels,
    #[serde(default, rename = "externalURL")]
    external_url: String,
    /// Alerts Alertmanager left out because of `max_alerts`.
    #[serde(default)]
    truncated_alerts: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Alert {
    status: String,
    labels: Labels,
    #[serde(default)]
    annotations: Labels,
    #[serde(default)]
    starts_at: String,
    #[serde(default, rename = "generatorURL")]
    generator_url: String,
}

impl Alert {
    fn name(&self) -> &str {
        self.labels.get("alertname").map_or("Alert", String::as_str)
    }
}

pub async fn endpoint(
    State(state): State<ThermiteState>,
    Path(project_id): Path<i64>,
    Query(query): Query<IngestQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> AppResult<Json<Value>> {
    let received_at = chrono::Utc::now();
    let project = authorize(&state, project_id, &query, &headers, None, received_at).await?;

    let body = super::decode_body(state.config.max_envelope_bytes, &headers, &body)?;
    let mut counts = outcomes::Counts::default();

    let notification: Notification = match serde_json::from_slice(&body) {
        Ok(notification) => notification,
        Err(e) => {
            counts.bump(outcomes::Outcome::Invalid);
            counts.flush(&state.db, project.id, received_at).await?;
            return Err(AppError::BadRequest(format!(
                "invalid Alertmanager notification: {e}"
            )));
        }
    };

    // What is missing from the body might still be firing, so nothing is resolved without it.
    let mut complete = notification.truncated_alerts == 0;
    if notification.alerts.len() > MAX_ALERTS {
        counts.bump(outcomes::Outcome::OverQuota);
        complete = false;
    }

    // Whether anything still fires, per issue. A group may mix alert names, and its own `status`
    // only says "resolved" once every one of them is.
    let mut firing: BTreeMap<Vec<String>, bool> = BTreeMap::new();

    for alert in notification.alerts.iter().take(MAX_ALERTS) {
        let Ok(alert) = Alert::deserialize(alert) else {
            counts.bump(outcomes::Outcome::Invalid);
            complete = false;
            continue;
        };

        let key = fingerprint(&alert, &notification.group_labels);
        let is_firing = alert.status != "resolved";
        *firing.entry(key.clone()).or_default() |= is_firing;
        if !is_firing {
            continue;
        }

        // One unit of quota per alert, as for one event item in an envelope. Alertmanager does not
        // retry a 429 at once, but sends the group again on its next `group_interval`.
        if let Err(e) = check_quota(&state, project.id) {
            counts.bump(outcomes::Outcome::OverQuota);
            counts.flush(&state.db, project.id, received_at).await?;
            return Err(e);
        }

        let mut payload = to_event(&alert, &key, &notification);
        scrub::scrub(&mut payload, &state.config.scrub_fields);

        let digested = digest::digest(
            &state.db,
            project.id,
            project.component.as_deref(),
            &payload,
            received_at,
        )
        .await?;
        counts.bump(outcomes::Outcome::Accepted);
        log_digested(project.id, &digested);
    }

    counts.flush(&state.db, project.id, received_at).await?;

    if complete {
        for (key, _) in firing.iter().filter(|(_, firing)| !**firing) {
            resolve(&state.db, project.id, key).await?;
        }
    }

    Ok(Json(json!({})))
}

/// The issue an alert belongs to. The first part keeps these issues apart from every other
/// event's, which is what makes it safe for a notification to resolve them.
fn fingerprint(alert: &Alert, group_labels: &Labels) -> Vec<String> {
    let mut parts = vec![
        "alertmanager".to_string(),
        format!("alertname={}", alert.name()),
    ];
    parts.extend(
        group_labels
            .iter()
            .filter(|(name, _)| *name != "alertname")
            .map(|(name, value)| format!("{name}={value}")),
    );
    parts
}

fn to_event(alert: &Alert, fingerprint: &[String], notification: &Notification) -> Value {
    let summary = ["summary", "description", "message"]
        .iter()
        .find_map(|name| alert.annotations.get(*name))
        .map_or("", String::as_str);

    // Only values that are the same for the whole issue, plus the severity. The other labels name
    // pods and containers: they belong to the event, not to a rollup that outlives it.
    let mut tags = notification.group_labels.clone();
    tags.insert("alertname".into(), alert.name().into());
    if let Some(severity) = alert.labels.get("severity") {
        tags.insert("severity".into(), severity.clone());
    }

    json!({
        "event_id": event_id(alert, fingerprint).simple().to_string(),
        "timestamp": alert.starts_at,
        "platform": "other",
        "level": level(alert.labels.get("severity").map(String::as_str)),
        "logger": "alertmanager",
        "fingerprint": fingerprint,
        "exception": { "values": [{ "type": alert.name(), "value": summary }] },
        "tags": tags,
        "extra": {
            "labels": alert.labels,
            "annotations": alert.annotations,
            "generator_url": alert.generator_url,
            "alertmanager_url": notification.external_url,
        },
    })
}

fn event_id(alert: &Alert, fingerprint: &[String]) -> Uuid {
    let identity = json!([fingerprint, alert.labels, alert.starts_at]).to_string();
    let hash: [u8; 32] = Sha256::digest(identity.as_bytes()).into();
    let mut id = [0; 16];
    id.copy_from_slice(&hash[..16]);
    Uuid::from_bytes(id)
}

/// `severity` is a convention, not a schema; these are the values the common rule sets use.
fn level(severity: Option<&str>) -> &'static str {
    match severity.map(str::to_ascii_lowercase).as_deref() {
        Some("critical" | "page" | "emergency" | "fatal") => "fatal",
        Some("warning" | "warn") => "warning",
        Some("info" | "none") => "info",
        _ => "error",
    }
}

/// Resolves the issue `fingerprint` names, if there is one and it is open. An ignored issue stays
/// ignored: that was a person's decision.
async fn resolve(db: &sqlx::PgPool, project_id: i64, fingerprint: &[String]) -> AppResult<()> {
    let hash = grouping::group(&json!({ "fingerprint": fingerprint })).hash;

    let mut tx = db.begin().await?;
    let issue: Option<i64> = sqlx::query_scalar(
        "update issues
            set status = 'resolved', resolved_in_release_id = null
          where project_id = $1 and fingerprint_hash = $2 and status = 'unresolved'
          returning id",
    )
    .bind(project_id)
    .bind(&hash)
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(issue) = issue {
        activity::record_status(
            &mut tx,
            issue,
            Some(ACTOR),
            "unresolved",
            "resolved",
            false,
            None,
        )
        .await?;
    }
    tx.commit().await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alert(labels: Value, starts_at: &str) -> Alert {
        Alert::deserialize(&json!({
            "status": "firing", "labels": labels, "startsAt": starts_at,
        }))
        .unwrap()
    }

    #[test]
    fn a_repeat_keeps_its_event_id_and_a_new_episode_does_not() {
        let id = |pod: &str, starts_at: &str| {
            let alert = alert(json!({ "alertname": "Down", "pod": pod }), starts_at);
            event_id(&alert, &fingerprint(&alert, &Labels::new()))
        };

        assert_eq!(
            id("a", "2026-12-16T22:11:02Z"),
            id("a", "2026-12-16T22:11:02Z")
        );
        assert_ne!(
            id("a", "2026-12-16T22:11:02Z"),
            id("a", "2026-12-16T23:00:00Z")
        );
        assert_ne!(
            id("a", "2026-12-16T22:11:02Z"),
            id("b", "2026-12-16T22:11:02Z")
        );
    }

    /// With `group_by: []` or a group on something else, the name is all that separates issues.
    #[test]
    fn alert_names_never_share_an_issue() {
        let group = Labels::from([("namespace".to_string(), "shop".to_string())]);
        let key = |name: &str| fingerprint(&alert(json!({ "alertname": name }), ""), &group);

        assert_ne!(key("DiskFull"), key("NodeDown"));
        assert_eq!(
            key("DiskFull"),
            ["alertmanager", "alertname=DiskFull", "namespace=shop"]
        );
    }

    #[test]
    fn severities_map_to_levels() {
        assert_eq!(level(Some("critical")), "fatal");
        assert_eq!(level(Some("Warning")), "warning");
        assert_eq!(level(Some("info")), "info");
        assert_eq!(level(Some("sev2")), "error");
        assert_eq!(level(None), "error");
    }
}
