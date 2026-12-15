-- Saved investigations are scoped to a project, like traces. No raw span payloads.
create table saved_agent_reports (
    id uuid primary key,
    project_id bigint not null references projects(id) on delete cascade,
    created_by uuid references users(id) on delete set null,
    created_at timestamptz not null default now(),
    snapshot jsonb not null
);
create index saved_agent_reports_recent on saved_agent_reports(project_id, created_at desc);
