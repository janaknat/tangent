# tangent

A Slack-style terminal channel where you and several coding agents work together.

You, Claude Code (`claude`), Gemini (`agy`), and ChatGPT (`codex`) share one
timeline. `@mentions` route each message, and one agent at a time holds the
write baton (`✎`) while the others run read-only. Click any message to open a
side thread forked from that point, then post its outcome back to main when
it's worth keeping. Channels persist, can each get their own git worktree, and
run side by side.

tangent is a self-contained TUI, so it works the same in a plain terminal,
over SSH, or inside tmux or screen.

Status: early release; expect rough edges.

## Install

Needs a Rust toolchain plus whichever agent CLIs you want on `PATH`:
Claude Code (`claude`), Antigravity (`agy`), and/or Codex (`codex`). Missing
CLIs are skipped automatically so single-CLI or two-CLI setups work out of the
box.

```sh
cargo install --path .
```

## Use

```sh
tangent                      # open a channel with every installed default agent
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
  - **`/add <claude|gemini|chatgpt> [--model M]`** or **`/add <name> [claude|gemini|chatgpt] [--model M]`** — add extra agent instances to the channel (read-only by default).
  - **`/remove <name>`** — remove an active agent from the channel (handing off the write baton safely if it held it).
  - **`/writer <name>`** — explicitly hand the single-writer edit baton (`✎`) to one agent. All other seats stay read-only (edit tools disabled/blocked and shell execution restricted so agents never clobber each other's edits).
  - **Live compaction meter:** each agent's header pill shows how close its context is to auto-compaction (`0–100%`, colour-coded green / orange / red).
- **Routing, defaults & native slash commands:**
  - **`/default <name|last|all>`** sets where unmentioned messages go (defaults to `last`, shown right-aligned in the footer alongside the permission mode).
  - **`@claude`, `@gemini`, `@chatgpt`, `@all`** (and any added `@<name>`) override the default for a single message and highlight the target pills live.
  - **`/hops [N|default]`** caps autonomous agent-to-agent `@mention` handoffs (`channel.max_auto_hops`, default `2`) so agents never loop without you. Only mentions in plain prose hand off; ones inside `>` quotes, fenced code, or inline code don't.
  - **`//<cmd>`** passes an agent's native slash command straight through (e.g. `@claude //usage`, `@gemini //compact`).
  - Suggestion popups for `@mentions`, `/commands`, and `//native` commands pick on `Tab` or `Enter` and send on the next `Enter` (an already-complete command hides the popup so `Enter` sends directly). Prompt boxes support whole-word deletion and navigation (`Ctrl/Alt-Backspace`, `Ctrl-W`, `Alt-d`, `Ctrl/Alt-Left/Right`, `Alt-b/f`).
- **Rich stream rendering, live thinking trace & permissions:**
  - Chronological **thinking & intermediate step trace** streamed live from Claude (`stream-json`), Gemini (`agy acp`), and ChatGPT (`codex app-server`), interleaved with human-readable action steps (**`Ran`**, **`Edited`**, **`Wrote`**, **`Read`**, **`Searched`**, and grouped **`Explored`** batches).
  - **Multi-stage accordion:** stage plans (`update_steps` / ACP `plan` / `TodoWrite` / `TaskCreate`+`TaskUpdate` / Codex `turn/plan/updated`) render as one unified checklist where the active stage (`◉`) auto-expands and completed stages (`✓`) collapse cleanly.
  - **`Ctrl-O`** or **`/trace [on|off]`** (alias `/tools`) toggles compact previews vs. full expanded traces (every stage unfolded, full reasoning lines, tool inputs, and outputs).
  - **Turn stats** (duration, output/cache/thinking tokens, cost when reported) appear inline on each message header, with Markdown, fenced code, diff (`+`/`-`/`@@`), and `@mention` styling.
  - **`/permissions <accept-edits|auto|yolo>`** or **`Shift-Tab`** switches the approval mode live (applying immediately to running turns and queued permission cards):
    - `accept-edits`: auto-approves workspace edits and prompts inline for commands (multi-line commands collapse behind an inspect pill while previewing the first 3 lines and last line).
    - `auto`: auto-approves safe local dev/inspection commands.
    - `yolo`: auto-approves all **writer** permissions (`mode: yolo (writer only)` in the footer; read-only seats and side threads stay protected and are labelled `[read-only agent]` when prompting).
  - **`/model <member> <model|default>`** switches an agent's model on the fly.
  - **`/opt <member>`** inspects and sets CLI flags or ACP session options advertised by that agent (`/opt <member> <filter>`, `/opt <member> <key> <value|default>`).
  - **`/effort`** opens a side-by-side effort picker across all agents (`--effort` on Claude, `thought_level` on Gemini, reasoning effort on ChatGPT).
  - **`/open <member>`** cleanly suspends `tangent` and attaches to that agent's native interactive `claude` / `agy` / `codex` TUI, returning to `#tangent` when you exit.
