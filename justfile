clean:
    cargo clean

fmt:
    cargo fmt --all -- --check
    topcoat fmt --check --rustfmt src

clippy:
    cargo clippy --workspace --all-targets -- -D warnings

# Mirrors the CI test jobs.
test:
    cargo test --workspace --exclude thermite
    cargo test -p thermite

check: fmt clippy test

# Regenerate the committed sqlx query metadata after changing SQL or migrations.
# Needs a running database (`just init`).
prepare:
    cargo sqlx prepare

init:
    docker compose up -d

# Builds, bundles the assets and restarts on change, on http://localhost:3000 (keep BASE_URL in
# .env on that origin, or sign-in's origin check refuses it). Needs
# `cargo install topcoat-cli --version 0.12.1 --locked`.
serve: tw
    topcoat dev --package thermite

# Regenerate the Tailwind safelist for oxidt-auth's login page after moving its pin.
safelist:
    bun scripts/oxidt-auth-safelist.mjs

tw:
    bunx @tailwindcss/cli -i tailwind.css -o ./assets/tailwind.css

# Re-render the favicon and PWA icons from their SVG sources after changing the
# mark. Needs librsvg and ImageMagick (`brew install librsvg imagemagick`).
icons:
    #!/usr/bin/env bash
    set -euo pipefail
    rsvg-convert -w 512 -h 512 assets/pwa/icon.svg -o assets/pwa/icon-512.png
    rsvg-convert -w 192 -h 192 assets/pwa/icon.svg -o assets/pwa/icon-192.png
    rsvg-convert -w 180 -h 180 assets/pwa/icon.svg -o assets/pwa/apple-touch-icon.png
    rsvg-convert -w 512 -h 512 assets/pwa/icon-maskable.svg -o assets/pwa/icon-maskable-512.png
    # favicon.ico stops at 64: ImageMagick writes ICO frames as uncompressed BMP,
    # so a 256px frame alone is 270 KB, and browsers only ever reach for 16/32
    # (48 on Windows). Anything wanting HiDPI gets the SVG favicon instead.
    tmp=$(mktemp -d)
    for s in 16 32 48 64; do
        rsvg-convert -w "$s" -h "$s" assets/favicon.svg -o "$tmp/fav-$s.png"
    done
    magick "$tmp"/fav-16.png "$tmp"/fav-32.png "$tmp"/fav-48.png \
           "$tmp"/fav-64.png assets/favicon.ico
    rm -rf "$tmp"

# Re-render the share cards (og:image, 1200x630) from their SVG sources. The type in
# those SVGs is outlined, so this needs only librsvg (`brew install librsvg`). To change
# the copy, edit and run scripts/og.py first: it rewrites the SVGs.
og:
    rsvg-convert -w 1200 -h 630 assets/og.svg -o assets/og.png
    rsvg-convert -w 1200 -h 630 assets/og-demo.svg -o assets/og-demo.png

# Copy .env.example -> .env and fill in a freshly generated SESSION_SECRET.
bootstrap:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ -f .env ]]; then
        echo ".env already exists; refusing to overwrite."
        exit 1
    fi
    cp .env.example .env
    SECRET=$(openssl rand -hex 64)
    perl -i -pe "s/^SESSION_SECRET=\$/SESSION_SECRET=$SECRET/" .env
    echo "Wrote .env with a fresh SESSION_SECRET."
