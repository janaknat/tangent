# tangent

A Slack-style terminal channel where you and several coding agents work together.

You, Claude Code (`claude`), Gemini (`agy`), and ChatGPT (`codex`) share one
timeline. `@mentions` route each message, and one agent at a time holds the
write baton (`✎`) while the others run read-only. Hover any message to open a
side thread forked from that point (or isolate that agent in Agent View), then
post a thread's outcome back to main when it's worth keeping. Channels persist,
can each get their own git worktree, and run side by side.

tangent is a self-contained TUI, so it works the same in a plain terminal,
over SSH, or inside tmux or screen.

Status: early release; expect rough edges.

## Install

### 1. Install at least one agent CLI

tangent drives the command-line agents you already use, with your existing
sign-in. Install one or more and run each once to sign in:

| Agent in tangent | Command | Get it |
| --- | --- | --- |
| `@claude` | `claude` | [Claude Code](https://code.claude.com/docs/en/setup) |
| `@gemini` | `agy` | [Antigravity CLI](https://antigravity.google/docs/getting-started?tab=cli), Google's agent CLI (not the older `gemini` command) |
| `@chatgpt` | `codex` | [Codex CLI](https://developers.openai.com/codex/cli) |

Agents you don't have are skipped. One is enough: `/add reviewer claude` adds a
second, read-only Claude to the same channel. tangent looks on your `PATH`, then in
the usual install folders (`~/.local/bin`, Homebrew's and so on). `/doctor` shows
what it found.

### 2. Install tangent

**Homebrew** (macOS and Linux):

```sh
brew install janaknat/tap/tangent
```

**Debian and Ubuntu:**

```sh
curl -fsSL https://janaknat.github.io/tangent/gpg.asc | sudo gpg --dearmor -o /usr/share/keyrings/tangent.gpg
echo "deb [signed-by=/usr/share/keyrings/tangent.gpg] https://janaknat.github.io/tangent/apt stable main" | sudo tee /etc/apt/sources.list.d/tangent.list
sudo apt update && sudo apt install tangent
```

**Fedora, RHEL and similar:**

```sh
sudo curl -fsSL https://janaknat.github.io/tangent/rpm/tangent.repo -o /etc/yum.repos.d/tangent.repo
sudo dnf install tangent
```

**Without a package manager**, from a [release](https://github.com/janaknat/tangent/releases):

```sh
VERSION=0.3.2
case "$(uname -sm)" in
  "Linux x86_64")  TARGET=x86_64-unknown-linux-musl ;;
  "Linux aarch64") TARGET=aarch64-unknown-linux-musl ;;
  "Darwin arm64")  TARGET=aarch64-apple-darwin ;;
  "Darwin x86_64") TARGET=x86_64-apple-darwin ;;
esac
NAME="tangent-v$VERSION-$TARGET"
curl -fsSL "https://github.com/janaknat/tangent/releases/download/v$VERSION/$NAME.tar.gz" | tar -xz
mkdir -p ~/.local/bin && mv "$NAME/tangent" ~/.local/bin/
```

Make sure `~/.local/bin` is on your `PATH`. On macOS, use `curl` as above: a file
downloaded in a browser is blocked because the builds aren't notarized by Apple.

**With Cargo:**

```sh
cargo install --locked --git https://github.com/janaknat/tangent --tag v0.3.2
```

## Use

```sh
tangent                      # attach to running server (or start one automatically)
tangent --resume <id>        # open a specific saved or archived channel by ID
tangent --no-daemon          # run directly in the foreground without background daemon
tangent kill-server          # stop the background server cleanly
```

By default, `tangent` runs a lightweight background daemon over a private
`0600` Unix socket in your state directory so closing your terminal, dropping
SSH, or typing `/detach` leaves all running Claude, Gemini, and ChatGPT turns
working in the background. Running `tangent` again reattaches right where you
left off. Because the daemon keeps its startup environment, changes to `PATH`,
your SSH agent, or `config.toml` take effect after `/quit` (or
`tangent kill-server`) and restarting.

## Features

### Agents in one channel

- **One writer at a time.** The agent holding the write baton (`✎`) can edit
  files; the others get no file-edit tools. `/writer <name>` hands it over.
- **Clear routing.** `@claude`, `@gemini`, `@chatgpt`, `@all` or any added
  `@<name>` addresses one message. Anything else goes to the target shown in the
  prompt (`→ gemini (last) ▾ >`); click it or press `C-\ t` to change it.
- **More seats.** `/add gemini` adds a second Gemini. New agents get a short
  catch-up of recent messages (pins only, with `--fresh`) and can fetch older
  ones themselves with `tangent read-history`.
- **Agents can hand off to each other** by `@mention`, up to `/hops` times
  (default 2) before tangent asks you. Mentions in quotes or code don't count. An
  agent that asks several others is woken once they have all replied.
- **Shared work.** `/review` has every read-only agent review the current diff,
  then the writer consolidates. `/assign claude: …; gemini: …` runs separate
  tasks in parallel.
- **Pinned decisions.** `/pin` keeps a decision in every agent's context,
  including after its context is compacted.
- **Side threads.** Hover a message and click its pill, or start your message
  with `>>`, to branch into a read-only thread. `/post` brings the outcome back.

### Seeing what's going on

- **Live trace** of reasoning, commands, edits and plans for each agent; `Ctrl-O`
  switches between previews and full detail.
- **Agent View** puts agents side by side. Click an agent in the header or use
  `/view claude gemini`; `Ctrl-S` switches between split and single view.
- **The bottom line** lists running agents. Click one to jump to its message or
  thread.
- **Header meters** estimate how close each agent is to compacting its context.
- **`/usage`** shows remaining session and weekly quota for every agent, without
  spending tokens.
- **Your place is kept** while you scroll back; `C-\` then `G` jumps to the
  latest (or `Ctrl-↓`, except on a Mac).

### Approvals

`Shift-Tab` picks the mode for the channel. It takes effect immediately, except that
a writer started in a `yolo` mode keeps that freedom until its turn ends; press `Esc`
to stop it.

| Mode | Approved without asking |
| --- | --- |
| `accept-edits` | The writer's file edits inside the project |
| `auto` | Also common development commands, including tests and builds; read-only agents get inspection commands and `cargo test` |
| `yolo` | Everything the writer does; read-only agents as in `auto` |
| `yolo-all` | Also every non-edit tool on read-only agents, but not in threads |

**"Read-only" means no file-edit tools, not a sandbox.** Running tests runs the
project's code, and a shell command approved for a read-only Claude or Gemini (by you
or by `yolo-all`) can change files. Codex also runs in its own read-only sandbox.

Choosing **Always** on a request covers only that exact command, or that exact file,
for that agent in that channel, until tangent restarts. `/permissions reset` forgets
them sooner.

**New folders ask first.** tangent asks once before starting any agent in a folder it
hasn't seen, because agents load the folder's own settings and can run its hooks.
Trusting a folder covers the folders inside it, except for your home folder and `/`.

### Channels that keep running

- **Persistent, parallel channels.** `/new api --worktree` gives a channel its own
  git worktree, so two writers never collide. Channels, drafts and layout survive
  restarts and reboots.
- **Detach.** Close the terminal, lose SSH or type `/detach`, and agents carry on.
  Reattaching shows what finished while you were away.
- **Tangerine HUD.** Approvals and questions from other channels appear as a toast;
  `Ctrl-T` answers them without switching. `/dnd` silences them.

### Commands

| | |
| --- | --- |
| **Channels** | `/new [name] [--worktree \| dir]` `/channels` `/sidebar` `/rename` `/done` `/exit` |
| **Agents** | `/add [--fresh] <provider> [--model M]` `/add [--fresh] <name> [provider] [--model M]` `/remove` `/writer` `/default` `/hops` |
| **Settings** | `/permissions` `/model <member> <model>` `/effort` `/opt <member>` |
| **Turns** | `/steer <text>` `/stop [member\|all]` `/assign` `/review [focus]` |
| **Messages** | `/copy [id] [code]` `/diff [base]` `/pin` `/pins` `/unpin` |
| **Threads** | `/threads [N]` `/post` |
| **View** | `/view` `/trace` `/usage` `/doctor` `/help` |
| **Session** | `/open <member>` `/dnd` `/detach` `/quit` |

`//<cmd>` sends an agent its own slash command, for example `@claude //compact`.
`/open <member>` drops into that agent's native interface and returns when you exit.

### Keys

| | |
| --- | --- |
| `Enter` / `Shift-Enter` | Send / new line (`Alt-Enter`, or `\` then `Enter`, also work) |
| `Ctrl-J` | Send now, without waiting for the current turn to finish |
| `Esc` / `Ctrl-C` | Stop agents / stop agents or clear the prompt |
| `Ctrl-G` | Edit the prompt in `$EDITOR` |
| `Shift-Tab` | Approval mode |
| `Ctrl-O` / `Ctrl-S` | Full trace / split view |
| `Ctrl-K` / `Ctrl-L` | Switch channel / thread |
| `Ctrl-N` / `Ctrl-P` / `Ctrl-6` | Next / previous / last channel |
| `Ctrl-T` | Answer requests from other channels |
| `Ctrl-Q` | Detach or quit |
| `C-\` then `t` `e` `b` `j` `?` | Target, effort, sidebar, next channel needing you, help |

`/help` lists everything.

**On a Mac:**

- **New line:** in Apple's Terminal use `\` then `Enter`; it sends `Shift-Enter` as
  a plain `Enter`.
- **Selecting text:** hold `Fn` in Apple's Terminal or `Option` in iTerm2 while you
  drag, or use `/copy`.
- **`Ctrl` with an arrow key** belongs to Mission Control, so tangent doesn't rely on
  it.
- **Alerts:** terminals such as iTerm2 and Ghostty show tangent's alerts. If yours
  doesn't, set `notifications.command` (see [Configuration](#configuration)).

## Configuration

`~/.config/tangent/config.toml` (or `$XDG_CONFIG_HOME/tangent/`). Every field
is optional; these are the defaults. A project may add `.tangent/config.toml`,
which overrides the user file field by field. For safety, a project file can't set
anything that could run a program: `notifications.command`, `members.*.command`,
`members.*.extra_args`, and every `members.*.options` key except `effort` and
`thought_level` are ignored there.

```toml
[channel]
default = "last"           # where unmentioned messages go: last | all | <member>
writer = "claude"          # member starting with the write baton
max_auto_hops = 2          # agent-to-agent handoffs before asking you
max_agent_panes = 2        # max side-by-side panes in Agent View (clamped by terminal width)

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

[channel.notifications]
terminal = true            # OSC 9 terminal alerts on background approvals/completions
command = []               # optional hook spawned even while detached (TANGENT_EVENT/CHANNEL/MEMBER/SUMMARY)
```

The `ctrl` preset works unchanged on Linux, macOS and over SSH from a Mac.
`preset = "alt"` moves every shortcut to Alt (`alt-k`, `alt-l`, `alt-o`,
`alt-t`, `alt-n`, `alt-p`, `alt--`, `alt-enter`); on macOS that needs the
terminal's "Use Option as Meta" setting.

A `members` entry without `kind` adjusts the built-in agent of that name and keeps
the other two. Once any entry sets `kind`, your entries are the complete list.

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

## Limitations & Privacy

- Unix only (Linux and macOS): uses Unix domain sockets, `flock`, Unix signals
  (`SIGTERM`/`SIGHUP`), and POSIX file permissions (`0700`/`0600`) for saved
  channel state.
- Multi-provider sharing: messages, pinned decisions, and `/review` diffs in a
  channel are shared across whichever active agents you participate with in that
  channel. Use separate channels (or `/remove`) when you want to restrict a
  conversation to a single provider.
- Agents run as you, with your files and credentials. Read-only agents aren't fully
  sandboxed (see [Approvals](#approvals)), so only trust folders whose contents you
  trust. [SECURITY.md](SECURITY.md) says how to report a problem.

## Testing

```sh
cargo test                    # unit tests plus CLI subcommand tests
cargo build --release && scripts/smoke-channel.sh
                              # drives a channel in a private tmux server
```

The smoke script uses its own tmux socket, temp directories and tiny fake
agent scripts, so it touches neither your tmux sessions, your channel state nor
any account.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
