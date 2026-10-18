# One self-contained build: `docker build .` compiles the server, its Tailwind stylesheet and
# its hashed asset bundle, then copies the result into a slim runtime image. Nothing has to be
# staged on the host first, so any machine with Docker can produce the image.
#
# Migrations (sqlx::migrate!), the docs and the legal pages are embedded in the binary at
# compile time; the only files beside it are the content-hashed assets Topcoat serves.

FROM rust:1.98.1-trixie AS build

# The asset bundler, and Bun for the Tailwind build.
RUN cargo install topcoat-cli --version 0.10.0 --locked
RUN curl -fsSL https://bun.sh/install | bash
ENV PATH="/root/.bun/bin:${PATH}"

WORKDIR /app
COPY package.json bun.lock ./
RUN bun install --frozen-lockfile
COPY . .

# `.cargo/config.toml` sets SQLX_OFFLINE, so the queries are checked against the committed
# `.sqlx` metadata and no database is needed here. The cache mounts keep the registry and the
# target directory across builds; the binary and the bundle are copied out of the target
# directory before the mount goes away.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    bunx @tailwindcss/cli -i tailwind.css -o assets/tailwind.css \
    && cargo build --release -p thermite \
    && topcoat asset bundle --release --package thermite \
    && mkdir -p /out \
    && cp target/release/thermite /out/server \
    && cp -r target/release/assets /out/assets

FROM debian:trixie-slim

RUN apt-get update && export DEBIAN_FRONTEND=noninteractive \
    && apt-get -y install --no-install-recommends \
    ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 app

# The server reads these; bind 0.0.0.0 to be reachable in a container.
ENV PORT=8080
ENV IP=0.0.0.0

# The binary loads its asset bundle from ./assets next to itself.
COPY --from=build /out /usr/local/app
WORKDIR /usr/local/app
USER app

EXPOSE 8080

# /health is liveness only — it deliberately does not touch PostgreSQL, because
# this check restarts the container and a database outage or a saturated pool is
# not fixed by a restart (readiness lives at /ready, for load balancers).
# start-period covers boot + migrations on a cold database.
# Follows PORT rather than hardcoding 8080: overriding PORT and leaving the
# probe pointed at 8080 would mark a perfectly healthy container unhealthy.
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${PORT:-8080}/health" || exit 1

ENTRYPOINT ["/usr/local/app/server"]
