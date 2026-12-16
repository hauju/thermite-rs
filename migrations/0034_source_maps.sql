-- Source maps uploaded by a JavaScript build, keyed by the debug ID the bundler stamped into both
-- the bundle and its map. Both files are stored zstd-compressed.
create table source_maps (
    project_id bigint not null references projects(id) on delete cascade,
    debug_id uuid not null,
    map bytea not null,
    -- The bundle itself, which is where a minified function name is looked up.
    minified bytea,
    stored_bytes bigint not null
        generated always as (octet_length(map) + coalesce(octet_length(minified), 0)) stored,
    uploaded_at timestamptz not null default now(),
    -- Moved at most daily. Retention drops maps nothing has needed for a while, not old ones: a
    -- release that has been live for a year still needs its map.
    last_used_at timestamptz not null default now(),
    primary key (project_id, debug_id)
);
alter table source_maps alter column map set storage external;
alter table source_maps alter column minified set storage external;

-- Pieces of an upload between "here is a chunk" and "assemble them". In the database rather than in
-- memory because the two requests can reach different replicas.
create table upload_chunks (
    org_id bigint not null references organizations(id) on delete cascade,
    sha1 bytea not null,
    data bytea not null,
    created_at timestamptz not null default now(),
    primary key (org_id, sha1)
);
alter table upload_chunks alter column data set storage external;
create index upload_chunks_age on upload_chunks(created_at);
