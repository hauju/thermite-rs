-- Every replica locks this row before sweeping. A null timestamp means the first sweep
-- has no earlier observation to compare against.
create table monitor_sweep_state (
    id            int primary key default 1 check (id = 1),
    last_sweep_at timestamptz
);

insert into monitor_sweep_state default values;

-- A run that crashed, or whose closing check-in was lost, stays 'in_progress' forever. Starts up
-- to this time are history: they neither excuse nor time out a later run.
alter table monitors add column runs_settled_at timestamptz;
