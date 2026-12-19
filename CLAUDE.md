# CLAUDE.md

## Project Overview

Thermite is a self-hosted error tracker that speaks Sentry's wire protocol. Unmodified Sentry SDKs
report into it, events are grouped into issues, and both a server-rendered dashboard and an MCP
server read the same data — so a coding agent can diagnose a bug with the same information a human
sees.

Built on Topcoat 0.12.1 (Rust, server-rendered — there is no WASM client and no `dx`), PostgreSQL
and rmcp. Thermite is its own identity provider: sign-in needs no external IdP.

## Commands

```sh
docker compose up -d          # PostgreSQL :5433 + Mailpit    (just init; skip if .env points at a running Postgres)
just bootstrap                # .env with a fresh SESSION_SECRET
just serve                    # topcoat dev on :3000, rebuilds on change

just check                    # cargo fmt + topcoat fmt (formats inside view!) + clippy + tests
just prepare                  # regenerate .sqlx after changing app SQL
just safelist                 # regenerate the oxidt-auth Tailwind safelist after a bump
```

`just serve` needs `cargo install topcoat-cli --version 0.12.1 --locked`. `BASE_URL` in `.env` must
be the origin the dev server is actually reached at (`.env.example` uses the portless
`https://thermite-rs.localhost`; plain `just serve` is `http://localhost:3000`): sign-in checks
request origins against it.

CI runs the same commands as `just check`, plus `cargo machete`, `cargo audit`, a wasm clippy of `thermite-sdk` and the
`schema` job. Tailwind must be compiled first (`bun install`, `just tw`) — `asset!` needs the
stylesheet to exist, so clippy fails without it.

## Architecture

### Workspace layout

```
src/web/                Topcoat pages; the module tree is the URL tree
src/server/             axum stack: auth, OAuth, MCP, ingest mounting, sweepers
crates/thermite-core/   ingest, grouping, digest, and the queries everything reads
crates/thermite-sdk/    the reporting client, for thermite itself and any app that adopts it
migrations/             one sequence for the whole workspace
```

