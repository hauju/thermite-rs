Uploads recorded from real tools building the same two files, so the reader is tested against what
they send rather than against our idea of it. `src/cart.ts` throws from line 6, `src/main.ts` calls it
on line 4.

| File | Made by |
|---|---|
| `sentry-cli.bundle` | `sentry-cli` 2.58 `sourcemaps inject` + `upload` |
| `vite-plugin.bundle` | `@sentry/vite-plugin` 11 with Vite 8 |
| `no-debug-ids.bundle` | `sentry-cli` 2.58 `upload --release`, without `inject` |
