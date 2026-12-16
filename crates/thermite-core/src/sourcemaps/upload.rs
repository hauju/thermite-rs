//! The upload protocol `sentry-cli` and the Sentry bundler plugins speak, recorded from
//! `sentry-cli` 2.58 and `@sentry/vite-plugin` 11:
//!
//! 1. `GET …/chunk-upload/` — how big a chunk may be and where to send it.
//! 2. `POST …/artifactbundle/assemble/` — "I have this bundle, in these chunks." Answered with the
//!    chunks still missing.
//! 3. `POST …/chunk-upload/` — the chunks, as multipart files.
//! 4. `POST …/artifactbundle/assemble/` again, which now has everything.
//!
//! A bundle is taken apart inside that last request, so a broken map fails the build that made it.

use axum::extract::{DefaultBodyLimit, Multipart, State};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};

use super::bundle;
use crate::api::OrgId;
use crate::error::{AppError, AppResult};
use crate::protocol::compression::{self, DecodeError};
use crate::state::ThermiteState;

const CHUNK_BYTES: usize = 8 * 1024 * 1024;
/// One, so a request never holds more than a chunk in memory.
const CHUNKS_PER_REQUEST: usize = 1;
/// A chunk that gzip could not shrink, plus the multipart framing around it.
const MAX_REQUEST_BYTES: usize = CHUNK_BYTES + 1024 * 1024;
/// One bundle as uploaded. It is held in memory while it is read.
const MAX_BUNDLE_BYTES: i64 = 128 * 1024 * 1024;
/// Chunks an organization may have waiting to be assembled.
const MAX_STAGED_BYTES: i64 = 4 * MAX_BUNDLE_BYTES;

/// Compressed maps kept per project. Past it, the ones unused for longest go.
const MAX_STORED_BYTES: i64 = 512 * 1024 * 1024;

pub fn routes() -> Router<ThermiteState> {
    Router::new()
        .route(
            "/api/0/organizations/{organization}/chunk-upload/",
            get(options).post(upload),
        )
        .route(
            "/api/0/organizations/{organization}/artifactbundle/assemble/",
            post(assemble),
        )
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
}

async fn options(State(state): State<ThermiteState>, uri: axum::http::Uri) -> Json<Value> {
    Json(json!({
        "url": format!("{}{}", state.config.base_url, uri.path()),
        "chunkSize": CHUNK_BYTES,
        "chunksPerRequest": CHUNKS_PER_REQUEST,
        "maxRequestSize": MAX_REQUEST_BYTES,
        "maxFileSize": MAX_BUNDLE_BYTES,
        "concurrency": 4,
        "hashAlgorithm": "sha1",
        "compression": ["gzip"],
        // `release_files` is a method this server does not have, and `sentry-cli` 2 never calls it
        // when bundles are accepted. But without it listed, it decides chunks are unsupported.
        "accept": ["release_files", "artifact_bundles", "artifact_bundles_v2"],
    }))
}

async fn upload(
    Extension(org): Extension<OrgId>,
    State(state): State<ThermiteState>,
    mut form: Multipart,
) -> AppResult<()> {
    let mut received = 0;

    while let Some(field) = form.next_field().await.map_err(bad_form)? {
        let encoding = match field.name() {
            Some("file") => None,
            Some("file_gzip") => Some("gzip"),
            _ => continue,
        };
        received += 1;
        if received > CHUNKS_PER_REQUEST {
            return Err(AppError::BadRequest(
                "too many chunks in one request".into(),
            ));
        }

        let body = field.bytes().await.map_err(bad_form)?;
        let chunk = compression::decode(&body, encoding, CHUNK_BYTES).map_err(|e| match e {
            DecodeError::TooLarge { .. } => AppError::PayloadTooLarge,
            other => AppError::BadRequest(other.to_string()),
        })?;
        stage(&state, org, &chunk).await?;
    }

    Ok(())
}

