# headroom

The command is `room`. See what is left of your AI coding subscriptions in one view: z.ai (GLM
coding plan), Claude Code, Codex, and Antigravity (`agy`).

```
AI usage  · 2026-12-10 16:54 CET · Europe/Zagreb

z.ai · MAX
  5h                  79% left  resets today 20:51   in 3h 57m
  Weekly              62% left  resets Tue 13:09     in 4d 20h
  MCP Monthly         49% left  resets 23 Dec 13:11  in 12d 20h  2063/4000 used

Claude Code · PRO
  5h                  76% left  resets today 17:59   in 1h 05m
  Weekly              52% left  resets Fri 11:59     in 19h 05m

Codex · PLUS
  5h                 100% left  window idle
  Weekly             100% left  window idle
  · 2 free rate limit reset(s) available

Antigravity
  Gemini 5h          Blocked by weekly  until Sun 21:25      in 3d 4h
  Gemini Weekly      Exhausted  resets Sun 21:25     in 3d 4h
  Claude/GPT 5h      100% left  window idle
  Claude/GPT Weekly   94% left  resets Thu 09:04     in 6d 16h
```

## Install

Install a prebuilt binary on Linux or macOS (x86-64 or ARM64):

```sh
curl -fsSL https://github.com/nibzard/headroom/releases/download/v0.7.4/install.sh | sh
```

The installer checks the binary's SHA-256 checksum and installs `room` in
`~/.local/bin`. Add that directory to your `PATH` if needed. To use a
different directory, set `ROOM_INSTALL_DIR` for `sh`.

If you download a binary from the releases page in a browser on macOS,
remove its quarantine flag before you run it:
`xattr -d com.apple.quarantine room`. The installer download does not set
the flag.

To build from source, use a stable Rust toolchain:

```sh
cargo install --locked --git https://github.com/nibzard/headroom --tag v0.7.4
```

## Use

```sh
room                    # all providers that are set up
room -p claude,codex     # only some providers
room --short            # compact text in a terminal
room --full             # show the full text view
room -d                 # add z.ai model and tool usage (last 24 h)
room --json             # JSON for scripts and agents
room doctor             # check config and each provider
room set-tz Europe/Zagreb
```

Run `room --help` for the option list.

### Read the output

- **Window idle** means the provider reports zero usage. Some providers
  estimate the reset time as the current time plus the window length.
- **Exhausted** means the quota has run out. **Blocked by weekly** means
  the weekly quota prevents use of the shorter window in the same group.
- **Cached** or **rate limited** tells you that the percentages come from
  an earlier reading. The note gives its age.

Both text views use the same quota rows and display time zone. The full
view adds provider spacing, counts, and countdowns when space permits.
It can show quota bars at 100 columns or more. Each group lists its
shortest window first, in text and in JSON. Text output for `room` and
`room doctor` shows provider results as they arrive. JSON returns one
response after all providers finish.

In automatic mode, `room` uses compact output for a provider when its
full section would exceed the remaining terminal height. Use `--short`
or `--full` to choose a view. `--details` uses the full view by default.

Use `--width` to set the width. Otherwise, `room` checks `COLUMNS`, then
the terminal width, then uses 80 columns. It moves the status below the
label when the label and reset time do not fit together.

## Providers

`room` only reads data. It never writes or refreshes credential files.

| Provider | Source | Needs |
|---|---|---|
| `zai` | z.ai monitor API | `ZAI_API_KEY` |
| `claude` | The usage endpoint behind Claude Code's `/usage` | A Claude subscription login in `~/.claude/.credentials.json` or, on macOS, in the Keychain |
| `codex` | `codex app-server`, method `account/rateLimits/read` | `codex` on `PATH`, signed in |
| `agy` | `agy usage --json` | `agy` on `PATH`, signed in |

Providers that are not set up are skipped. If you name a provider with
`-p` and it is not set up, `room` reports an error.

Notes:

- The Claude endpoint is internal to Claude Code and may change. It has a
  strict rate limit, so `room` caches the response for 60 seconds in
  `~/.cache/headroom/`, one file for each account. On HTTP 429, it shows
  cached data up to 6 hours old, with a note.
