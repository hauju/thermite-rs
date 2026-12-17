//! Source maps: turning `index-C19YTTB7.js:15:30883` back into `src/cart.ts:4 in applyDiscount`.
//!
//! A build uploads its maps with the unmodified Sentry tooling ([`upload`]), and an event is
//! resolved against them once, at ingest, before it is grouped and stored. So the culprit, the
//! dashboard, the REST API and the MCP tools all see original source or why it was unavailable.
//! The cost is order: a map uploaded after an event does not improve that event.
//!
//! Matching is by **debug ID** only. The bundler stamps the same UUID into a bundle and its map,
//! the SDK reports the bundle's in `debug_meta`, and nothing has to agree on a release name or a URL.
//!
//! # What must stay true
//!
//! - **An event is never lost or rejected over its maps.** Every failure here leaves the frame as
//!   the SDK sent it.
//! - **Issues do not move.** Grouping reads the exception type and message, neither of which is
//!   touched, so uploading maps for the first time does not split existing issues.
//! - **The server never parses uploaded JavaScript** (see [`map`]).

pub mod bundle;
pub mod map;
pub mod upload;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::error::AppResult;
use crate::state::ThermiteState;
use map::{Map, Original, Position};

/// Frames resolved per event. SDKs send at most fifty per exception.
const MAX_FRAMES: usize = 250;
/// Distinct bundles looked up per event.
const MAX_MAPS: usize = 50;
pub(crate) const MAX_ERRORS: usize = 10;

/// Decoded maps kept in memory, and the most one event may hold while it is resolved.
const CACHE_BYTES: usize = map::MAX_DECODED_BYTES;
/// How long an event waits for the one before it. Events are resolved one at a time, because the
/// DSN is public and a map can be large: past this it is stored minified rather than held up.
const MAX_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum SourceMapError {
    #[serde(rename = "js_no_source")]
    Missing,
    #[serde(rename = "js_invalid_source")]
    Invalid,
    #[serde(rename = "js_too_many_sources")]
    Limit,
    #[serde(rename = "js_source_maps_busy")]
    Busy,
}

/// Decoded maps, shared by every event that needs them.
pub struct Cache {
    maps: Mutex<Maps>,
    resolving: Semaphore,
    assembling: Semaphore,
}

#[derive(Default)]
struct Maps {
    entries: HashMap<(i64, Uuid), Entry>,
    clock: u64,
}

struct Entry {
    /// `None` for a stored map that cannot be decoded, so it is not retried on every event.
    map: Option<Arc<Map>>,
    /// Which upload this was decoded from: another replica may have stored a newer one.
    uploaded_at: DateTime<Utc>,
    used: u64,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            maps: Mutex::default(),
            resolving: Semaphore::new(1),
            assembling: Semaphore::new(1),
        }
    }
}

impl Cache {
    fn get(&self, key: (i64, Uuid), uploaded_at: DateTime<Utc>) -> Option<Option<Arc<Map>>> {
        let mut maps = self.maps.lock().unwrap_or_else(PoisonError::into_inner);
        maps.clock += 1;
        let now = maps.clock;
        let entry = maps.entries.get_mut(&key)?;
        if entry.uploaded_at != uploaded_at {
            return None;
        }
        entry.used = now;
        Some(entry.map.clone())
    }

    fn put(&self, key: (i64, Uuid), uploaded_at: DateTime<Utc>, map: Option<Arc<Map>>) {
        let mut maps = self.maps.lock().unwrap_or_else(PoisonError::into_inner);
        maps.clock += 1;
        let used = maps.clock;
        maps.entries.insert(
            key,
            Entry {
                map,
                uploaded_at,
                used,
            },
        );

        // The flat part keeps undecodable entries from accumulating for free.
        let weight = |e: &Entry| 1024 + e.map.as_ref().map_or(0, |m| m.weight);
        let mut total: usize = maps.entries.values().map(weight).sum();
        while total > CACHE_BYTES && maps.entries.len() > 1 {
            let Some(oldest) = maps
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            if let Some(entry) = maps.entries.remove(&oldest) {
                total -= weight(&entry);
            }
        }
    }
}

