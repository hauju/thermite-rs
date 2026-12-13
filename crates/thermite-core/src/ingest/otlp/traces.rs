//! OTLP/HTTP traces. Persist only bounded labels, timing, IDs and numeric usage.
//! Attributes, events, links and status messages can contain arbitrary user content.
use super::{IngestQuery, accepted, bad_request, is_json, json, proto};
use crate::ingest::{authenticate, credential, decode_body};
use crate::{AppError, AppResult, state::ThermiteState};
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, header},
    response::IntoResponse,
};
use prost::Message;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

const MAX_SPANS: usize = 1024;
type Attributes = BTreeMap<String, Value>;

#[derive(Default, Serialize)]
struct Span {
    trace_id: String,
    span_id: String,
    parent_id: Option<String>,
    service: String,
    name: String,
    start_ns: i64,
    end_ns: i64,
    failed: bool,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    cost_usd: Option<f64>,
    task_number: Option<i64>,
    operation: Option<String>,
    agent: Option<String>,
    provider: Option<String>,
    model: Option<String>,
    tool: Option<String>,
    cached_input_tokens: Option<i64>,
    repairs: Option<i64>,
}

fn invalid() -> AppError {
    bad_request("invalid OTLP span or batch")
}

fn label(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect()
}

fn service(attrs: Attributes) -> String {
    label(
        attrs
            .get("service.name")
            .and_then(Value::as_str)
            .unwrap_or("unknown"),
    )
}

impl Span {
    fn push(mut self, attrs: Attributes, spans: &mut Vec<Self>) -> AppResult<()> {
        self.trace_id = crate::api::traces::valid_id(&self.trace_id, 32).ok_or_else(invalid)?;
        self.span_id = crate::api::traces::valid_id(&self.span_id, 16).ok_or_else(invalid)?;
        if let Some(parent) = &mut self.parent_id {
            *parent = crate::api::traces::valid_id(parent, 16).ok_or_else(invalid)?;
            if *parent == self.span_id {
                return Err(invalid());
            }
        }
        if spans.len() >= MAX_SPANS
            || self.start_ns <= 0
            || self.end_ns < self.start_ns
            || self.name.is_empty()
        {
            return Err(invalid());
        }
        let count = |key| {
            attrs
                .get(key)
                .and_then(Value::as_i64)
                .filter(|n| (0..=1_000_000_000_000).contains(n))
        };
        self.input_tokens =
            count("gen_ai.usage.input_tokens").or_else(|| count("oxidt.agent.input_tokens"));
        self.output_tokens =
            count("gen_ai.usage.output_tokens").or_else(|| count("oxidt.agent.output_tokens"));
        let text = |key| {
            attrs
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .map(label)
                .filter(|s| !s.is_empty())
        };
        self.operation = text("gen_ai.operation.name");
        self.agent = text("gen_ai.agent.name");
        self.provider = text("gen_ai.provider.name");
        self.model = text("gen_ai.response.model").or_else(|| text("gen_ai.request.model"));
        self.tool = text("gen_ai.tool.name");
        self.cached_input_tokens = count("gen_ai.usage.cache_read.input_tokens")
            .or_else(|| count("oxidt.agent.cached_input_tokens"));
        self.repairs = count("oxidt.task.repairs_total");
        self.task_number = count("oxidt.task.number");
        self.cost_usd = attrs
            .get("oxidt.agent.cost_usd")
            .and_then(Value::as_f64)
            .filter(|x| (0.0..=1e9).contains(x));
        spans.push(self);
        Ok(())
    }
}

fn repeated<'a>(object: &'a Value, key: &str) -> AppResult<&'a [Value]> {
    match object.as_object().ok_or_else(invalid)?.get(key) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(rows)) => Ok(rows),
        _ => Err(invalid()),
    }
}

fn from_json(body: &[u8]) -> AppResult<Vec<Span>> {
    let root: Value = serde_json::from_slice(body).map_err(bad_request)?;
    let mut spans = Vec::new();
    for resource in repeated(&root, "resourceSpans")? {
        let service = service(json::attributes(resource["resource"].get("attributes")));
        for scope in repeated(resource, "scopeSpans")? {
            for s in repeated(scope, "spans")? {
                let time = |key| {
                    json::nanos(s, key)
                        .and_then(|n| i64::try_from(n).ok())
                        .ok_or_else(invalid)
                };
                let parent_id = match s.get("parentSpanId") {
                    None | Some(Value::Null) => None,
                    Some(p) if p == "" => None,
                    Some(p) => Some(p.as_str().ok_or_else(invalid)?.to_owned()),
                };
                Span {
                    trace_id: s["traceId"].as_str().ok_or_else(invalid)?.into(),
                    span_id: s["spanId"].as_str().ok_or_else(invalid)?.into(),
                    parent_id,
                    service: service.clone(),
                    name: label(s["name"].as_str().ok_or_else(invalid)?),
                    start_ns: time("startTimeUnixNano")?,
                    end_ns: time("endTimeUnixNano")?,
                    failed: s["status"]["code"] == 2 || s["status"]["code"] == "STATUS_CODE_ERROR",
                    ..Span::default()
                }
                .push(json::attributes(s.get("attributes")), &mut spans)?;
            }
        }
    }
    Ok(spans)
}