- If the Claude token has expired or expires within 5 minutes, `room`
  runs `claude auth status` once. Claude Code then refreshes its own
  login. This call makes no model request. If the refresh fails, run
  `claude` or `/login`.
- On macOS, Claude Code keeps its login in the Keychain item
  `Claude Code-credentials`. When there is no credentials file, `room`
  reads that item with `/usr/bin/security`. The first time, macOS can ask
  for access. Choose **Always Allow** to stop more prompts.

## Configuration

`~/.config/headroom/config` (or `$XDG_CONFIG_HOME/headroom/config`):

```
tz = Europe/Zagreb
providers = claude,codex
```

| Setting | Flag | Environment variable |
|---|---|---|
| Time zone | `--tz` | `HEADROOM_TZ` |
| Providers | `-p`, `--provider` | `HEADROOM_PROVIDERS` |
| Output format | `-o`, `--output` | `HEADROOM_OUTPUT` |

The order is: flag, then environment variable, then config file, then the
default. By default, times use the system time zone.

## For agents

Use `room --json` to answer questions such as “How much Codex usage do I
have left?” or “When does Claude reset?” For one provider, run
`room -p codex --json`. Pass `--json` explicitly if the runner has a terminal
or sets `HEADROOM_OUTPUT=text`. By default, piped output is JSON.

Use `data.providers[].limits[]` and report each relevant window separately.

- Use `remaining_percent` for the reported quota left. When `exhausted` is
  true, describe the quota as exhausted. If `blocked_by` names a limit, find
  that `kind` in the same provider. Explain the blocker and its reset time.
- Use `reset_at` for the reported reset time. It includes a time zone offset.
  A `null` timestamp means the provider did not report it. When `active` is
  false, describe the window as idle. Its timestamp may be an estimate.
- If the provider has a `cache` object, use `age_seconds` to qualify the
  reading. `stale: true` means the provider rate limited the refresh.
  Compare past reset times with `data.now` and describe them as past readings.
- Read the JSON even when the process exits with a nonzero code. Exit code
  8 means some providers succeeded. Report their data and mention any
  requested provider that returned an error.

### JSON reference

Status, doctor, version, and time zone results use one JSON object on
standard output. It includes `schema_version` (currently `"2"`), `command`,
`status` (`ok`, `partial`, or `error`), `data`, `errors[]`, `warnings[]`,
and `metrics`. Metrics include `duration_ms`, `http_requests`, `retries`,
and `subprocesses`.

- Status data contains `now`, `timezone` (`name`, `source`), and
  `providers[]`. Each provider includes `id`, `name`, `status` (`ok`,
  `error`, or `skipped`), `plan`, `limits[]`, `notes[]`, `skip_reason`,
  `error`, and `duration_ms`. Cached responses include `cache`.
- Each limit includes `kind`, `label`, `window`, `used_percent`,
  `remaining_percent`, `used`, `limit`, `remaining`, `reset_at`,
  `reset_in_seconds`, `group`, `active`, `exhausted`, and `blocked_by`.
  Limits with extra counts also include `breakdown[]`.
- With `--details`, the z.ai provider includes `details` with `window`,
  `models` (`calls`, `tokens`, `by_model[]`, `hourly[]`), and `tools`
  (`calls`, `by_tool[]`). Set `--hours` to a value from 1 to 744.
- Doctor data contains `checks[]` with `name`, `ok`, and `detail`.
  A `null` value for `ok` means the check was skipped.
- Errors include `class`, `code`, `message`, `retryable`, `hint`, and an
  optional `provider`. Warnings include `code`, `message`, and an optional
  `provider`. Use the `retryable` field before you retry an error.

Exit codes are 0 for success, 1 for internal errors, 2 for input errors,
3 for authentication errors, 4 for network errors, 5 for provider errors,
6 for file errors, 7 for setup errors, and 8 for partial results.

## License

MIT. See [LICENSE](LICENSE).
