-- Receipt times, not client clocks. Each criterion can match a different span.
with in_window as not materialized (
    select * from trace_spans where project_id=$1 and received_at >= $2 and received_at < $3
), scoped as not materialized (
    select * from in_window
    where ($4::text is null and $5::text is null and $6::text is null and not $7)
       or trace_id in (
           select trace_id from in_window group by trace_id
           having ($4 is null or bool_or(service=$4))
              and ($5 is null or bool_or(model=$5))
              and ($6 is null or bool_or(tool=$6))
              and (not $7 or bool_or(failed))
       )
)
