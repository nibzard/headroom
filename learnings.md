# Learnings

Source details live in `/notes/2026-12-10-ai-subscription-usage-sources.md`.

- The z.ai monitor API uses Beijing time (UTC+8) for query parameters and
  hourly labels. Its per-model totals ignore the time window. Sum the
  hourly series instead.
- z.ai auth errors come back as HTTP 200 with a body `code` (401, 1001).
- The Claude usage endpoint (`/api/oauth/usage`) has a strict rate limit.
  The CLI caches the response (`~/.cache/headroom/claude-usage.json`),
  reuses it for 60 s, and on 429 shows cached data up to 6 h old.
- Codex: use `codex app-server` with `account/rateLimits/read`. Do not
  read `~/.codex/auth.json` directly.
- Antigravity: `agy usage --json`. An empty or 1970 `reset_time` means
  "not reported".
- Never write credential files. On an expired Claude token, ask the user
  to run `claude` to refresh it.
- Rust ignores SIGPIPE, so `println!` panics on `| head`. `main` restores
  the default handler with a small FFI call to `signal`.
- jiff 1.x renamed `Zoned` to `ZonedDateTime` and `to_zoned` to
  `to_zoned_datetime`.
