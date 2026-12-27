# tangent

A Slack-style channel where you and several coding agents work together.

You, Claude Code and Gemini (via the `agy` CLI) share one timeline. `@mentions`
route each message, and one agent at a time holds the write baton (`✎`) while
the others run read-only. Click any message to open a side thread forked from
that point, then post its outcome back to main when it's worth keeping. Channels
persist, can each get their own git worktree, and run side by side.

tangent is a self-contained TUI, so it works the same in a plain terminal,
over SSH, or inside tmux or screen.

Status: early release; expect rough edges.

## Install

Needs a Rust toolchain plus the agent CLIs you want on `PATH`: Claude Code
2.1.282 or newer (`claude`) and/or Antigravity (`agy`).

```sh
cargo install --path .
```

## Use

```sh
tangent                      # open a channel (default: you + Claude + Gemini)
tangent -c                   # resume the most recent channel and its agent sessions
tangent --resume <id>        # resume a specific channel by ID
tangent --writer gemini      # start with Gemini holding the write baton
tangent --default all        # route unmentioned messages to all agents
tangent read-thread N        # print side thread #N of the current channel
```

A message posted to main from a side thread shows `thread #N` in its header,
and agents see it tagged `from side thread #N`. Like Slack's "Also send to
channel", it carries no thread history. In the UI, click the message or type
`/thread N` to open the thread. Agents are told to run `tangent read-thread N`
when the message refers to something only the thread has. Each agent turn
sets `TANGENT_CHANNEL`, so the command reads the right channel.

## Features