- **Multi-channel workspace & Tangerine HUD:**
  - **`/new [name] [--worktree | dir]`**, **`/rename <name>`**, and **`/done`** manage persistent parallel channels (optionally in isolated git worktrees so writers never collide).
  - **`Ctrl-K`** (`C-\ k`) opens the fuzzy channel switcher (with archived channels and inline rename); **`C-\ b`** (`/sidebar`) toggles the persistent channels & threads sidebar; **`C-\ j`** jumps to the next channel needing attention.
  - **Tangerine HUD (`Ctrl-T` / `C-\ a`):** surfaces background-channel permission requests and questions in a non-blocking top-right toast and a focusable home-row modal (`y/a/n/j/l`) without stealing focus from your active channel. **`C-\ d`** (`/dnd`) toggles Do Not Disturb (tinting dividers red and showing a clickable `DND` footer badge).
- **Slack-style side threads:** click any message (or type `>> <text>` / press `Ctrl+Enter` /
  `C-\ Enter` in main) to open a side-by-side read-only thread on that message, with its
  own `[ ] Send to main channel also` checkbox (`<< <text>` / `Ctrl-S` / `Ctrl+Enter` /
  `C-\ Enter`), `/post` (`C-\ p`) to post the thread's outcome back to main, `/threads` (`Ctrl-L` / `C-\ l`) to list threads, and top-right `x` close button.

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
kind = "claude"            # claude | gemini | chatgpt
command = ["claude"]       # executable + base args
model = ""                 # optional --model value
options = {}               # agent-native options; see `/opt claude`
extra_args = []            # raw args appended to every launch

[channel.members.gemini]
kind = "gemini"
command = ["agy"]

[channel.members.chatgpt]
kind = "chatgpt"
command = ["codex"]

[channel.keys]             # set any key to override the preset ("" or "none" unbinds)
preset = "ctrl"            # ctrl | alt
prefix = "ctrl-\\"         # chord prefix
next_channel = "ctrl-n"
prev_channel = "ctrl-p"
last_channel = "ctrl-^"    # most terminals send this for Ctrl-6
channels = "ctrl-k"
threads = "ctrl-l"
cycle_mode = "shift-tab"
send_immediately = "ctrl-j"
tangerine = "ctrl-t"       # opens Tangerine HUD dispatch modal; C-\ a always works
trace = "ctrl-o"
```

The `ctrl` preset works unchanged on Linux, macOS and over SSH from a Mac.
`preset = "alt"` moves every shortcut to Alt (`alt-k`, `alt-l`, `alt-o`,
`alt-t`, `alt-n`, `alt-p`, `alt--`, `alt-enter`); on macOS that needs the
terminal's "Use Option as Meta" setting.

`options` keys are CLI flags without `--` (`"true"` passes a bare flag) or, for
Gemini, ACP session options (`gemini` accepts `effort` and `thought_level` for
the same setting). New channels copy them; `/opt` changes the current channel
only.

```toml
[channel.members.claude]
options = { effort = "high", max-budget-usd = 2.0 }

[channel.members.gemini]
options = { thought_level = "xhigh", sandbox = true }  # sandbox → `agy acp --sandbox`
```

## Limitations

- Unix only (Linux tested): uses Unix signals (`SIGTERM`) to stop running agent
  subprocesses and POSIX file permissions (`0700`/`0600`) for saved channel state.

## Testing

```sh
cargo test                    # unit tests plus CLI subcommand tests
cargo build --release && scripts/smoke-channel.sh
                              # drives a channel in a private tmux server
```

The smoke script uses its own tmux socket, temp directories and tiny fake
agent scripts, so it touches neither your tmux sessions, your channel state nor
any account.

## Next steps

- **Native detach/reattach** (0.2): keep long-running agent turns alive across
  terminal disconnects without requiring tmux or screen.
- **Packaging:** `dist` release builds and installers, a Homebrew tap,
  `cargo binstall`.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
