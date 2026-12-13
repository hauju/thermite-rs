-- Trace IDs come from clients. They are unique only within a project.
create table trace_spans (
    project_id bigint not null references projects(id) on delete cascade,
    trace_id text not null,
    span_id text not null,
    parent_id text,
    service text not null,
    name text not null,
    start_ns bigint not null,
    end_ns bigint not null,
    failed boolean not null,
    input_tokens bigint,
    output_tokens bigint,
    cost_usd double precision,
    task_number bigint,
    received_at timestamptz not null default now(),
    primary key (project_id, trace_id, span_id)
);

create index events_trace on events(project_id, lower(data #>> '{contexts,trace,trace_id}'))
    where length(data #>> '{contexts,trace,trace_id}') = 32;

-- Late children and retried batches must not double-count usage.
create view trace_summaries as
select project_id, trace_id,
       coalesce(min(name) filter (where parent_id is null), min(name)) as name,
       min(start_ns) as start_ns, max(end_ns) as end_ns,
       max(received_at) as last_seen, count(*) as spans, bool_or(failed) as failed,
       sum(input_tokens)::bigint as input_tokens, sum(output_tokens)::bigint as output_tokens,
       sum(cost_usd) as cost_usd
  from trace_spans
 group by project_id, trace_id;
