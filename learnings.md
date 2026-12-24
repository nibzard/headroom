# Learnings

Source details live in `/notes/2026-12-10-ai-subscription-usage-sources.md`.
The [CLI review](/notes/2026-12-10-headroom-cli-review.md) records the
status and help findings from the sample terminal output.

- The z.ai monitor API uses Beijing time (UTC+8) for query parameters and
  hourly labels. Its per-model totals ignore the time window. Sum the
  hourly series instead.
- z.ai auth errors come back as HTTP 200 with a body `code` (401, 1001).
- z.ai sends one `TOKENS_LIMIT` for each window. Read `unit` and `number`
  to tell them apart: unit 3 is hours, 5 is months, 6 is weeks (verified
  against the reset times, 2026-12-24).
- `sort_limits` puts the shortest window first in each group, for text
  and JSON. Providers print as they finish, so the text columns have fixed
  widths.
- `cargo test` does not rebuild `target/debug/room`. Run `cargo build`
  before you check the live output.
- The Claude usage endpoint (`/api/oauth/usage`) has a strict rate limit.
  The CLI caches the response for each account
  (`~/.cache/headroom/claude-usage-<accountUuid>.json`), reuses it for
  60 s, and on 429 shows cached data up to 6 h old.
- Claude Code on macOS keeps its login in the Keychain item
  `Claude Code-credentials`, not in `~/.claude/.credentials.json`.
  `security find-generic-password -s <item>` (no `-w`) checks that the
  item exists without an access prompt. Add `-w` to read the JSON.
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
- Compact and full status use the same quota rows. Both keep blockers,
  reset times, and cache notes. Automatic layout checks the remaining
  terminal height for each provider section.
- Text status and doctor consume provider results in completion order.
  JSON collects every result and preserves provider selection order.
- JSON schema version 2 adds `limits[].exhausted` and an optional provider
  `cache` object with age and stale status. Agents can pass `--json` on
  any terminal and read successful providers from a partial response.
- Never write credential files. Claude refresh tokens are single-use: a
  refresh rotates both tokens, and the old refresh token stops working.
  On an expired Claude token, run `claude auth status --json`. It
  refreshes the login without a model call (verified with Claude Code
  2.1.331, 2026-12-12). Then read the file again. room also refreshes a
  token with less than 5 minutes left, but fails only when the token
  has really expired.
- Do not test a real refresh against a copy of the credentials. It
  rotates the refresh token and signs out the real login. Use a fake
  `claude` script on `PATH` that edits `expiresAt` in a temporary
  `CLAUDE_CONFIG_DIR`.
- Rust ignores SIGPIPE, so `println!` panics on `| head`. `main` restores
  the default handler with a small FFI call to `signal`.
- jiff 1.x renamed `Zoned` to `ZonedDateTime` and `to_zoned` to
  `to_zoned_datetime`.
- The shell installer and README pin the same release tag. Update both
  for a new release. Upload `install.sh` and a `room-OS-ARCH` binary with
  a matching `.sha256` file for each supported target.
- Z.ai details group usage by model, hour, and tool. A dashboard export
  may report daily usage by key. See the [per-key usage research](/notes/2026-12-11-zai-per-key-usage.md).
- `run_with_timeout` reads pipes in threads and waits only 500 ms for
  them after the command exits. A helper process that the command
  starts can keep a pipe open long after the command itself is done.
- HTTP retries wait 0.5 s, doubled each time, at most 4 s per wait and
  10 s in total, whatever `--max-retries` says.
- Provider parsers (`zai_limits`, `claude_limits`, `codex_report`,
  `agy_report`) are pure functions. Test them with trimmed real
  responses. CI runs fmt, clippy with `-D warnings`, and tests on Linux
  and macOS.
- Release build: `cargo zigbuild --release --locked --target
  {x86_64,aarch64}-unknown-linux-musl --config profile.release.strip=true`,
  then copy each binary to a new `target/dist-vX.Y.Z/` with a `.sha256`
  file that holds only the digest. Tag after CI passes on the release
  commit.
- macOS release build: on an Apple Silicon Mac, `cargo build --release
  --locked --target {aarch64,x86_64}-apple-darwin --config
  profile.release.strip=true`. No zigbuild is necessary. The linker
  signs each binary ad hoc. `curl` does not set the quarantine flag, so
  `curl | sh` installs run without a Gatekeeper prompt.
- The z.ai Anthropic endpoint (`/api/anthropic/v1/messages`) accepts
  `ZAI_API_KEY` and streams `message_delta` usage with exact output
  tokens. A quiet baseline for `glm-5.3` is about 75 tok/s decode and
  0.7 s TTFT. See the [throughput probe](/notes/2026-12-13-zai-throughput-probe.md).
