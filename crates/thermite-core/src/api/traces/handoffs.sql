-- A span ID is unique only within a project and trace.
with handoffs as (
    select p.service as caller, c.service as callee, c.trace_id, c.name, c.failed,
           c.received_at, c.end_ns - c.start_ns as duration_ns,
           c.received_at >= now() - interval '1 hour' as recent
    from trace_spans c join trace_spans p
      on p.project_id=c.project_id and p.trace_id=c.trace_id and p.span_id=c.parent_id
    -- Match Rust str::trim (Unicode White_Space), including non-breaking spaces.
    cross join (values (U&'\0009\000A\000B\000C\000D\0020\0085\00A0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200A\2028\2029\202F\205F\3000')) as trim_chars(ws)
    where c.project_id=$1 and c.received_at >= now() - interval '24 hours'
      and p.received_at >= now() - interval '24 hours'
      and p.service <> c.service
      and btrim(p.service, ws) not in ('', 'unknown') and btrim(c.service, ws) not in ('', 'unknown')
)
