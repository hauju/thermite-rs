-- Only named metadata from the span allowlist. No request or response bodies.
alter table trace_spans
    add column operation text,
    add column agent text,
    add column provider text,
    add column model text,
    add column tool text,
    add column cached_input_tokens bigint,
    add column repairs bigint;

-- One run per trace. Count only spans received in the same window for every
-- metric so longer retention of failed traces cannot skew the comparison.
create view agent_runs_24h as
select project_id, trace_id,
       coalesce(min(agent) filter (where parent_id is null),
                min(name) filter (where parent_id is null), min(agent), min(name)) as name,
       max(end_ns) - min(start_ns) as duration_ns, bool_or(failed) as failed,
       sum(input_tokens)::bigint as input_tokens, sum(output_tokens)::bigint as output_tokens,
       sum(cached_input_tokens)::bigint as cached_input_tokens, sum(cost_usd) as cost_usd
  from trace_spans
 where received_at >= now() - interval '24 hours'
 group by project_id, trace_id
having bool_or(operation is not null or agent is not null or model is not null or tool is not null
               or input_tokens is not null or output_tokens is not null or cost_usd is not null
               or task_number is not null or name = 'crew.delegate' or name like 'oxidt.agent.%');