- **Dynamic agent team & single-writer safety:**
  - **`/add <claude|gemini> [--model M]`** or **`/add <name> [claude|gemini] [--model M]`** — add extra agent instances to the channel (read-only by default).
  - **`/remove <name>`** — remove an active agent from the channel (handing off the write baton safely if it held it).
  - **`/writer <name>`** — explicitly hand the single-writer edit baton (`✎`) to one agent (all other agents automatically run in read-only `plan` mode so agents never clobber each other's edits).
- **Routing & defaults:**
  - **`/default <name|last|all>`** sets where unmentioned messages go (defaults to `last`, shown right in the input prompt: `→ claude (last) >`).
  - **`@claude`, `@gemini`, `@all`** (and any added `@<name>`) override the default for a single message and update the prompt & header highlight live.
  - Autonomous agent-to-agent `@mentions` are capped (`channel.max_auto_hops`,
    default `2`) so agents never loop without you. Only mentions in an agent's
    plain prose hand off; ones inside `>` quotes, fenced code or inline code
    don't.
  - In the `@` suggestion list, `Tab` or `Enter` picks the highlighted entry
    (even when the handle is already typed in full); the next `Enter` sends.
- **Rich stream rendering, live thinking trace & native pop-out:**
  - Chronological **thinking & intermediate step trace** streamed live from both `claude` (`thinking_delta` + live `thinking_tokens` estimates) and `agy` (`agent_thought_chunk` / `thought_delta`), interleaved with human-readable action steps (**`Ran`**, **`Edited`**, **`Wrote`**, **`Read`**, **`Searched`**, and grouped **`Explored`** batches for consecutive read/search calls).
  - **Multi-stage accordion:** when either agent emits stages (`agy` `update_steps` / ACP `plan`, or `claude` `TodoWrite` / `TaskCreate`+`TaskUpdate`), `tangent` renders one unified checklist where the active stage (`◉`) auto-expands with its live thoughts and tool calls while completed stages (`✓`) auto-collapse to a single line (`· ▸ N steps`).
  - **`Ctrl-O`** or **`/trace [on|off]`** (alias `/tools`) toggles between compact previews (`💭 <live thought line> (~N tok)` + collapsed stages + grouped `Explored`) and full expanded traces showing every stage unfolded, every line of reasoning (`│ ...`), every ungrouped step, full tool input parameters (`▸ ...`), and full multi-line tool outputs (`⎿ ...`).
  - **Turn stats** (duration, output tokens, cache-read tokens, thinking tokens, and cost when reported) appear inline on each message header, and message bodies get lightweight Markdown, fenced code, diff (`+`/`-`/`@@`), and `@mention` styling.
  - **`/permissions <accept-edits|auto|yolo>`** sets the writer's approval policy (`accept-edits` replaces the asking pane's input box with an inline numbered selector `❯ 1. Yes / 2. Always / 3. No` for both Claude via `stream-json` control requests and Antigravity via `agy acp`; `auto` uses each CLI's auto mode; `yolo` skips prompts; read-only seats always stay in `plan`).
  - **`/model <member> <model|default>`** switches an agent's model on the fly.
  - **`/opt <member>`** lists every option that agent's CLI advertises, with current values and valid choices: flags parsed from `claude --help` / `agy acp --help`, plus the session options `agy acp` reports (e.g. `thought_level`). `/opt <member> <text>` filters (full descriptions), `/opt <member> <key> <value|default>` sets or clears one for this channel from the next turn. Values are checked against the advertised choices; flags tangent manages (permissions, sessions, stream format) are refused.
  - **`/effort`** opens a picker with every agent's effort scale at once (`--effort` on Claude, `thought_level` on agy), listing the levels each CLI advertises with its real default already selected when known (falling back to a `default` stop otherwise): `↑`/`↓` choose the agent, `←`/`→` (or a click) choose the level, `d` resets to default, `Enter` applies, `Esc` cancels. `/effort <member>` opens it on that agent; `/effort <member> <level|default>` sets one directly.
  - **`/sh`** (or `/term`, `/shell`) opens your real interactive bash shell in a wide (~64%) workspace pane beside `#tangent`, tracking completed command blocks (`cwd`, command, exit code), lighting up a subtle `✗ exit N` badge on failures, and transparently attaching the Vim hook whenever you run `vi`/`vim <file>` inside the shell.
  - **Tangerine (`Ctrl-T`, `Ctrl-Space`, or `C-\ t`)** opens an inline 1–2 line panel directly below your cursor (pushing lower lines down instead of covering them), backed by a persistent warm Haiku worker that pre-reads opened Vim files and sees live shell command blocks & terminal output. Press `Enter` on empty input after a failed shell command for an instant diagnosis, type **`>>`** (or `>> <follow-up>`, click **`→ main (>>)`**, or press `C-\ p`) to promote a note into `#tangent`, and `Esc` to return. Tangerine keeps a connected Q&A trail that is automatically shared as background context with every model in `#tangent` (`@claude`, `@gemini`). Use `Tab` in Vim Normal mode (or `C-\ Tab` from any shell/Vim mode) to switch between the workspace pane and `#tangent`.
  - **`/open <member>`** cleanly suspends `tangent` and drops you straight into that agent's native interactive `agy --resume` / `claude --resume` TUI on demand, returning to `#tangent` when you exit.
- **Slack threads in the channel:** click any message (or type `>> <text>` / press `Ctrl+Enter` /
  `C-\ Enter` in main) to open a side-by-side read-only thread on that message, with its
  own `[ ] Send to main channel also` checkbox (`<< <text>` / `Ctrl-S` / `Ctrl+Enter` /
  `C-\ Enter`), `/post` (`C-\ p`) to post the thread's outcome back to main, `/threads` (`C-\ l`) to list threads, and top-right `x` close button.
  A message sent to main also shows the thread agent's reply to it in main;
  once that reply lands (or after `/post`), the main agent takes a turn, and
  sees those messages labelled with the thread they came from.

Type `/help` (or `C-\ ?`) in tangent for the full list of commands and keys.

## Configuration

`~/.config/tangent/config.toml` (or `$XDG_CONFIG_HOME/tangent/`). Every field
is optional; these are the defaults. A project may add `.tangent/config.toml`,
which overrides the user file field by field.

```toml
[channel]
default = "last"           # where unmentioned messages go: last | all | <member>
writer = "claude"          # member starting with the write baton
max_auto_hops = 2          # agent-to-agent handoffs before asking you

[channel.members.claude]
kind = "claude"            # claude | agy (alias: gemini)
command = ["claude"]       # executable + base args
model = ""                 # optional --model value
options = {}               # agent-native options; see `/opt claude`
extra_args = []            # raw args appended to every launch

[channel.members.gemini]
kind = "agy"
command = ["agy"]

[channel.keys]             # set any key to override the preset ("" or "none" unbinds)
preset = "ctrl"            # ctrl | alt
prefix = "ctrl-\\"         # chord prefix (works inside /sh and Vim in it)
next_channel = "ctrl-n"
prev_channel = "ctrl-p"
last_channel = "ctrl-^"    # most terminals send this for Ctrl-6
channels = "ctrl-k"
threads = "ctrl-l"
cycle_mode = "shift-tab"
send_immediately = "ctrl-j"
tangerine = "ctrl-t"       # Ctrl-Space works too unless bound elsewhere; C-\ a / C-\ t always work
trace = "ctrl-o"
```

The `ctrl` preset works unchanged on Linux, macOS and over SSH from a Mac.
`preset = "alt"` moves every shortcut to Alt (`alt-k`, `alt-l`, `alt-o`,
`alt-t`, `alt-n`, `alt-p`, `alt--`, `alt-enter`) and leaves Ctrl to the shell
and editor; on macOS that needs the terminal's "Use Option as Meta" setting.
Inside `/sh`, only the Tangerine key, the `C-\` prefix and Tab in Vim's Normal
mode are taken; every other key goes to the shell.

`options` keys are CLI flags without `--` (`"true"` passes a bare flag) or, for
`agy`, ACP session options; `agy` accepts `effort` and `thought_level` for the
same setting. New channels copy them; `/opt` changes the current channel only.

```toml
[channel.members.claude]
options = { effort = "high", max-budget-usd = 2.0 }

[channel.members.gemini]
options = { thought_level = "xhigh", sandbox = true }  # sandbox → `agy acp --sandbox`
```

## Limitations

- The `/sh` pane's vt100 emulator doesn't reflow text on resize, answer colour
  queries (OSC 10/11) or support the kitty keyboard protocol, so programs in it
  fall back to their defaults.
- Unix only (Linux tested): it uses Unix signals and pseudo-terminals.

## Testing

```sh
cargo test                    # unit tests plus the CLI subcommands
cargo build --release && scripts/smoke-channel.sh
                              # drives a channel in a private tmux server
```

The smoke script uses its own tmux socket, temp directories and tiny fake
`claude`/`agy` scripts, so it touches neither your tmux sessions, your channel
state nor any account.

## Next steps

- **Packaging:** `dist` release builds and installers, a Homebrew tap,
  `cargo binstall`.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
