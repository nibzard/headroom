# Learnings

Source details live in `/notes/2026-12-10-ai-subscription-usage-sources.md`.
The [CLI review](/notes/2026-12-10-headroom-cli-review.md) records the
status and help findings from the sample terminal output.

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
  "not reported". An unused 5h bucket reports a rolling "now + 5h"
  `reset_time`, so show "not started" when nothing is used.
- A used-up weekly bucket blocks the 5h bucket of the same group, even
  though the 5h bucket shows 100% remaining. `mark_blocked` sets
  `blocked_by` for this case.
- The binary is `room`; the project, crate, config and cache paths, and
  `HEADROOM_*` variables keep the name headroom.
- Terminal width: `--width`, then `COLUMNS`, then `ioctl(TIOCGWINSZ)` on
  stdout, stderr, or stdin (FFI, no extra crate), then 80. Test layouts
  with `script -qc "stty cols 49; room" /dev/null`.
- The Rex terminal reports its size with `rex block call size`. An iPhone
  client was 49 columns by 45 rows, and 49 by 24 with the keyboard open.
  The MacBook block was 155 by 40.
- To test a layout in real Rex: `rex run --focus=false --keep-open` a
  script that sleeps a few seconds, `rex block call -b ID resize`, then
  `rex capture -b ID --unwrap` and measure line lengths.
- The MacBook runs only the Rex app (a client). There is no Rex server on
  it to reach over Tailscale.
- Short view: `room` renders the full view into lines first, and switches
  to one line per limit when the lines (plus warnings and the prompt) do
  not fit `LINES` or the terminal rows.
- `{:>4.0}` pads the number itself to 4 cells; "% left" then makes 10.
- Never write credential files. On an expired Claude token, ask the user
  to run `claude` to refresh it.
- Rust ignores SIGPIPE, so `println!` panics on `| head`. `main` restores
  the default handler with a small FFI call to `signal`.
- jiff 1.x renamed `Zoned` to `ZonedDateTime` and `to_zoned` to
  `to_zoned_datetime`.
