-- Both consumers of the outbox look up an issue's other rows: triage to hand out one item per
-- issue however often it reopened, alerting to hold back a flapping one.
create index notifications_issue_idx on notifications (issue_id, id);