/// Keeps a chunk until its bundle is assembled, under its own hash rather than the one claimed.
async fn stage(state: &ThermiteState, org: OrgId, chunk: &[u8]) -> AppResult<()> {
    // A cancelled build leaves its chunks behind, and they must not use up the next one's room.
    sqlx::query(
        "delete from upload_chunks where org_id = $1 and created_at < now() - interval '1 hour'",
    )
    .bind(org.0)
    .execute(&state.db)
    .await?;

    let stored = sqlx::query(
        "insert into upload_chunks (org_id, sha1, data)
         select $1, $2, $3
          where (select coalesce(sum(octet_length(data)), 0)
                   from upload_chunks where org_id = $1) < $4
         on conflict (org_id, sha1) do update set created_at = now()",
    )
    .bind(org.0)
    .bind(Sha1::digest(chunk).to_vec())
    .bind(chunk)
    .bind(MAX_STAGED_BYTES)
    .execute(&state.db)
    .await?
    .rows_affected();

    if stored == 0 {
        return Err(AppError::BadRequest(
            "too many unfinished uploads in this organization: try again in an hour".into(),
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
struct Assemble {
    checksum: String,
    chunks: Vec<String>,
    #[serde(default)]
    projects: Vec<String>,
}

async fn assemble(
    Extension(org): Extension<OrgId>,
    State(state): State<ThermiteState>,
    Json(request): Json<Assemble>,
) -> AppResult<Json<Value>> {
    if request.projects.is_empty() {
        return Err(AppError::BadRequest("name the project to upload to".into()));
    }
    let mut projects = Vec::new();
    for slug in &request.projects {
        match org.project(&state.db, slug).await {
            Ok(id) => projects.push(id),
            Err(AppError::NotFound) => {
                return Err(AppError::BadRequest(format!(
                    "there is no project {slug:?} in this organization"
                )));
            }
            Err(other) => return Err(other),
        }
    }

    let checksum = digest(&request.checksum)?;
    let chunks = request
        .chunks
        .iter()
        .map(|chunk| digest(chunk))
        .collect::<AppResult<Vec<_>>>()?;

    let known: Vec<(Vec<u8>, i64)> = sqlx::query_as(
        "select sha1, octet_length(data)::bigint from upload_chunks
          where org_id = $1 and sha1 = any($2)",
    )
    .bind(org.0)
    .bind(&chunks)
    .fetch_all(&state.db)
    .await?;

    let mut bytes = 0;
    let mut missing = Vec::new();
    for (chunk, name) in chunks.iter().zip(&request.chunks) {
        match known.iter().find(|(sha1, _)| sha1 == chunk) {
            Some((_, size)) => bytes += size,
            None => missing.push(name),
        }
    }
    if !missing.is_empty() {
        return Ok(Json(
            json!({ "state": "not_found", "missingChunks": missing }),
        ));
    }
    if bytes > MAX_BUNDLE_BYTES {
        return Ok(failed(&format!(
            "the bundle is larger than {} MB: upload it in parts",
            MAX_BUNDLE_BYTES / 1024 / 1024
        )));
    }

    // One at a time: both the bundle and what is unpacked from it are held in memory.
    let _turn = state.source_maps.assembling.acquire().await;

    let mut whole = Vec::with_capacity(bytes as usize);
    for chunk in &chunks {
        let data: Option<Vec<u8>> =
            sqlx::query_scalar("select data from upload_chunks where org_id = $1 and sha1 = $2")
                .bind(org.0)
                .bind(chunk)
                .fetch_optional(&state.db)
                .await?;
        whole.extend(data.unwrap_or_default());
    }
    if Sha1::digest(&whole).to_vec() != checksum {
        return Ok(failed("the chunks do not add up to the checksum"));
    }

    // A panic in a parser counts as an unreadable bundle, not as a dropped connection.
    let read = tokio::task::spawn_blocking(move || bundle::read(&whole))
        .await
        .unwrap_or_else(|_| Err("the bundle could not be read".into()));

    // Finished with either way: a retry of a broken bundle sends a different one.
    sqlx::query("delete from upload_chunks where org_id = $1 and sha1 = any($2)")
        .bind(org.0)
        .bind(&chunks)
        .execute(&state.db)
        .await?;

    let artifacts = match read {
        Ok(artifacts) => artifacts,
        Err(reason) => return Ok(failed(&reason)),
    };
    for project_id in projects {
        store(&state, project_id, &artifacts).await?;
    }
    Ok(Json(json!({ "state": "ok", "missingChunks": [] })))
}

async fn store(
    state: &ThermiteState,
    project_id: i64,
    artifacts: &[bundle::Artifact],
) -> AppResult<()> {
    let mut tx = state.db.begin().await?;

    for artifact in artifacts {
        sqlx::query(
            "insert into source_maps (project_id, debug_id, map, minified)
             values ($1, $2, $3, $4)
             on conflict (project_id, debug_id) do update
                 set map = excluded.map, minified = excluded.minified, uploaded_at = now()",
        )
        .bind(project_id)
        .bind(artifact.debug_id)
        .bind(&artifact.map)
        .bind(&artifact.minified)
        .execute(&mut *tx)
        .await?;
    }

    let evicted = evict(&mut tx, project_id, MAX_STORED_BYTES).await?;

    tx.commit().await?;
    tracing::info!(
        project_id,
        maps = artifacts.len(),
        evicted,
        "stored source maps"
    );
    Ok(())
}

/// Drops the project's maps beyond `keep` bytes, the ones uploaded or needed longest ago first.
pub async fn evict(conn: &mut sqlx::PgConnection, project_id: i64, keep: i64) -> AppResult<u64> {
    Ok(sqlx::query(
        "delete from source_maps where project_id = $1 and debug_id in (
             select debug_id from (
                 select debug_id,
                        sum(stored_bytes) over (
                            order by greatest(uploaded_at, last_used_at) desc, debug_id
                        ) as running_total
                   from source_maps where project_id = $1
             ) ranked where running_total > $2
         )",
    )
    .bind(project_id)
    .bind(keep)
    .execute(conn)
    .await?
    .rows_affected())
}

fn failed(reason: &str) -> Json<Value> {
    Json(json!({ "state": "error", "missingChunks": [], "detail": reason }))
}

fn bad_form(error: axum::extract::multipart::MultipartError) -> AppError {
    if error.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
        return AppError::PayloadTooLarge;
    }
    AppError::BadRequest(error.body_text())
}

/// A SHA-1 as the protocol writes it: forty hex digits.
fn digest(hex: &str) -> AppResult<Vec<u8>> {
    let bytes = hex.as_bytes();
    if bytes.len() != 40 || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return Err(AppError::BadRequest(format!("{hex:?} is not a SHA-1")));
    }
    Ok(bytes
        .chunks(2)
        .filter_map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect())
}