/// Rewrites the event's minified frames to the original source, where the project has the map.
pub async fn symbolicate(state: &ThermiteState, project_id: i64, payload: &mut Value) {
    if let Err(error) = resolve(state, project_id, payload).await {
        tracing::warn!(project_id, %error, "storing the event without resolving its source maps");
    }
}

/// One frame to look up, detached from the payload so the work can move to another thread. The
/// payload itself stays here: if that thread panics, the event must still be stored.
struct Lookup {
    stack: usize,
    frame: usize,
    debug_id: Uuid,
    at: Position,
    function: Option<String>,
}

struct Resolved {
    original: Original,
    function: Option<String>,
}

struct Bundle {
    debug_id: Uuid,
    url: String,
    problem: Option<SourceMapError>,
}

async fn resolve(state: &ThermiteState, project_id: i64, payload: &mut Value) -> AppResult<()> {
    let images = debug_ids(payload);
    if images.is_empty() {
        return Ok(());
    }
    let (lookups, wanted, mut bundles) = lookups(payload, &images);
    if wanted.is_empty() {
        return Ok(());
    }

    let stored: Vec<(Uuid, DateTime<Utc>, bool)> = sqlx::query_as(
        "select debug_id, uploaded_at, last_used_at < now() - interval '1 day'
           from source_maps where project_id = $1 and debug_id = any($2)",
    )
    .bind(project_id)
    .bind(&wanted)
    .fetch_all(&state.db)
    .await?;
    let turn = if stored.is_empty() {
        None
    } else {
        let turn = tokio::time::timeout(MAX_WAIT, state.source_maps.resolving.acquire()).await;
        if turn.is_err() {
            tracing::warn!(
                project_id,
                "source maps are busy, storing the event minified"
            );
        }
        turn.ok()
    };

    let mut maps = HashMap::new();
    let mut held = 0;
    for bundle in bundles.iter_mut().take(wanted.len()) {
        let id = bundle.debug_id;
        let Some((_, uploaded_at, _)) = stored.iter().find(|(stored, ..)| *stored == id) else {
            bundle.problem = Some(SourceMapError::Missing);
            continue;
        };
        if turn.is_none() {
            bundle.problem = Some(SourceMapError::Busy);
            continue;
        }
        if held > CACHE_BYTES {
            bundle.problem = Some(SourceMapError::Limit);
            continue;
        }
        match load(state, (project_id, id), *uploaded_at).await? {
            Err(problem) => bundle.problem = Some(problem),
            Ok(map) => {
                held += map.weight;
                if held > CACHE_BYTES {
                    bundle.problem = Some(SourceMapError::Limit);
                } else {
                    maps.insert(id, map);
                }
            }
        }
    }
    record_errors(payload, bundles);
    if turn.is_none() {
        return Ok(());
    }

    let resolved = tokio::task::spawn_blocking(move || {
        lookups
            .iter()
            .enumerate()
            .filter_map(|(i, lookup)| {
                // Frames are ordered outermost first, so the caller is the one before.
                let caller = i
                    .checked_sub(1)
                    .and_then(|i| lookups.get(i))
                    .filter(|c| c.stack == lookup.stack && c.frame + 1 == lookup.frame);
                Some((lookup.stack, lookup.frame, look_up(&maps, lookup, caller)?))
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();

    let mut stacks = stacks(payload);
    for (stack, frame, resolved) in resolved {
        if let Some(frame) = stacks
            .get_mut(stack)
            .and_then(|frames| frames.get_mut(frame))
        {
            rewrite(frame, resolved);
        }
    }

    // Daily is precise enough for a retention measured in weeks.
    if stored.iter().any(|(_, _, stale)| *stale) {
        sqlx::query(
            "update source_maps set last_used_at = now()
              where project_id = $1 and debug_id = any($2)
                and last_used_at < now() - interval '1 day'",
        )
        .bind(project_id)
        .bind(&wanted)
        .execute(&state.db)
        .await?;
    }
    Ok(())
}

fn record_errors(payload: &mut Value, bundles: Vec<Bundle>) {
    if !bundles.iter().any(|b| b.problem.is_some()) {
        return;
    }
    let Some(event) = payload.as_object_mut() else {
        return;
    };
    let Some(entries) = event
        .entry("errors")
        .or_insert_with(|| json!([]))
        .as_array_mut()
    else {
        return;
    };
    let errors = bundles.into_iter().filter_map(|bundle| {
        let kind = bundle.problem?;
        Some(json!({ "type": kind, "url": bundle.url, "debug_id": bundle.debug_id }))
    });
    entries.extend(errors.take(MAX_ERRORS));
}

async fn load(
    state: &ThermiteState,
    key: (i64, Uuid),
    uploaded_at: DateTime<Utc>,
) -> AppResult<Result<Arc<Map>, SourceMapError>> {
    if let Some(cached) = state.source_maps.get(key, uploaded_at) {
        return Ok(cached.ok_or(SourceMapError::Invalid));
    }

    let row: Option<(Vec<u8>, Option<Vec<u8>>)> = sqlx::query_as(
        "select map, minified from source_maps
          where project_id = $1 and debug_id = $2 and uploaded_at = $3",
    )
    .bind(key.0)
    .bind(key.1)
    .bind(uploaded_at)
    .fetch_optional(&state.db)
    .await?;
    // Replaced or evicted since it was listed.
    let Some((map, minified)) = row else {
        return Ok(Err(SourceMapError::Missing));
    };

    let decoded = tokio::task::spawn_blocking(move || {
        let map = bundle::decompress(&map).map_err(|e| e.to_string())?;
        let minified = minified
            .map(|js| bundle::decompress(&js))
            .transpose()
            .map_err(|e| e.to_string())?;
        Map::decode(&map, minified.as_deref())
    })
    .await
    .unwrap_or_else(|_| Err("decoding panicked".into()));

    let map = match decoded {
        Ok(map) => Some(Arc::new(map)),
        Err(error) => {
            tracing::warn!(project_id = key.0, debug_id = %key.1, error, "undecodable source map");
            None
        }
    };
    state.source_maps.put(key, uploaded_at, map.clone());
    Ok(map.ok_or(SourceMapError::Invalid))
}

fn look_up(
    maps: &HashMap<Uuid, Arc<Map>>,
    lookup: &Lookup,
    caller: Option<&Lookup>,
) -> Option<Resolved> {
    let map = maps.get(&lookup.debug_id)?;
    let original = map.original(lookup.at)?;

    // Browsers qualify a method with its receiver (`e.removeRow`); only the last part is an
    // identifier in the bundle.
    let function = lookup.function.as_deref().and_then(|name| {
        let name = name.rsplit('.').next()?;
        // The call site first: it names what was called, where a declaration has to be searched for.
        caller
            .and_then(|caller| maps.get(&caller.debug_id)?.called_name(caller.at, name))
            .or_else(|| map.declared_name(lookup.at, name))
            .map(str::to_string)
    });

    Some(Resolved { original, function })
}

/// Applies a lookup to its frame. Where the frame was is kept under `data`, which is what there is
/// to go on if the map turns out to be wrong.
fn rewrite(frame: &mut Value, Resolved { original, function }: Resolved) {
    let Some(frame) = frame.as_object_mut() else {
        return;
    };

    let minified = format!(
        "{}:{}:{}",
        file(frame).unwrap_or_default(),
        frame.get("lineno").unwrap_or(&Value::Null),
        frame.get("colno").unwrap_or(&Value::Null),
    );
    frame.insert("data".into(), json!({ "minified": minified }));

    frame.remove("abs_path");
    frame.insert("filename".into(), original.filename.into());
    frame.insert("lineno".into(), original.line.into());
    frame.insert("colno".into(), original.column.into());
    if let Some(function) = function {
        frame.insert("function".into(), function.into());
    }
    // Browser SDKs mark every frame as the app's own. Only ever lowered, so an SDK that did work
    // it out is believed.
    if !original.in_app {
        frame.insert("in_app".into(), false.into());
    }
    if let Some(line) = original.context_line {
        frame.insert("context_line".into(), line.into());
        frame.insert("pre_context".into(), original.pre_context.into());
        frame.insert("post_context".into(), original.post_context.into());
    }
}

/// The debug ID of each bundle the event names, by the URL its frames use.
fn debug_ids(payload: &Value) -> HashMap<String, Uuid> {
    let images = payload.pointer("/debug_meta/images");
    images
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|image| image.get("type").and_then(Value::as_str) == Some("sourcemap"))
        .filter_map(|image| {
            let file = image.get("code_file")?.as_str()?;
            let id = Uuid::parse_str(image.get("debug_id")?.as_str()?).ok()?;
            Some((file.to_string(), id))
        })
        .collect()
}

/// Innermost frame first: if not every map fits, the one where it crashed matters most.
fn lookups(
    payload: &mut Value,
    images: &HashMap<String, Uuid>,
) -> (Vec<Lookup>, Vec<Uuid>, Vec<Bundle>) {
    let mut lookups = Vec::new();
    let mut wanted = Vec::new();
    let mut bundles: Vec<Bundle> = Vec::new();
    for (stack, frames) in stacks(payload).into_iter().enumerate().rev() {
        for (index, frame) in frames.iter().enumerate().rev() {
            let Some(frame) = frame.as_object() else {
                continue;
            };
            let number = |key| frame.get(key)?.as_u64()?.try_into().ok();
            if let Some(url) = file(frame)
                && let Some(&debug_id) = images.get(url)
                && let Some(line) = number("lineno")
                && let Some(column) = number("colno")
            {
                let full = lookups.len() == MAX_FRAMES;
                if let Some(bundle) = bundles.iter_mut().find(|b| b.debug_id == debug_id) {
                    if full {
                        bundle.problem = Some(SourceMapError::Limit);
                    }
                } else if bundles.len() < MAX_MAPS + MAX_ERRORS {
                    // Keep the requested bundles first, then just enough to report the overflow.
                    let skipped = full || wanted.len() == MAX_MAPS;
                    if !skipped {
                        wanted.push(debug_id);
                    }
                    bundles.push(Bundle {
                        debug_id,
                        url: url.to_string(),
                        problem: skipped.then_some(SourceMapError::Limit),
                    });
                }
                if full {
                    continue;
                }
                lookups.push(Lookup {
                    stack,
                    frame: index,
                    debug_id,
                    at: Position { line, column },
                    function: frame
                        .get("function")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                });
            }
        }
    }
    lookups.reverse();
    (lookups, wanted, bundles)
}

fn file(frame: &serde_json::Map<String, Value>) -> Option<&str> {
    ["abs_path", "filename"]
        .into_iter()
        .find_map(|key| frame.get(key)?.as_str())
}

/// Every list of frames in the event: one per exception, the event's own, and one per thread.
fn stacks(payload: &mut Value) -> Vec<&mut Vec<Value>> {
    fn frames(holder: &mut Value) -> Option<&mut Vec<Value>> {
        holder.pointer_mut("/stacktrace/frames")?.as_array_mut()
    }

    let Some(payload) = payload.as_object_mut() else {
        return Vec::new();
    };
    // Read backwards, the exception that was thrown comes before the other threads,
    // regardless of the order the SDK wrote the fields in.
    let mut threads = Vec::new();
    let mut crashed = Vec::new();
    let mut event = None;
    let mut exceptions = Vec::new();
    for (key, value) in payload.iter_mut() {
        match key.as_str() {
            "stacktrace" => event = value.get_mut("frames").and_then(Value::as_array_mut),
            "exception" | "threads" => {
                // Older SDKs send a bare list or a single exception.
                let values = if value.get("values").is_some() {
                    &mut value["values"]
                } else {
                    value
                };
                let values = match values {
                    Value::Array(values) => values.as_mut_slice(),
                    other => std::slice::from_mut(other),
                };
                for holder in values {
                    if key == "exception" {
                        exceptions.extend(frames(holder));
                    } else if holder.get("crashed").and_then(Value::as_bool) == Some(true) {
                        crashed.extend(frames(holder));
                    } else {
                        threads.extend(frames(holder));
                    }
                }
            }
            _ => {}
        }
    }
    threads.extend(crashed);
    threads.extend(event);
    threads.extend(exceptions);
    threads
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
