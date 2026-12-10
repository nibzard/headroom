# headroom

The command is `room`. See what is left of your AI coding subscriptions in one view: z.ai (GLM
coding plan), Claude Code, Codex, and Antigravity (`agy`).

```
AI usage  · 2026-12-10 15:35 CET · Europe/Zagreb

z.ai  MAX
  MCP calls (monthly)      ██████████░░░░░░░░░░  48%   52% left  1929/4000 · resets in 12d 21h (Wed 23 Dec 13:11)
  Tokens (5h)              ████████░░░░░░░░░░░░  42%   58% left  resets in 16m (15:51)

Claude Code  PRO
  Session (5h)             ██░░░░░░░░░░░░░░░░░░  12%   88% left  resets in 2h 24m (17:59)
  Weekly (all models)      █████████░░░░░░░░░░░  46%   54% left  resets in 20h 24m (11:59)

Codex  PLUS
  5h                       ░░░░░░░░░░░░░░░░░░░░   0%  100% left  resets in 5h 00m (20:35)
  Weekly                   ░░░░░░░░░░░░░░░░░░░░   0%  100% left  resets in 7d 0h (Thu 17 Dec 15:35)

Antigravity
  Gemini (weekly)     ████████████████████ 100%  0% left · resets in 3d 5h (Sun 13 Dec 21:25)
  Gemini (5h)         ░░░░░░░░░░░░░░░░░░░░   0%  blocked by weekly until Sun 13 Dec 21:25
  Claude/GPT (weekly) █░░░░░░░░░░░░░░░░░░░   6%  94% left · resets in 6d 17h (Thu 17 Dec 09:04)
  Claude/GPT (5h)     ░░░░░░░░░░░░░░░░░░░░   0%  100% left · not started
```

On a narrow terminal, such as a phone, each limit takes two lines:

```
Claude Code  PRO
  Session (5h)        ████░░░░░░░░░░░░░░░░░░  16%
    84% left · resets in 1h 57m (17:59)
  Weekly (all models) ██████████░░░░░░░░░░░░  47%
    53% left · resets in 19h 57m (11:59)
```

## Install

You need a current stable Rust toolchain.

```sh
cargo install --git https://github.com/nibzard/headroom
```

This installs the `room` binary.

## Use

```sh
room                    # all providers that are set up
room -p claude,codex    # only some providers
room -s                 # short view: one line per limit
room -d                 # add z.ai model and tool usage (last 24 h)
room --json             # JSON for scripts and agents
room doctor             # check config and each provider
room set-tz Europe/Zagreb
```

Run `room --help` for all options, the JSON schema, and the exit codes.

### Reading the output

- **not started**: nothing is used in this window yet, so no reset time
  applies. Some providers report a rolling "now + 5h" time here.
- **blocked by weekly until …**: a limit in the same group is used up. For
  example, an empty Gemini weekly quota also blocks the Gemini 5h quota,
  even though the 5h quota shows 0% used.

### Terminal width

Text output fits the terminal width. `room` uses `--width`, then
`COLUMNS`, then the size of the terminal, then 80 columns. At 100 columns
or more, each limit takes one line. Below that, each limit takes two lines,
and less important details drop out first.

When the full view is taller than the terminal, `room` switches to the
short view, with one line per limit. For example, this happens on a phone
with the keyboard open. Use `-s` or `--full` to choose a view yourself.
`--help` also reflows to the terminal width.

```
AI usage  · 16:57 CET
Claude Code  PRO
  Session (5h)        █░░░  75% left  1h 02m
  Weekly (all models) ██░░  52% left  19h 02m
Antigravity
  Gemini (weekly)     ████   0% left  3d 4h
  Gemini (5h)         ░░░░   blocked  3d 4h
```

## Providers

`room` only reads data. It never writes or refreshes credential files.

| Provider | Source | Needs |
|---|---|---|
| `zai` | z.ai monitor API | `ZAI_API_KEY` |
| `claude` | The usage endpoint behind Claude Code's `/usage` | A Claude subscription login in `~/.claude/.credentials.json` |
| `codex` | `codex app-server`, method `account/rateLimits/read` | `codex` on `PATH`, signed in |
| `agy` | `agy usage --json` | `agy` on `PATH`, signed in |

Providers that are not set up are skipped. If you name a provider with
`-p` and it is not set up, `room` reports an error.

Notes:

- The Claude endpoint is internal to Claude Code and may change. It has a
  strict rate limit, so `room` caches the response for 60 seconds in
  `~/.cache/headroom/`. On HTTP 429, it shows cached data up to 6 hours
  old, with a note.
- If the Claude token has expired, run `claude` once to refresh it.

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

When stdout is not a terminal, `room` prints one JSON object:

```json
{"schema_version":"2","command":"status","status":"ok",
 "data":{"providers":[{"id":"claude","status":"ok","limits":[
   {"kind":"session_5h","used_percent":12.0,"remaining_percent":88.0,
    "reset_at":"2026-12-10T17:59:59+01:00","reset_in_seconds":8696,
    "group":"all","active":true,"blocked_by":null}]}]},
 "errors":[],"warnings":[],"metrics":{"duration_ms":2461}}
```

- `status` is `ok`, `partial` (some providers failed), or `error`.
- Each error has `class`, `code`, `message`, `retryable`, `hint`, and
  `provider`.
- Exit codes: 0 ok, 1 internal, 2 input, 3 auth, 4 network, 5 API, 6 file
  input and output, 7 setup, 8 partial.

## License

MIT. See [LICENSE](LICENSE).