Auth (local sign-in, sessions, the login page), crypto and smtp come from
[oxidt-kit](https://github.com/oxidt/oxidt-kit) as pinned git dependencies
(`auth = { package = "oxidt-auth", ... }` — renamed so call sites stay `auth::`). Thermite embeds
`auth::topcoat::local_login_page` for sign-in. If a hosted user reloads while terms are pending,
the shared `ferriskey_login_page` widget reopens just the terms step on the same local auth router.
OAuth consent and web pages both require `UserSession::data()` to succeed. Sign-in emails use the
login locale (English or German) and share the alert email layout in `src/server/email.rs`.

**`thermite-core` knows nothing about sessions, OAuth or rendering.** It exposes three routers and the
application decides how each is exposed:

- `ingest_routes` — authenticates with a DSN public key and must stay reachable by anything on the
  internet. No session, no API key, no CSRF.
- `api_routes` — ships **unauthenticated** from the crate. `src/server/thermite.rs` wraps it in the
  same `ApiAuth` check as the rest of the app. Inverting this would drag sessions and OAuth into the
  ingest crate.
- `source_map_routes` — the same arrangement for source map uploads (see "Source maps").

Everything that reads issues — the REST API, the MCP tools, the dashboard pages — calls the same
functions in `thermite_core::api::*`. There is no second implementation to drift.

### Authentication

Thermite is its own identity provider: `src/server/router.rs` mounts `auth::local_auth_router`
(`/auth/session/*`, `/auth/passkey/*`, `/auth/logout`). It needs at least one way in: the admin
credential (`THERMITE_ADMIN_EMAIL` + `THERMITE_ADMIN_PASSWORD`, both or neither) or SMTP for an
emailed code. Neither is a boot error naming what to set (`config::check_sign_in`, a pure function
with tests). FerrisKey OIDC was supported once and is gone; `FERRISKEY_*` is no longer read.

Four things to preserve:

- **The admin password is hashed once at boot and the plaintext is dropped** (`crypto::hash_secret`
  into `Secrets`). Nothing about the credential reaches the database; oxidt-auth creates the user row
  on the first successful sign-in, exactly as a verified OTP does. A `true` from
  `AuthUserStore::verify_password` is authorization by itself, so it must answer for that one
  address and no other.
- **A non-matching address is still verified, against a dummy hash** computed at boot. Argon2 takes
  long enough that returning early would tell an attacker which address the operator configured.
- **A bearer token is a credential only when it is an `oat_` key** (`api_auth.rs`): with no
  identity provider there is no issuer to trust, so a JWT is not checked at all. The OAuth flow
  issues `oat_` tokens, so claude.ai is unaffected.
- **SMTP is optional everywhere else too.** `AppEmailSender` exists only when `config.smtp` does,
  and `alerts.rs` warns once per claimed alert when a recipient is configured but no transport is —
  settling the row silently would be indistinguishable from an instance nobody configured alerting
  on. Webhooks are unaffected.

Thermite is its own WebAuthn Relying Party (`auth/local-login` implies `passkey-rp`):
`src/server/passkey_store.rs` over `user_passkeys`, RP ID derived from `BASE_URL`'s host, so moving
the instance to another hostname invalidates enrolled passkeys. Passkeys are enrolled and removed on
`/settings` (`assets/js/passkey-enroll.js` runs the ceremony); one enrolled after the first login is
what turns the admin password into a fallback.

### Organizations

Every project belongs to one organization. `0028` puts pre-upgrade projects and keys in
`instance` (id 1). `0029` retains a single owner and makes the other operators
admins. On a fresh database the reserved org starts empty.

- **Claim an ownerless instance.** Sign in on that instance with `THERMITE_ADMIN_EMAIL`
  and `THERMITE_ADMIN_PASSWORD`, select `instance`, then mint the org-1 key in Settings
  for managed agents. Only a successful password sign-in claims it when configured.
  Without an admin credential, the first account ever registered claims it during signup,
  subject to any allowlists. Both paths lock org 1 and preserve any existing owner.

- **Default to personal.** `web::ctx::user` reloads memberships on every request. An absent or
  stale selection resolves to the account's personal org, even if a team predates it. Picking
  the first row could send a new project's data to someone else's team. Personal slugs use the
  email local part with numeric suffixes on collision so agents can type `org/slug`. The unique
  owner reference and CHECK identify a personal org, never its spelling. Remove the empty
  personal org before deleting a user in SQL, since it cannot survive without its owner.
  `0032` retires the shared demo account and isolates any personal projects in an org with
  no members, clears their alert destinations and removes all their DSN keys. Pages and
  OAuth consent retry `org::personal` if setup failed. A deleted user is signed out.
- **Joining takes consent.** Owners and admins invite by email without looking up an account.
  Store only the hash of the random token. Show the link once and email it when SMTP is set.
  GET on `/invite/{token}` only previews it because mail scanners follow links. The signed-in
  recipient's POST consumes it and adds membership in one statement. Replacement, revocation
  and seven-day expiry all invalidate the old link. Keep tokens out of logs and analytics.
  The shared limits are 10 invites per sender across teams and 30 per team per rolling hour,
  including replacements. `0030` binds each invitation to its latest sender. Leaving or dropping
  below admin cancels all their links. Losing ownership also cancels admin links, including
  on transfer. Ending membership clears that org's OAuth approvals.
- **Invitations open registration for one generation.** Only a live link from an account that
  registered independently can admit its address through the usual email verification flow.
  Invite-joined accounts can still invite existing users. `0031` records `users.joined_via_invite`
  at account creation. Prior accounts, the operator and allowlisted signups are independent.
  `is_invited` checks eligibility without spending quota. The insert transaction locks a qualifying
  invitation and reserves one of 30 invite-based registrations per instance per rolling hour.
  The unique `instance_bootstrap` insert serializes first signup in the account transaction.
  `0032` seeds it before retiring demo so deleting the last account cannot reopen signup.
  A configured admin credential closes unrestricted first signup even on a fresh instance.
- **A user can own three teams** in addition to their personal org. Creation and incoming
  transfers lock the recipient's user row before counting. Creation also costs one of three
  slots per user per rolling hour, even if the team is later deleted. `rate_limit::check_n`
  serializes reservations by key in PostgreSQL for teams, invitations, registrations and mail.
  Other shared routes retain fixed windows. Ingest has its own limiter.
- **Ownership changes atomically.** Personal orgs stay solo and cannot be left or deleted.
  Team changes lock the org and recheck the actor. An owner may propose one transfer at a time
  in Settings and cancel it. The named member has seven days to accept or decline. Membership
  removal cancels the proposal. Only acceptance checks the team cap and swaps roles, demoting
  the old owner to admin first to respect the single-owner index.
  Only the owner can change admins or delete an empty team. Keep `instance` for the feed.
- **Scope every read and write**, including by-id lookups, project navigation and dashboard
  trace aggregates. REST takes one `OrgId`. With multiple grants MCP requires an explicit
  organization or `org/slug`, except for unqualified `list_projects`, `pending_triage` and
  `fix_record`, which group results by org. Roles come from live membership. Only admins and
  owners can configure projects or see routing, since webhook URLs may contain credentials.
- **One secret can have several grants.** Revoking a grant leaves its siblings intact.
  Removing a member revokes their keys in that org in the same transaction, or rejoining
  would revive old credentials. OAuth rechecks membership at consent and exchange. First use
  is per user, client id and org, since approval for a personal project says nothing about a team.

### Pages (Topcoat)

`src/web.rs` is the Topcoat router, mounted as the axum fallback in `main.rs` and passed through
`server::router::build`, so pages see the same tower-sessions session the auth routes write. The
module tree is the URL tree: `web/projects/project_slug.rs` serves `/projects/{slug}`
(`module_param!`), `web/home.rs` serves `/` (`segment!(kind = Group)`).

- **Who is asking** comes from `web::ctx`. Anonymous requests to `require_user` redirect to
  `/login?redirect_url=…`. The data functions in `errors_data.rs` use `user` or `reader` and
  take the proof as an argument — a `Reader` for the reads that may serve a visitor, the signed-in
  `LoggedInData` for everything else — so a page cannot call one without deciding first.
- **Writes are form POSTs** to `#[route(POST "./…")]` handlers that redirect back with a flash
  (`ctx::done`); `ui::flash_toast` shows it once. Invite creation renders the link directly so the
  database-backed session never holds its plaintext. No page depends on JavaScript to work: the
  scripts in `assets/js/` only add conveniences (the ⌘K palette falls back to a GET form on
  `/jump`).
- **State lives in the URL**: the issue board's filters and page, the issue page's `?event=N`.
- **Assets** are `asset!`-declared and served content-hashed under `/_topcoat/assets/` from the
  bundle next to the binary (`topcoat asset bundle`). The service worker caches only that prefix:
  the runtime's page reruns are plain GETs and must never come from cache.
- `view!` gotchas: big pages end with `.boxed()` (debug-build stack); a handler named like a local
  (`page`, `status`) turns the local into a unit struct — name handlers distinctly; `topcoat fmt`
  can add a trailing comma inside a macro call in a view, so build `json!` values outside it; the
  issue page needs `#![recursion_limit = "256"]`.

`thermite-core` is a server-only dependency; `src/models/errors.rs` holds the plain view models the
pages render, converted from its types.

### Ingest

`POST /api/{project_id}/envelope/` and `/store/`. `project_id` must be an integer; SDKs parse it out
of the DSN path. Credentials resolve from `?sentry_key=`, then `X-Sentry-Auth`, then a `dsn` envelope
header — browser SDKs cannot always set request headers. Bodies may be `identity`, `gzip`, `deflate`,
`zstd` or `br`; `Content-Type` is ignored because sentry-rust sends none.

**Ingest is synchronous by design.** It authenticates, parses, groups and writes to Postgres *before*
acknowledging the SDK. Nothing is buffered outside the database, so no accepted event is lost to a
crash, and a slow database backpressures the SDK (which already buffers and retries). Do not
"optimise" this into an ack-then-digest channel without a measured reason — it trades away the
no-loss property.

**Authentication strictly precedes decoding and parsing**, and that ordering is load-bearing. The
`dsn` envelope header is a credential source, but it sits on the envelope's *first line*, so
`dsn_key_from_prefix` decodes only `PREAUTH_PREFIX_BYTES` (8 KiB) to recover it — never the whole
body, and never the item list. Parsing first, as an obvious reading of "the dsn header can only be
consulted after parsing" suggests, lets an unauthenticated request expand a ~20 KB compressed body
into a multi-gigabyte item list for *any* project id, valid or not. For the same reason
`envelope::parse` caps items at `MAX_ITEMS`: the item list is the parser's only unbounded
allocation. A prefix that fails to decode or carries no DSN is a `401`, never a fall-back to
decoding the rest.

Non-event envelope items (transactions, logs, attachments) are **accepted and dropped** with a
`200`. Rejecting an envelope because it contains one would break every real SDK. Three exceptions
are routed to their own subsystems: `check_in` to `thermite_core::monitors` (see "Cron
monitoring"), `session` / `sessions` to `thermite_core::ingest::sessions` (see "Release health"),
and `client_report` to the outcome rollup (see below).

**Every drop is counted.** `thermite_core::ingest::outcomes` records what happened to each request
into the `ingest_outcomes` rollup (`accepted` / `over_quota` / `invalid` / `unsupported:{type}` /
`client_discarded:{reason}`, per project per hour, bucketed on arrival), and the stats API
surfaces the non-accepted outcomes as the "dropped" figures — a drop that leaves no trace is
indistinguishable from an SDK that never sent anything. Counts accumulate per request and flush
once (including on the 429 paths); the pre-body `exhausted()` rejection records its outcome too,
one constant-cost upsert. Sessions deliberately carry no outcome: routine session flushes would
drown the drop counts in noise.

Two of the kinds carry a detail after the colon, because the bare count cannot be acted on — an
SDK flushing transactions thermite does not store is nothing to fix, an SDK whose queue is
overflowing is. Both details come off the wire, so both map through a fixed set with an `other`
catch-all: the outcome is part of this rollup's primary key, and an unbounded key is the
cardinality problem `issue_tags` already had to solve.

**A `client_report` is the SDK's own drop counter** (`protocol::client_report`) — events it threw
away before sending, for its own reasons (`queue_overflow`, `network_error`, `before_send`, a
sample rate). It lands in the same rollup as thermite's own drops: an event discarded inside the
SDK is exactly as invisible as one dropped here, and the reason distinguishes them. Only
categories that would have become events here are counted (`error` / `default` / `security`) — a
discarded transaction is no loss for a store that keeps no transactions. Client reports cost no
quota: an SDK reporting its losses must not be charged for saying so.

Response contract: `200` with `{"id": "<32-hex>"}`; `401` + `X-Sentry-Error` for a bad key (SDKs treat
401 as fatal and stop retrying); `429` + `Retry-After` + `X-Sentry-Rate-Limits` when over quota.

**The per-project quota is charged per event item, not per request.** An envelope may carry many
events, so charging per request let one request store hundreds for the price of one — and each of
those mints permanent `issues`/`notifications` rows. Hitting the limit mid-envelope returns `429`
with the events already digested left committed (each digest is its own transaction, and an
accepted event is durable); the SDK retries and its event ids deduplicate. A separate
`exhausted()` pre-check rejects an already-over-quota project *before* the body is decoded, and
deliberately charges nothing — the accounting belongs to the per-event `check()`.

### OTLP logs

`POST /api/{project_id}/otlp/v1/logs` (`thermite_core::ingest::otlp`), for services already
instrumented with OpenTelemetry that will not adopt a second SDK. Same DSN credential, same
per-project quota, same per-IP limiter as the envelope endpoints — `is_ingest_path` has to list it
or the global backstop answers instead, with a plain-text 429 an exporter cannot read.

**A second reader, not a second pipeline.** A record is converted to the Sentry-shaped payload
`digest()` already takes, and nothing past `ingest::otlp::convert` knows an event arrived over
OTLP. Grouping, the rollups, retention, alerting and triage are all the code that was already
there.

Four things to preserve:

- **Only `ERROR` (severity 17) and above becomes an event.** A collector forwards an application's
  whole log stream; the floor is the difference between error tracking and a log sink with one
  issue per line. Dropped records are counted as `unsupported:log` — not reported back as
  `partial_success.rejected_log_records`, which would make every export log a warning.
  A record carrying `exception.type` is an error whatever its severity says.
- **Both encodings are read, by two hand-written readers.** OTLP/JSON is not mechanical proto3
  JSON: camelCase, 64-bit integers as strings, `AnyValue` as a one-key object, and hex trace ids.
  `equivalent_encodings_produce_the_same_records` is what stops the two drifting.
- **The record cap bounds the decode, not the result.** An empty `LogRecord` is two bytes on the
  wire against ~150 in memory, so deriving the whole message would be a 75x amplifier — the same
  problem `envelope::parse` caps with `MAX_ITEMS`. That is why the container messages are walked
  by hand over prost's primitives instead of derived.
- **Attributes become `extra`, never tags.** They are client-controlled and unbounded, and
  `issue_tags` outlives the events it summarises. The one exception is `service.name`, which
  becomes the `component` tag so one collector can fan many services into one project.

What OTel gives up is stack frames: `exception.stacktrace` is one language-specific string with no
structure to recover, so it is kept verbatim in `extra` and the issue's culprit stays empty.

### Infrastructure alerts

`POST /api/{project_id}/alertmanager` (`thermite_core::ingest::alertmanager`) takes Prometheus
Alertmanager webhooks: same DSN credential, quota and `digest()` as everything else. Four things to
preserve:

- **One Alertmanager group is one issue, per alert name.** Keying on the full label set would open
  an issue per pod name. Labels go to `extra`; only the group's labels, `alertname` and `severity`
  are tags.
- **The event id is derived from the labels and `startsAt`**, because Alertmanager repeats a firing
  alert on every `repeat_interval` and group change. A random id would count each repeat.
- **A cleared group resolves its issue, only from `unresolved`.** Without that a later episode
  joins an open issue and queues nothing. The DSN key is public, so the fingerprint is built here
  under an `alertmanager` prefix: a notification can never resolve an application's issue.
- **An incomplete notification resolves nothing** (`truncatedAlerts`, `MAX_ALERTS`, an unreadable
  alert): what is missing may still be firing.

The fixtures in `crates/thermite-core/tests/fixtures/alertmanager` are recordings of 0.35.0.

### Grouping

Ported from Bugsink's `bugsink-v2`. An explicit `fingerprint` wins (with `{{ default }}` substituted,
not taken literally); otherwise the key is the exception type plus its **normalized** value, or the
log message. The last exception in a chain is the one used. Note v2 deliberately dropped `transaction`
from the key — v1 split one bug across every route that could trigger it.

`protocol/normalize.rs` ports Sentry's `parameterization.py` so `10.0.0.5` and `10.0.0.9` group
together. Two upstream deficiencies are fixed and marked in comments: the `duration` pattern matched
a single digit before `s` (so `30s` and `45s` grouped apart), and the `ip` alternatives only partially
consumed compressed IPv6. Do not "restore fidelity" to upstream there.

### Source maps

`thermite_core::sourcemaps` rewrites minified JavaScript frames to original source **at ingest**,
after scrubbing and before `digest()`, so the culprit and every reader see source. Builds upload
with the unmodified `sentry-cli` or bundler plugins to Sentry's own
paths (`/api/0/organizations/{org}/chunk-upload/` and `…/artifactbundle/assemble/`), behind the same
`ApiAuth` as `/api/v1`, with the organization taken from the path. `docs/guides/source-maps.mdx` is
the user guide.

Six things to preserve:

- **Never parse uploaded JavaScript in this process.** Sentry's `symbolic-sourcemapcache` finds
  function names that way, and 1 KB of `((((` overflows its stack, which aborts the server instead of
  failing the upload. `map.rs` infers names from text around map tokens instead, and keeps the
  minified name when unsure: minifiers reuse a letter in every scope, and a wrong name reaches the
  culprit.
- **An event is never lost over its maps.** Every failure stores the frame as it was sent. The work
  that can panic runs on another thread and is given positions, not the payload. Append map problems
  to the SDK's `errors`, once per debug ID, nearest the crash first. Treat the whole array as
  client input when building `EventDetail.processing_errors`. Both sides stop at ten problems.
- **Debug IDs are the only match**, scoped to the project: they are public in every bundle, so a
  lookup across projects would hand out someone's source.
- **Uploading creates no `releases` row.** That order means "first reported", and fix verdicts and
  resolve-in-next-release compare against it; a build that never shipped would settle both.
- **Memory is bounded by estimated decoded size** (`decoded_size`), per map and per event, never by
  file size: a 90 KB map can decode to 200 MB. Events resolve one at a time, and one that waits too
  long is stored minified.
- **Maps are retained by use, not upload date** (`last_used_at`, moved at most daily), because a
  release live for a year still needs its map. A per-project cap evicts the least recently needed.

The fixtures in `crates/thermite-core/tests/fixtures/source_maps` are recordings of the real tools.
Keep `release_files` in the advertised `accept` list: `sentry-cli` 2 abandons chunked uploads
without it, although it never uses the method.

### Triage and agents

Thermite never calls a model. `digest()` writes a `notifications` row **in the same transaction** as
the issue — the outbox pattern, so there is no window where an issue exists but nothing knows to look
at it. One row per new issue or reopen, never per event, so an error storm is one unit of work.

**The queue shows one item per issue**, however many rows it has: the newest unacked one, with the
older ones counted as `reopened`. Keep the rows themselves, because regression counts and alerting
read them. A claim locks the oldest row and leases them all, and later rows stay hidden meanwhile, or
a flapping alert would put two agents on one issue. An ack covers rows up to the id it names, since
an issue that came back during the work is news the agent has not seen. Never decide that by
`created_at`: it is when the ingest transaction began, so a row can commit late with an early time.

Agents claim work with a **lease**, not a flag: a `/loop` firing every 10 minutes while a triage run
takes 12 would otherwise re-diagnose the same issue. An agent that dies releases its work when the
lease expires. Findings come back through `post_analysis` and appear on the issue detail page.

**Triage does not have to stop at a diagnosis.** A project can declare a `repo_url`
(project settings), which rides along on the triage item and `get_issue`; an agent that opens a
pull request hands the link back as `fix_url` on `post_analysis`, and the issue page renders it as
the reviewer's one action. Three things there are load-bearing:

- **Thermite holds no git credential and never calls the host.** It stores a link. An error tracker
  with a write-capable token on the repositories it watches turns every ingest bug into a path to
  the source.
- **`fix_url` must share a host with the project's `repo_url`** (`analyses::check_fix_url`), and a
  project without one cannot accept a fix link at all. The value comes from whatever agent drained
  the queue and is rendered as a trusted link on the issue page. Host rather than full prefix: a
  pull request from a fork is legitimate, and over-tightening only pushes agents to stash the link
  in `metadata`, where nothing checks it.
- **A posted fix does not resolve the issue**, and the tool descriptions say so. Resolving anchors
  `resolved_in_release_id`; doing it against an unmerged fix makes the next event from the
  still-broken deploy read as a regression.

**A person can answer back.** The issue page has a note form; a note is stored as an analysis
with `metadata.kind = "note"` and the user's name as `source`, so an agent reading `get_issue`
sees "not the cache, the retry loop" beside the machine findings. The dashboard renders notes on
the secondary hue and without the confidence or fix affordances.

**A proposed fix is then graded against production** (`api::fixes`), which is the half that
makes the loop worth closing: `pending` while no release has shipped since the fix, `held` when
releases shipped and the issue was in none of them, `regressed` when it came back in a release
first seen after the fix. Per `source`, so it is a per-agent hold rate — an eval signal generated
by production rather than by a benchmark. Three properties to preserve:

- **The verdict is derived on read, never stored.** It needs no ingest-time bookkeeping: `releases`
  is already ordered by first sighting and `issue_tags` already records which releases an issue was
  seen in. A stored verdict would be a fourth rollup to maintain and to invalidate.
- **`pending` is a state, and `hold_rate` is null until something settles.** Scoring an
  undeployed fix as a win is the failure mode this exists to avoid, and a rate over zero samples
  reads as a fact while measuring nothing.
- **It can under-credit but never over-credit.** A release that ships *without* the merge and still
  crashes reads as `regressed`. The alternative — trusting that the next release contains the fix —
  would report fixes as holding while the bug is live, which is the one error that makes a
  scoreboard worse than no scoreboard.

Triage items carry the `release` the error came from. When that is a git SHA, an agent can check out
the revision that actually crashed — diagnosing against the wrong revision produces confident but
wrong answers.

**`managed-agents/` is the reference agent**, as Claude Managed Agents resources synced with
`ant apply` (agent, environment, vault, an hourly deployment, and the lockfile that pins their
ids). It is a plain MCP client of `/mcp` with an `oat_` key held in Anthropic's vault, so nothing
in it touches Thermite's code; `docs/guides/managed-agents.mdx` is the setup guide. The schedule
is its only trigger: Managed Agents has no inbound webhook, and an alert-driven bridge was built
and removed as not worth operating for the latency it bought.

Regressions additionally carry the **regression range**: reopening moves the issue's
`resolved_in_release_id` anchor to `regressed_from_release_id` instead of just clearing it, so the
release the fix was verified against survives as the last known good. Triage items and the issue
detail surface it as `regressed_from_release` (plus `first_seen_release` from the oldest retained
event) — `git diff <good>..<bad>` beats reading the whole repo.

Resolution is release-aware: resolving with `in_next_release` anchors on the newest row in
`releases`, and digest reopens (and queues a regression) only for a release first seen *after* that
anchor, or an event with no release. Releases are ordered by first sighting (`releases.id`), never
by parsing version strings — git SHAs have no order and `1.10` sorts below `1.9`.

### Cron monitoring

`thermite_core::monitors` implements Sentry's check-in protocol: jobs send `check_in` envelope
items to the same ingest endpoint with the same DSN credential, and the monitor is created on
first sighting from the `monitor_config` the SDK carries — nothing is configured twice.

**A missed or overrunning run becomes an ordinary error event**, digested through `digest()` like
any exception. Grouping, the outbox, alert delivery, triage and retention then apply unchanged;
cron monitoring is a new *source* of events, not a second pipeline. The synthetic event carries an
explicit fingerprint (`monitor:{slug}:{missed|timeout}`), so a job broken for a week is one issue,
and a timeout stays distinct from a miss — they point at different bugs.

Six things to preserve:

- **An `in_progress` check-in must not advance `next_due_at`.** It says the job started, not that
  it finished; moving the window would make a job that hangs forever look punctual.
- **`reported_at` is set in the same statement that selects an overdue monitor** (`for update skip
  locked`), so concurrent replicas cannot both report one miss. It is a ten-minute lease: a sweep
  that died before reporting must not silence the monitor.
- **The sweep advances `next_due_at` past a reported failure and clears the lease**, so the *next*
  missed run is reported too rather than the monitor going quiet after one alert. Otherwise an
  issue resolved while the job is still broken would never reopen.
- **An open run within its `max_runtime` is not late**, however far past the margin. Only starts
  after `runs_settled_at` count: a crashed run stays `in_progress` forever.
- **A gap of more than three minutes across all replicas can hide check-ins.** Lock
  `monitor_sweep_state` and advance every overlapping window before recording the sweep.
  That includes runs that were open when the gap began.
- **A check-in with no parseable schedule that names no existing monitor creates nothing.** With
  no schedule there is nothing to be late for, so the row could never alert — it would be junk
  that looks like coverage.

Crontab expressions are evaluated in the monitor's timezone (`chrono-tz`), because cron is
wall-clock: `0 3 * * *` in Berlin is not 03:00 UTC. An unknown timezone falls back to UTC rather
than failing — a typo should shift the window, not silence the monitor.

### Release health

`session` and `sessions` envelope items become counters in `session_counts`
(`thermite_core::ingest::sessions`), never rows. They are the **denominator**: an error count rises
with traffic, so it cannot tell a broken release from a busy one — crash-free rate can.

Four things to preserve:

- **The counting rule** (`protocol::session`) counts only updates an SDK sends *exactly once* per
  session: `init` for the total, and the terminal status for how it ended. A session is reported
  several times as it progresses, so counting every update multiplies the totals — and a row per
  `sid` to deduplicate would be unbounded storage for a number only ever read as a rate.
- **Buckets key on the session's `started`, never on the update that closed it.** A session
  beginning at 10:59 and crashing at 11:01 must land its total and its crash in one bucket, or that
  bucket reports a crash rate above 100%.
- **A session with no release is dropped.** The rollup is keyed on `releases.id`, whose per-project
  cap (`MAX_RELEASES_PER_PROJECT`) is the only thing bounding this table's cardinality.
- **Sessions cost no quota.** The quota is charged per *event* item; making a routine session flush
  eat the error budget would silence the errors it exists to contextualise.

The crash-free rate is `None` below 50 sessions and renders as "not enough data" — one crash in
three sessions is 66.7%, which looks like a catastrophe and measures nothing. There is deliberately
no `environment` dimension (client-controlled and unbounded) and no crash-free *users* (it needs a
distinct-user set, which would put identifiers in a rollup that outlives event retention — the
problem `issue_tags` already had to solve).

### Alerting

`src/server/alerts.rs` is the outbox's *second* consumer: it claims rows via
`thermite_core::alerts::claim` every minute. Only projects in `instance` (id 1) inherit
`THERMITE_ALERT_EMAIL` and `THERMITE_ALERT_WEBHOOK`. Project routing overrides each channel
independently. Other orgs use only their own project settings. Check both claim eligibility
and delivery, or configuring just email could leak a private issue to the global webhook.
Claim and delivery both skip organizations without members, without spending retries.
The loop always spawns, because project routing can appear at runtime; while *nothing* is
configured anywhere, the backlog floor rides along with the clock so enabling alerting later
starts clean. Boot warns if either environment default is set and `instance` has no projects.

- **Project email overrides accept up to five recipients.** Allow 60 recipient sends per
  organization and 60 across all organizations of the current owner per rolling hour, including
  personal projects and retries. Reserve both budgets together before SMTP. An ownerless
  `instance` uses just the organization budget. A missing owner elsewhere, database error or
  exhausted budget blocks email and triggers normal retry backoff. Webhooks continue independently.
- **All project webhooks require HTTPS, including in `instance`.** At delivery, refuse local and special-purpose
  destinations from the IANA [IPv4](https://www.iana.org/assignments/iana-ipv4-special-registry/)
  and [IPv6](https://www.iana.org/assignments/iana-ipv6-special-registry/) registries,
  including NAT64 targets (`64:ff9b::/96` and `64:ff9b:1::/48`). Check literal IPs
  and every DNS answer, rejecting mixed public/private answers. Connect only to checked addresses
  with the original hostname for TLS, without proxies or redirects. Only the operator's
  `THERMITE_ALERT_WEBHOOK` may use HTTP or internal destinations. A blocked override never
  falls back to the environment webhook.
- **The alert columns are independent of the triage lease/ack columns.** An agent acking its work
  says nothing about whether a human was told; do not "simplify" the two consumers into one flag.
- **At-least-once, per channel**: a row is settled only after every configured channel succeeded,
  but each channel's success (`alert_email_at` / `alert_webhook_at`) is recorded separately, so a
  failing sibling does not re-spam the healthy channel every minute. A duplicate is acceptable; a
  silently dropped alert is not.
- **Rows claim a lease** (`alert_lease_until`, the triage pattern) so N replicas deliver each
  alert once, not N times; failures back off exponentially and dead-letter after 10 attempts with
  a loud log line, instead of a poison row blocking the queue head forever. SMTP sends are capped
  at 30s so a hung host cannot silently stop all alerting.
- **A delivered regression alert holds the next one for an hour** (`alerts::FLAP_MINUTES`). Only a
  regression alert starts the clock, so the first failed fix is always told at once. Held rows are
  delayed and share the next alert, never dropped, and a row in retry neither waits nor holds up a
  newer one. A row's first claim folds the held rows it saw into it, and it alone owes the message
  from then on; never work out that set again on a retry. A new-issue alert folds nothing.
- **Eligibility starts at the durable backlog floor** (`alert_state.backlog_floor`, recorded when
  alerting is first enabled) — not a rolling window. Enabling alerting on an old instance must not
  flood the recipient, but an outage longer than any fixed window must lose nothing.

### MCP

`POST /mcp` (`src/server/mcp.rs`) is an **rmcp 3.0** `StreamableHttpService`. It negotiates every
protocol version from `2024-11-05` through `2026-07-28`; under `2026-07-28` (SEP-2567) the core is
stateless and requests carry `Mcp-Method`, plus `Mcp-Name` for `tools/call`.

Two auth layers: `mcp_auth_challenge` does a presence-only check at the edge (no credential → `401` +
`WWW-Authenticate` pointing at the protected-resource metadata, which triggers OAuth discovery); each
tool then does the real `api_auth` validation. Both connectors work — `oat_` API keys for Claude Code,
the OAuth flow for claude.ai.

Three things to preserve when editing:

- `#[tool_handler(router = self.tool_router)]` — the attribute otherwise defaults to
  `Self::tool_router()`, which **rebuilds the router and re-derives every tool's JSON schema on every
  `tools/list` and `tools/call`**. rmcp's own examples get this wrong.
- Do not hand-write `initialize`. Its default negotiates the protocol version against what the client
  asked for; pinning it breaks older clients and changes whether a request is served statelessly.
- Tool-level failures return `Ok(CallToolResult::error(...))`, not `Err`. The request routed fine and
  the tool ran, so the agent should see the message and correct itself. Only auth failures and
  infrastructure faults are protocol errors (`present()` in `mcp.rs` encodes this).

`allowed_hosts` is derived from `BASE_URL`: rmcp validates `Host` to block DNS rebinding, and its
default allowlist is loopback-only, which would reject every request to a deployed instance.

`GET /llms.txt` (`src/server/llms.rs`) is the unauthenticated discovery page for agents: what
Thermite is, where `/mcp` lives, how to authenticate, and the triage loop. It describes the
interface, never data — keep it that way.

### Self-reporting

Thermite watches itself with `crates/thermite-sdk`, wired in `main.rs::init_self_reporting` and
active whenever `THERMITE_DSN` is set. **Point it at a different thermite, or at least a different
project** — an instance reporting its own ingest failures into the ingest that is failing loses
exactly the events worth having.

`thermite-sdk` writes the same envelopes `thermite-core` reads, but shares no code with it: core
reads them and drags in sqlx and axum to do it, the SDK writes them and has to build for
`wasm32-unknown-unknown`. What keeps the two in step is a pair of tests in `server/thermite_tests.rs`
that send the same message through this SDK *and* an unmodified Sentry client and assert one issue
with `times_seen` 2 — not a shared type. Unmodified Sentry SDKs remain first-class; this exists
because seventeen `sentry-*` crates is a lot of machinery to fill in about fourteen fields, and
none of it works under wasm.

Three things to preserve:

- **The `tracing` layer never reports its own crate's records.** The transport logs a failed
  delivery at `ERROR`; reporting that sends another envelope, which fails, which logs — a loop with
  no bound that spins fastest exactly when thermite is unreachable.
- **`THERMITE_RELEASE` should be the deployed git SHA.** Triage hands an agent the release an error
  came from and expects to `git diff` against it; the `thermite@<version>` fallback never changes
  and names no revision.
- **CI does not build the SDK for wasm on the host jobs**, so the `web` feature has its own job
  (`wasm client`). The host build cannot catch its breakage: `uuid` needs `uuid/js` to compile at
  all under `wasm32-unknown-unknown`, and `keepalive` is set through `Reflect` because web-sys 0.3
  does not type it on `RequestInit`.

### Dashboard

`/dashboard` reads `api::overview` (counters and rollups only) for the active organization's
projects. Project configuration (rename, alert routing, component keys, deletion) lives on
`/projects/{slug}/settings`; the projects list only shows what you copy into an SDK. `/settings`
holds the account: display name, organizations, invitations, API keys and passkeys. The data
functions in `src/errors_data.rs` call
`thermite-core` directly rather than round-tripping through `/api/v1`.

**One project can be public.** `THERMITE_DEMO_PROJECT` reserves a slug in `instance` for the public
board and feed. Signed-in readers outside that org get the same visitor view as anonymous
readers. `errors_data.rs` decides per request (`Reader` / `allow_read`) and every read that can
serve a visitor checks the project it is about to return — issue- and event-id reads resolve the
project first. `get_project` withholds the DSN, component keys and alert routing from a visitor;
writes require membership in the active org, and visitor pages hide the controls. The MCP and REST surfaces are
untouched. The rule is a pure function with tests; keep it that way. While the flag is set,
`server::demo_feed` raises a playground event into that project every 10 to 30 minutes at the
release it last saw, so the demo never goes flat and never reads as a new deploy. The tick also
recreates the project if it is missing and seeds it if it has no issues: the project is declared
by configuration, so deleting it is a reset, not an outage.

**The marketing site is off by default.** With `THERMITE_SITE` unset, `router::build`
(`site_route`/`marketing_site`) redirects `/` to `/dashboard` and returns `404` for `/about`
and `/legal/*` before rendering. With `THERMITE_SITE=true`, thermite.rs serves the homepage,
About and legal pages. The docs header shows "Home" only in this mode
(`errors_data::site_enabled`). The dashboard mark always points to `/dashboard`.
Docs, their Markdown twins, `/llms.txt` and `/llms-full.txt` remain available everywhere.

**The homepage always offers the hosted signup waitlist.** The site header, About and login
link to `/#waitlist`. Both homepage forms post to `/waitlist` and return to that anchor.
`src/waitlist.rs` accepts submissions only with `THERMITE_SITE` on, limits each IP to five
per minute and stores one row per normalised email in `waitlist`. Joining grants no access
and leaves registration rules unchanged.

**A separate demo host** uses `THERMITE_DEMO_PROJECT` and `THERMITE_SITE_URL` with
`THERMITE_SITE` off. This combination selects the demo share card and site-wide noindex.
A public board on the marketing site leaves its sitemap and share card intact.
With the site off, `THERMITE_SITE_URL` redirects only `/about` and `/legal/*` to that
origin. `/` still redirects to `/dashboard`.

The issue page links releases and in-app frames into the project's `repo_url`
(`src/models/repo_links.rs`: commit, compare and blob URLs per forge), and only when the release
is a git SHA — a forge can show a file at a revision, not at `1.4.2`, and a link to `main` would
point at code that has moved since the crash.

Charts use inline SVG (`src/web/components.rs`). A non-zero bucket always gets a visible sliver.
The project board also shows the same stored and dropped event counts in a collapsible table
with UTC timestamps. On mobile the chart stays hidden and the table remains available.

**Every URL previews with a share card.** `web::meta` writes the Open Graph / Twitter tags:
`share_meta` in every document (site name, locale, `og:image` with its declared size and alt, the
card type) and `page_meta` on the public pages only (description, canonical, `og:title`, `og:url`)
— never both for one property, because scrapers take the first occurrence and a site-wide default
would override the page. Docs pages build theirs from the docs registry rather than the kit's
`docs_head`. Canonicals follow `BASE_URL`, so
every instance canonicalises itself, the demo included (a cross-domain canonical beside `noindex`
is the conflicting signal Google warns about). The image is `GET /og.png` (`server::og`), a fixed
path so the tags can name it; the demo instance serves `assets/og-demo.png` there instead, so the
tags are identical everywhere and only the server knows. The tags append
`?v=SHARE_IMAGE_VERSION` — bump it on every redraw, because the scrapers keep a card for weeks
and only a new URL reaches a link already shared. `scripts/og.py` writes the SVG sources with the
type outlined (pango cannot pick weights from the variable Space Grotesk) and `just og` renders
the PNGs.

**Only the public pages are indexable.** `server::seo` serves `robots.txt` (crawlers off `/api/`,
`/mcp`, `/oauth/`, `/health`, `/ready` — never a `Disallow` on anything a person shares, because
link-preview crawlers honour it and the link would lose its card). `sitemap.xml` lists every docs
page from the registry and adds `/`, `/about` and the legal pages only with `THERMITE_SITE` on.
The separate demo host serves no sitemap. Pages behind login and every page on the demo host
carry `X-Robots-Tag: noindex` in the same layer as the hardening headers. The homepage emits
`SoftwareApplication` JSON-LD without offers because there are no published prices, plus
`FAQPage` from the visible questions and answers.

**Analytics is Oxidt Analytics, on thermite.rs only.** `ANALYTICS_SITE` (the site's public id)
is read at runtime and only with `THERMITE_SITE` on (`Config::analytics_site`): the image on
ghcr.io is the one every self-hoster pulls, so any other instance — the demo included — ships no
tracker tag and calls nowhere, whatever its environment says. The tag is written last in
`<head>` by the documents (`web::analytics::tracker`). With `ANALYTICS_KEY` also set, the
tracker and its beacons are relayed first-party at `/stats.js` and `/e`
(`server::analytics_relay`, passing the visitor IP as `x-oxidt-client-ip`), because blockers
drop `analytics.oxidt.com/api/track` and a blocked beacon fails invisibly; and
`server::crawl_report` batches crawler and AI-agent requests to `/api/crawl`. The crawl report
skips `/api/`, `/mcp`, `/oauth`, `/auth/` and the probes: every Sentry SDK and MCP client looks
automated, and reporting them would bury the crawlers. There are no custom events.

**The docs are readable without rendering them.** `server::seo` serves every docs page as
Markdown at `/docs/<path>.md` (each page links to its own with `rel="alternate"`) and the whole
set at `/llms-full.txt`; `/llms.txt` lists both under the MCP orientation. All of it comes from
the docs registry (`web::docs::DOCS`, which `topcoat-docs-kit` renders), the way the kit's own SEO
routes would — those stay unused, because they also claim `/llms.txt`, `/robots.txt` and
`/sitemap.xml`, and each of those says more on this instance than the docs alone.

### Key patterns

- **Global state**: `AppState::global()` via `OnceLock`, also an Axum extractor. Carries a
  `thermite_core::ThermiteState` built from the same pool.
- **Router assembly**: every route and layer lives in `src/server/router.rs` so tests drive the same
  stack the binary does. Ordering matters — rate limiting outside the extensions it reads, security
  headers outside the handlers whose errors they must cover.
- **Session in axum routes**: the `auth::UserSession` extractor. `UserSession::data()` takes
  ownership, so pass the session by value. Pages use `web::ctx` instead.
- **Migrations are immutable once applied**: sqlx records a checksum, so editing an applied file —
  even a comment — fails the next boot. Add a new numbered migration instead.
- **Dashboard numbers read the `event_counts` rollup**, never `count(*)` over `events`. Counting rows
  works at four events and dies at four million, and counters cannot be rebuilt once old events are
  dropped — which retention does routinely, so this is not hypothetical.
- **Tag filters and distributions read the `issue_tags` rollup**, maintained at ingest for the same
  reason. `environment`, `release`, `server_name` and `transaction` are synthesized into it, so the
  environment filter is just a tag filter. So is `component`: a project can mint additional
  labeled DSN keys (`project_keys`), one per part of a product ('worker', 'saas'), and the label
  is stamped onto everything ingested through that key. One product stays one project — one
  issue stream, one alert config, cross-part bugs group into one issue — with parts as a filter,
  where Sentry would force a second project. Ingest authenticates against `project_keys` alone
  (`projects.public_key` is the seeded, unlabeled default); an SDK-sent `component` tag wins
  over the key's label. Its cardinality is bounded at write time — at most 1000
  distinct values per (issue, key), the `user` tag is never synthesized from an IP address, and
  releases cap at 10k per project — because every value is client-controlled and the rollup
  outlives the events. `users_affected` reads a counter on `issues` maintained by `digest()`,
  never `count(*)` over this table.

### Retention

`thermite_core::retention` drops events by age *and* a per-project cap, whichever bites first; the
sweep also ages out all four rollups (`event_counts`, `issue_tags`, `session_counts`,
`ingest_outcomes`), source maps nothing has needed lately, and unfinished uploads. The sweeper is
spawned hourly by `router::spawn_background`. Four properties to preserve when editing:

- **Age keys on `received_at`, never `timestamp`.** `timestamp` is client-supplied, so keying on it
  lets an SDK evict its own events by sending 1971 or make them immortal by sending 2099.
- **Issues and analyses survive everything; rollup rows outlive their events but age out with the
  policy.** Counts are maintained during ingest rather than computed from `events` because they
  cannot be rebuilt once events drop. But the rollups grow with *cardinality*, not time — one row
  per distinct tag value, per hourly bucket — so "rollups are forever" would mean retention never
  bounds disk, and `issue_tags` carries user identifiers that `THERMITE_RETENTION_DAYS` must
  genuinely erase. The sweep prunes rollup rows older than the age policy; the permanent history
  lives on the issue row (`times_seen`, `users_affected`).
- **Deletes are batched.** One statement over millions of rows holds locks long enough to stall
  ingest, which is the one thing retention must not do.
- **Unacked notifications are never dropped.** An unacked row is work nobody did; discarding it on
  age would hide that an issue was never looked at.

### sqlx: two styles, on purpose

The **app crate** uses the compile-time-checked `query!` macros with committed `.sqlx` metadata and
`SQLX_OFFLINE=true` in `.cargo/config.toml`, so a fresh clone builds with no database. After changing
any SQL there, run `just prepare` against a live database.

**`thermite-core` deliberately does not.** Its SQL is assembled from shared column-list constants
(`ISSUE_COLUMNS`, `EVENT_COLUMNS`); the macros only accept literal strings, so converting would mean
inlining those constants at a dozen call sites — trading one source of truth for a dozen copies. Its
queries are covered by integration tests instead.

Note what the offline cache actually catches: entries are keyed by a hash of the SQL string, so
changing a *query* without re-preparing fails the next offline build, but changing the *schema* while
leaving queries untouched leaves stale entries that still compile and fail at runtime. The `schema`
CI job covers that second case by building against a real database.

Two gotchas: `tower-sessions-sqlx-store` forces sqlx's `time` feature on, so the macros map
`TIMESTAMPTZ` to `time::OffsetDateTime` unless reads are annotated `col as "col: Ts"`; and timestamps
are therefore written by the database (`NOW()`) rather than bound from Rust, which also keeps the
database clock authoritative across replicas.

### Tests

- **`crates/thermite-core/tests/`** — protocol, grouping, ingest, stats and triage, driving
  thermite-core's routers directly. These need `#[sqlx::test(migrations = "../../migrations")]`
  because the migrations live at the workspace root, not beside the crate.
- **In-crate `#[cfg(test)]` modules** in the app — the app is a binary crate, so `tests/` cannot
  import it. `src/server/thermite_tests.rs` covers the ingest/read-API auth split and drives a real
  `sentry` client against a loopback listener; `src/server/router_tests.rs` covers the middleware
  stack, OAuth and MCP.
- Hand-built requests to `/mcp` need a `Host` header (rmcp's DNS-rebinding check) and, on
  `2026-07-28`, `Mcp-Method` / `Mcp-Name`.

### Infrastructure

- **PostgreSQL** on host port 5433: application data, the session store (`tower-sessions-sqlx-store`, own
  schema, hourly pruning), shared rate-limit counters, and all error data.
- **Three connection pools** (`src/server/db.rs`): interactive (dashboard/sessions/API/MCP),
  ingest, and background (sweepers). Synchronous ingest holds a connection per event, so an error
  storm must saturate its own pool — not the one logins and `/ready` depend on. `/health` is
  liveness-only *because* the Docker `HEALTHCHECK` restarts on it; a probe that touched the
  database would restart the container mid-storm, which is why the DB round-trip lives on
  `/ready` instead. Do not merge the pools or "simplify" the two probes into one.
- **Mailpit**: local SMTP. SMTP 1028, web UI 8028.

Both are `compose.yaml`'s, published on `127.0.0.1` at offset host ports so the stack coexists with
other projects' Postgres/Mailpit containers and a default-credential dev database is never exposed
to the network.

### Docker

**The `Dockerfile` is the whole build.** A multi-stage `docker build .` installs `topcoat-cli` and
Bun, builds Tailwind, compiles the server and runs `topcoat asset bundle`, then copies the binary
and its `assets/` directory into a slim Debian runtime that runs as uid 10001. Migrations, docs and
the legal pages are embedded in the binary; the hashed assets beside it are the only files. The app
listens on 8080 (`IP`/`PORT`) with a `HEALTHCHECK` against `/health`. Nothing has to be staged on
the host first.

**The image is `linux/amd64` and `linux/arm64`, each built on a native runner.** Compiling Rust
under QEMU is an order of magnitude slower, so `deploy.yml` runs the Docker build once per
architecture (`ubuntu-latest`, `ubuntu-24.04-arm`), pushes each by digest, and a final job joins
the two digests into one multi-platform tag with `buildx imagetools create`. Published to
`ghcr.io/hauju/thermite` (public, what `compose.demo.yaml` and self-hosters pull) and to
`vars.REGISTRY` when one is configured.

### Environment variables

Copy `.env.example` to `.env`. Key variables: `DATABASE_URL`, `BASE_URL`, `SESSION_SECRET` (hex, 64+
bytes), and one way to sign in — `THERMITE_ADMIN_EMAIL` + `THERMITE_ADMIN_PASSWORD`, or SMTP
for emailed codes. SMTP (`SMTP_HOST` + `SMTP_PORT` + `SMTP_FROM`, optional `SMTP_USER` /
`SMTP_PASSWORD` / `SMTP_SECURITY`) is otherwise optional. Then optional
`THERMITE_MAX_ENVELOPE_BYTES` / `THERMITE_RATE_LIMIT_PER_MINUTE`, optional `THERMITE_DSN` +
`THERMITE_RELEASE` + `ENVIRONMENT` for self-reporting (see "Self-reporting"), optional
`THERMITE_SITE` / `THERMITE_SITE_URL` for the marketing pages (see "Dashboard"), `THERMITE_DEMO_PROJECT` for the
read-only public project in org 1,
`THERMITE_ALLOWED_EMAILS` / `THERMITE_ALLOWED_EMAIL_DOMAINS` for independent registration,
`THERMITE_ALERT_EMAIL` / `THERMITE_ALERT_WEBHOOK` for org 1 defaults, and
`ANALYTICS_SITE` + `ANALYTICS_KEY` for thermite.rs's own analytics (read only with the site on).

### Styling

TailwindCSS 4 + DaisyUI 5, dark theme default, built by `just tw` (and before `topcoat dev` by
`just serve`). Source scanning is configured in `tailwind.css`. Icons are Lucide through Topcoat's
iconify support, vendored in `icons/lucide.json` so builds need no network (`lucide::NAME` in
`view!`); brand marks Lucide no longer ships are inline SVG (`web::site::Brand`).
`safelist-oxidt-auth.html` exists because Tailwind cannot scan the login page inside `~/.cargo`;
`just safelist` regenerates it after bumping oxidt-auth. The docs kit ships its own stylesheet
(`/docs-kit.css`), linked before the app's so the palette wins.

The look follows cadence: a monochrome base, ink primary buttons (`.btn-primary` in
`assets/main.css`), Geist and Geist Mono, hairline borders, the chrome/surface split of the app
shell — and molten orange as the single accent, after the material the product is named for.
Three things there are load-bearing rather than taste:

- **The warm hues are spaced on purpose**: error ~18° (rose-red) → primary ~47° (orange) →
  warning ~78° (gold). This is an error tracker, so the orange accent sits beside `badge-error`
  and `fill-error` on nearly every screen; closing those gaps makes highlights read as danger.
- **Light-mode primary is a darker orange than dark-mode's.** One token is both the accent fill
  and `text-primary` link ink, and the vivid orange fails contrast as ink on a white page.
- **Light-mode error and warning are darker still, and that is about lightness, not hue.** Hue
  spacing only helps a reader who can see hue; darkening primary for the point above left light
  primary and error 1.03:1 apart in *luminance*, and a deuteranopia simulation collapsed the
  danger zone's Save and Delete into one olive swatch. The current values keep ~1.5:1 between
  them. Check luminance, not just hue, before touching either.

Two DaisyUI 5 traps this palette walks into, both silent: `badge-ghost` and a bare `btn` resolve
to `base-200`, which is exactly the card surface every page uses — they render at 1.00:1, i.e.
invisible. Use `badge-neutral` and `btn-outline` on a card. And `form-control` / `label-text` /
`input-bordered` no longer exist; they are no-ops that happen to lay out correctly today.

The mark (`web::ui::mark`, mirrored in `assets/mark.svg`) is a molten triangle around a
white-hot core — the reaction is hottest at its centre. `assets/favicon.svg` and `assets/pwa/*.svg`
are the icon sources; `just icons` re-renders the `.ico` and `.png`s from them, so the committed
binaries are never the only copy.

### Removed

**Polar billing is gone** (it was inert). `models::subscription::SubscriptionInfo` and the
`users.subscription` JSONB column stay: the column exists in deployed databases behind a migration,
and `src/server/user.rs` keeps a `#[sqlx::test]` asserting the JSONB → `Json<SubscriptionInfo>`
round-trip, which is easy to get wrong. Nothing writes it now.

**The pricing page is gone.** The hosted tiers were never enforced and there are no published
prices or checkout. `/pricing` returns the usual `404` even with `THERMITE_SITE_URL` set.
Ingest limits and retention caps remain independent of billing.

---