// Only the fields used from opentelemetry/proto/trace/v1/trace.proto.
#[derive(Clone, PartialEq, Message)]
struct WireSpan {
    #[prost(bytes, tag = "1")]
    trace_id: Vec<u8>,
    #[prost(bytes, tag = "2")]
    span_id: Vec<u8>,
    #[prost(bytes, tag = "4")]
    parent_id: Vec<u8>,
    #[prost(string, tag = "5")]
    name: String,
    #[prost(fixed64, tag = "7")]
    start: u64,
    #[prost(fixed64, tag = "8")]
    end: u64,
    #[prost(message, repeated, tag = "9")]
    attributes: Vec<proto::KeyValueMessage>,
    #[prost(message, optional, tag = "15")]
    status: Option<Status>,
}

#[derive(Clone, PartialEq, Message)]
struct Status {
    #[prost(int32, tag = "3")]
    code: i32,
}

fn from_proto(body: &[u8]) -> AppResult<Vec<Span>> {
    let mut spans = Vec::new();
    let mut buf = Bytes::copy_from_slice(body);
    for mut resource in proto::fields(&mut buf, 1, 64).map_err(bad_request)? {
        let fields = proto::tagged_fields(&mut resource, 64).map_err(bad_request)?;
        let mut service = "unknown".to_owned();
        if let Some((_, data)) = fields.iter().find(|(tag, _)| *tag == 1) {
            let resource = proto::ResourceMessage::decode(data.clone()).map_err(bad_request)?;
            service = self::service(super::attributes(&resource.attributes));
        }
        for (tag, mut scope) in fields {
            if tag != 2 {
                continue;
            }
            for data in proto::fields(&mut scope, 2, MAX_SPANS + 2).map_err(bad_request)? {
                let s = WireSpan::decode(data).map_err(bad_request)?;
                if s.trace_id.len() != 16
                    || s.span_id.len() != 8
                    || !matches!(s.parent_id.len(), 0 | 8)
                {
                    return Err(invalid());
                }
                Span {
                    trace_id: proto::hex(&s.trace_id).ok_or_else(invalid)?,
                    span_id: proto::hex(&s.span_id).ok_or_else(invalid)?,
                    parent_id: proto::hex(&s.parent_id),
                    name: label(&s.name),
                    service: service.clone(),
                    start_ns: s.start.try_into().map_err(bad_request)?,
                    end_ns: s.end.try_into().map_err(bad_request)?,
                    failed: s.status.is_some_and(|s| s.code == 2),
                    ..Span::default()
                }
                .push(super::attributes(&s.attributes), &mut spans)?;
            }
        }
    }
    Ok(spans)
}

pub async fn endpoint(
    State(state): State<ThermiteState>,
    Path(project_id): Path<i64>,
    Query(query): Query<IngestQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> AppResult<impl IntoResponse> {
    // The shared exporter sends the project's DSN public key as its bearer token.
    let key = credential(&query, &headers)
        .or_else(|| {
            headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer "))
                .map(str::to_owned)
        })
        .ok_or_else(|| AppError::Unauthorized("missing sentry_key".into()))?;
    let project = authenticate(&state, project_id, &key).await?;
    if let Some(retry_after) = state.trace_limiter.exhausted(project.id) {
        return Err(AppError::RateLimited { retry_after });
    }
    let limit = state.config.max_envelope_bytes.min(2 * 1024 * 1024);
    let body = decode_body(limit, &headers, &body)?;
    let json = is_json(&headers, &body);
    let spans = if json {
        from_json(&body)?
    } else {
        from_proto(&body)?
    };
    if spans.is_empty() {
        return Ok(accepted(json));
    }
    state
        .trace_limiter
        .check_batch(project.id, spans.len() as u32)
        .map_err(|retry_after| AppError::RateLimited { retry_after })?;
    sqlx::query("insert into trace_spans
        (project_id,trace_id,span_id,parent_id,service,name,start_ns,end_ns,failed,input_tokens,output_tokens,cost_usd,task_number,
         operation,agent,provider,model,tool,cached_input_tokens,repairs)
        select $1, s.* from jsonb_to_recordset($2) as s(trace_id text,span_id text,parent_id text,
        service text,name text,start_ns bigint,end_ns bigint,failed boolean,input_tokens bigint,
        output_tokens bigint,cost_usd float8,task_number bigint,
        operation text,agent text,provider text,model text,tool text,cached_input_tokens bigint,repairs bigint)
        order by trace_id,span_id on conflict do nothing")
        .bind(project.id).bind(sqlx::types::Json(spans)).execute(&state.db).await?;
    Ok(accepted(json))
}
