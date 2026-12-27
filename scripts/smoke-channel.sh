#!/usr/bin/env bash
# End-to-end smoke test for the tangent channel UI
# using tiny fake claude & agy streaming NDJSON scripts in a private tmux server.
set -uo pipefail

BIN="$PWD/target/release/tangent"
[ -x "$BIN" ] || { echo "build first: cargo build --release" >&2; exit 1; }
WORK=$(mktemp -d "${TMPDIR:-/tmp}/tangent-ch-smoke.XXXXXX")
SOCK="tangent-ch-smoke-$$"
T() { tmux -L "$SOCK" "$@"; }
cleanup() { T kill-server 2>/dev/null || true; rm -rf "$WORK"; }
trap cleanup EXIT

mkdir -p "$WORK/cfg/tangent" "$WORK/state" "$WORK/bin"

cat > "$WORK/bin/fake-claude" <<'PY'
#!/usr/bin/env python3
import json, sys, time, uuid
args = sys.argv[1:]
mode = "default"
model = ""
forked = False
stream_in = False
sid = str(uuid.uuid4())
prompt = ""
for i, a in enumerate(args):
    if a == "--permission-mode" and i + 1 < len(args): mode = args[i + 1]
    elif a == "--dangerously-skip-permissions": mode = "yolo"
    elif a == "--resume" and i + 1 < len(args): sid = args[i + 1]
    elif a == "--model" and i + 1 < len(args): model = args[i + 1]
    elif a == "--fork-session": forked = True
    elif a == "--input-format" and i + 1 < len(args) and args[i + 1] == "stream-json": stream_in = True
if stream_in:
    for line in sys.stdin:
        line = line.strip()
        if not line: continue
        try:
            obj = json.loads(line)
            if obj.get("type") != "user": continue
            prompt = obj.get("message", {}).get("content", "")
        except Exception:
            prompt = line
        if forked:
            sid = "fork-" + str(uuid.uuid4())[:8]
        last_line = [l for l in prompt.splitlines() if l.strip()][-1] if prompt.strip() else ""
        if "SLOW_TURN" in last_line:
            time.sleep(10)
        perm_res = ""
        if "TRY_EDIT" in last_line and forked:
            req = {
                "type": "control_request",
                "request_id": "req-edit-1",
                "request": {
                    "subtype": "can_use_tool",
                    "tool_name": "Edit",
                    "input": {"file_path": "src/main.rs"},
                    "description": "Edit file"
                }
            }
            print(json.dumps(req), flush=True)
            resp_line = sys.stdin.readline()
            if resp_line:
                resp = json.loads(resp_line)
                perm_res = " perm=" + resp.get("response", {}).get("response", {}).get("behavior", "none")
        if "NEED_PERM" in last_line:
            req = {
                "type": "control_request",
                "request_id": "req-smoke-1",
                "request": {
                    "subtype": "can_use_tool",
                    "tool_name": "Bash",
                    "input": {"command": "cargo test"},
                    "description": "Run unit tests",
                    "permission_suggestions": [{"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "cargo test"}]}]
                }
            }
            print(json.dumps(req), flush=True)
            resp_line = sys.stdin.readline()
            if resp_line:
                resp = json.loads(resp_line)
                perm_res = " perm=" + resp.get("response", {}).get("response", {}).get("behavior", "none")
        if "reply only `OK`" in prompt:
            print(json.dumps({"type": "result", "subtype": "success", "is_error": False, "result": "OK", "session_id": sid}), flush=True)
            continue
        vtag = " vim_ctx=True" if ("Live Vim context:" in prompt or "Cursor:" in prompt or "The user switched to `" in prompt or "Live Shell context:" in prompt) else ""
        tag = f"claude[{mode}{':fork' if forked else ''}{':'+model if model else ''}]"
        reply = f"{tag}{perm_res}{vtag} heard: {last_line}"
        print(json.dumps({"type": "system", "subtype": "init", "session_id": sid}), flush=True)
        print(json.dumps({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": 120}), flush=True)
        print(json.dumps({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "thinking_delta", "thinking": "Analyzing parser requirements.\nChecking src/main.rs."}}}), flush=True)
        print(json.dumps({"type": "stream_event", "event": {"type": "content_block_start", "content_block": {"type": "tool_use", "id": "toolu_1", "name": "Read"}}}), flush=True)
        print(json.dumps({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "src/main.rs"}}]}}), flush=True)
        print(json.dumps({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "19 lines from src/main.rs\nfn main() {}"}]}}), flush=True)
        print(json.dumps({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": reply}}}), flush=True)
        print(json.dumps({"type": "result", "subtype": "success", "is_error": False, "result": reply, "session_id": sid, "duration_ms": 1400, "total_cost_usd": 0.012, "usage": {"input_tokens": 5, "output_tokens": 42, "cache_read_input_tokens": 12000}}), flush=True)
    sys.exit(0)
elif args:
    prompt = args[-1]
if forked:
    sid = "fork-" + str(uuid.uuid4())[:8]
last_line = [l for l in prompt.splitlines() if l.strip()][-1] if prompt.strip() else ""
if "SLOW_TURN" in last_line:
    time.sleep(10)
perm_res = ""
if "TRY_EDIT" in last_line and stream_in and forked:
    req = {
        "type": "control_request",
        "request_id": "req-edit-1",
        "request": {
            "subtype": "can_use_tool",
            "tool_name": "Edit",
            "input": {"file_path": "src/main.rs"},
            "description": "Edit file"
        }
    }
    print(json.dumps(req), flush=True)
    resp_line = sys.stdin.readline()
    if resp_line:
        resp = json.loads(resp_line)
        perm_res = " perm=" + resp.get("response", {}).get("response", {}).get("behavior", "none")
if "NEED_PERM" in last_line and stream_in:
    req = {
        "type": "control_request",
        "request_id": "req-smoke-1",
        "request": {
            "subtype": "can_use_tool",
            "tool_name": "Bash",
            "input": {"command": "cargo test"},
            "description": "Run unit tests",
            "permission_suggestions": [{"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "cargo test"}]}]
        }
    }
    print(json.dumps(req), flush=True)
    resp_line = sys.stdin.readline()
    if resp_line:
        resp = json.loads(resp_line)
        perm_res = " perm=" + resp.get("response", {}).get("response", {}).get("behavior", "none")
vtag = " vim_ctx=True" if "Live Vim context:" in prompt else ""
tag = f"claude[{mode}{':fork' if forked else ''}{':'+model if model else ''}]"
reply = f"{tag}{perm_res}{vtag} heard: {last_line}"
print(json.dumps({"type": "system", "subtype": "init", "session_id": sid}), flush=True)
print(json.dumps({"type": "stream_event", "event": {"type": "content_block_start", "content_block": {"type": "tool_use", "id": "toolu_1", "name": "Read"}}}), flush=True)
print(json.dumps({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "src/main.rs"}}]}}), flush=True)
print(json.dumps({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "19 lines from src/main.rs\nfn main() {}"}]}}), flush=True)
print(json.dumps({"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": reply}}}), flush=True)
print(json.dumps({"type": "result", "subtype": "success", "is_error": False, "result": reply, "session_id": sid, "duration_ms": 1400, "total_cost_usd": 0.012, "usage": {"input_tokens": 5, "output_tokens": 42, "cache_read_input_tokens": 12000}}), flush=True)
PY

cat > "$WORK/bin/fake-agy" <<'PY'
#!/usr/bin/env python3
import json, sys, uuid
args = sys.argv[1:]
if args and args[0] == "acp":
    sid = str(uuid.uuid4())
    mode = "default"
    model = ""
    for line in sys.stdin:
        line = line.strip()
        if not line: continue
        obj = json.loads(line)
        m = obj.get("method")
        rid = obj.get("id")
        if m == "initialize":
            print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": 1}}), flush=True)
        elif m in ("session/new", "session/resume"):
            if m == "session/resume" and obj.get("params", {}).get("sessionId"):
                sid = obj["params"]["sessionId"]
            print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"sessionId": sid}}), flush=True)
        elif m == "session/set_mode":
            mode = obj.get("params", {}).get("modeId", mode)
            print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {}}), flush=True)
        elif m == "session/set_config_option":
            if obj.get("params", {}).get("configId") == "model":
                model = obj["params"].get("value", "")
            print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {}}), flush=True)
        elif m == "session/prompt":
            parts = obj.get("params", {}).get("prompt", [])
            prompt = "\n".join(p.get("text", "") for p in parts)
            saw_claude = "claude" in prompt
            saw_vim = "Live Vim context:" in prompt
            saw_tang = "Recent Tangerine Q&A" in prompt
            last_line = [l for l in prompt.splitlines() if l.strip()][-1] if prompt.strip() else ""
            perm_res = ""
            if "NEED_PERM" in last_line:
                print(json.dumps({
                    "jsonrpc": "2.0",
                    "id": "p1",
                    "method": "session/request_permission",
                    "params": {
                        "sessionId": sid,
                        "toolCall": {
                            "toolCallId": "c1",
                            "name": "run_command",
                            "args": {"CommandLine": "cargo check", "toolSummary": "Check crate"},
                            "title": "cargo check"
                        },
                        "options": [
                            {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                            {"optionId": "deny", "name": "Deny", "kind": "reject_once"}
                        ]
                    }
                }), flush=True)
                resp_line = sys.stdin.readline()
                if resp_line:
                    resp = json.loads(resp_line)
                    perm_res = " perm=" + resp.get("result", {}).get("outcome", {}).get("optionId", "none")
            mtag = f":{model}" if model else ""
            vtag = " vim_ctx=True" if saw_vim else ""
            ttag = " tang_ctx=True" if saw_tang else ""
            reply = f"agy[{mode}{mtag}]{perm_res} saw_claude={saw_claude}{vtag}{ttag} heard: {last_line}"
            if "STAGE_DEMO" in last_line:
                print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "plan", "entries": [{"content": "Inspect manifest", "status": "in_progress"}, {"content": "Check crate", "status": "pending"}]}}}), flush=True)
                print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "tool_call", "toolCallId": "st-1", "name": "read_file", "args": {"Path": "Cargo.toml"}, "status": "completed", "rawOutput": {"output": "20 lines"}}}}), flush=True)
                print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "plan", "entries": [{"content": "Inspect manifest", "status": "completed"}, {"content": "Check crate", "status": "in_progress"}]}}}), flush=True)
                print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "tool_call", "toolCallId": "st-2", "name": "run_command", "args": {"CommandLine": "cargo check"}, "status": "completed", "rawOutput": {"output": "ok"}}}}), flush=True)
                print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "plan", "entries": [{"content": "Inspect manifest", "status": "completed"}, {"content": "Check crate", "status": "completed"}]}}}), flush=True)
                print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": reply}}}}), flush=True)
                print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn"}}), flush=True)
                continue
            print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "Checking Cargo.toml dependencies before reviewing."}}}}), flush=True)
            print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "tool_call", "toolCallId": "tc-1", "name": "read_file", "args": {"Path": "Cargo.toml"}, "status": "in_progress"}}}), flush=True)
            print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "tc-1", "name": "read_file", "args": {"Path": "Cargo.toml"}, "status": "completed", "rawOutput": {"output": "20 lines, 420 bytes"}}}}), flush=True)
            print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "tool_call", "toolCallId": "tc-2", "name": "grep_search", "args": {"Query": "tangent"}, "status": "in_progress"}}}), flush=True)
            print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "tool_call_update", "toolCallId": "tc-2", "name": "grep_search", "args": {"Query": "tangent"}, "status": "completed", "rawOutput": {"output": "3 matches"}}}}), flush=True)
            print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "tool_call", "toolCallId": "tc-3", "name": "run_command", "args": {"CommandLine": "cargo check"}, "status": "completed", "rawOutput": {"output": "ok"}}}}), flush=True)
            print(json.dumps({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": reply}}}}), flush=True)
            print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"stopReason": "end_turn", "usage": {"inputTokens": 100, "outputTokens": 88, "cachedReadTokens": 5000, "thoughtTokens": 30}}}), flush=True)
    sys.exit(0)

mode = "default"
model = ""
cid = str(uuid.uuid4())
prompt = ""
for i, a in enumerate(args):
    if a == "--mode" and i + 1 < len(args): mode = args[i + 1]
    elif a == "--dangerously-skip-permissions": mode = "yolo"
    elif a == "--resume" and i + 1 < len(args): cid = args[i + 1]
    elif a == "--model" and i + 1 < len(args): model = args[i + 1]
    elif a == "-p" and i + 1 < len(args): prompt = args[i + 1]
saw_claude = "claude" in prompt
last_line = [l for l in prompt.splitlines() if l.strip()][-1] if prompt.strip() else ""
mtag = f":{model}" if model else ""
reply = f"agy[{mode}{mtag}] saw_claude={saw_claude} heard: {last_line}"
print(json.dumps({"event": "init", "conversation_id": cid}), flush=True)
print(json.dumps({"event": "step_update", "step_update": {"conversation_id": cid, "step_index": 1, "step_type": "tool", "state": "ACTIVE", "tool_name": "read_file", "tool_info": {"name": "read_file", "parameters": {"Path": "Cargo.toml"}}}}), flush=True)
print(json.dumps({"event": "step_update", "step_update": {"conversation_id": cid, "step_index": 1, "step_type": "tool", "state": "DONE", "tool_name": "read_file", "duration_seconds": 0.35, "tool_info": {"name": "read_file", "parameters": {"Path": "Cargo.toml"}, "output": "20 lines, 420 bytes\nname = \"tangent\""}}}), flush=True)
print(json.dumps({"event": "step_update", "step_update": {"conversation_id": cid, "step_index": 2, "step_type": "agent_response", "state": "ACTIVE", "text_delta": reply}}), flush=True)
print(json.dumps({"event": "result", "result": {"conversation_id": cid, "status": "SUCCESS", "response": reply, "duration_seconds": 2.1, "usage": {"input_tokens": 100, "output_tokens": 88, "cache_read_tokens": 5000, "thinking_tokens": 30}}}), flush=True)
PY
chmod +x "$WORK/bin/fake-claude" "$WORK/bin/fake-agy"
# Members added at runtime (`/add worker claude`) fall back to the default
# `claude`/`agy` commands; shadow those on PATH so no real CLI (and no real
# API spend or repo edits) is ever reached.
ln -s fake-claude "$WORK/bin/claude"
ln -s fake-agy "$WORK/bin/agy"

cat > "$WORK/cfg/tangent/config.toml" <<EOF
[channel]
default = "claude"
writer = "claude"

[channel.members.claude]
kind = "claude"
command = ["$WORK/bin/fake-claude"]

[channel.members.agy]
kind = "agy"
command = ["$WORK/bin/fake-agy"]
EOF

start() {
    T kill-server 2>/dev/null || true
    env PATH="$WORK/bin:$PATH" XDG_CONFIG_HOME="$WORK/cfg" XDG_STATE_HOME="$WORK/state" \
        tmux -L "$SOCK" new-session -d -s s -x 150 -y 36 -c "$PWD" "'$BIN' $1; sleep 60"
}
screen() { T capture-pane -p -t s; }
fail=0
expect() {
    for _ in $(seq 1 24); do
        if screen | grep -qF -- "$1"; then echo "ok   $2"; return; fi
        sleep 0.25
    done
    echo "FAIL $2 (no \"$1\")"; screen; fail=1
}
gone() {
    for _ in $(seq 1 24); do
        if ! screen | grep -qF -- "$1"; then echo "ok   $2"; return; fi
        sleep 0.25
    done
    echo "FAIL $2 (still \"$1\")"; screen; fail=1
}
key() { T send-keys -t s "$@"; sleep 0.6; }

start ""
expect "claude ✎" "channel starts with claude as writer"
expect "agy" "channel starts with agy active"
expect "→ claude >" "input prompt shows default target"

key '@'
expect "@ mention" "typing @ opens mention help popup"
expect "@claude" "mention popup lists @claude"
expect "@agy" "mention popup lists @agy"
expect "@all" "mention popup lists @all"
key Escape
key C-u

key '/'
expect "/ commands" "typing / opens slash-command autocomplete popup"
expect "/new" "slash popup lists /new"
key 'sh'
expect "/sh" "slash popup filters to /sh while typing"
key Escape
key C-u

key 'build the parser' Enter
expect "claude[acceptEdits] heard: [you]: build the parser" "unmentioned message goes to default writer with write mode"
expect "▸ 1 step" "claude trace starts collapsed to a one-line summary"
expect "42 out" "claude turn usage stats render in header"
expect '$0.012' "claude turn cost renders in header"

key C-o
expect "Trace (thinking & tools): full" "Ctrl-O toggles full thinking & tool trace"
expect "💭 thought (~120 tok)" "expanded trace shows claude thinking with token estimate"
expect "│ Analyzing parser requirements." "expanded trace shows claude thinking text"
expect "✓ Read src/main.rs" "claude tool step renders with human-readable Read verb"
expect "Checking src/main.rs." "expanded trace shows full multi-line thinking text"
expect "▸ file_path: src/main.rs" "expanded trace shows full tool input arguments"
expect "fn main() {}" "expanded trace shows full tool output lines"
key C-o
expect "Trace (thinking & tools): compact" "Ctrl-O collapses trace back to compact"

key '>> @claude side fork check TRY_EDIT' Enter
expect "(read-only)" ">> prefix opens an isolated read-only thread"
expect "claude[default:fork] perm=deny" "claude thread forks without plan mode and auto-denies edits"
expect "[ ] Send to main channel also" "channel thread shows Send to main channel also checkbox"
key '/post' Enter
expect "Posted @claude's thread answer to #tangent" "/post sends thread outcome back to main"
key Escape
expect "claude[acceptEdits] heard: [claude (posted from thread)" "posted thread answer reaches claude's main session"

key 'SLOW_TURN test cancel' Enter
expect "Esc stops" "status bar indicates Esc stops running agent"
key Escape
expect "Cancelled running turns" "pressing Esc stops the running agent"

key '@agy review that' Enter
expect "agy[plan] saw_claude=True heard: [you]: @agy review that" "agy runs in read-only plan mode and receives claude's unseen message"
expect "▸ 3 steps" "agy trace starts collapsed to a one-line summary"
key C-o
expect "│ Checking Cargo.toml dependencies" "agy ACP thought text renders in trace"
expect "✓ Searched tangent" "grep_search step renders with human-readable Searched verb"
expect "✓ Ran cargo check" "run_command step renders with human-readable Ran verb"
key C-o

key '@agy STAGE_DEMO multi-stage work' Enter
expect "✓ 2/2 stages · ▸ 2 steps" "completed ACP plan collapses to a stage summary"
key C-o
expect "✓ Inspect manifest" "Ctrl-O expands ACP plan stage 1"
expect "✓ Check crate" "Ctrl-O expands ACP plan stage 2"
expect "✓ Read Cargo.toml" "expanded ACP stage lists its steps"
key C-o
expect "88 out" "agy turn usage stats render in header"
expect "30 think" "agy thinking token stats render in header"

key 'NEED_PERM run cargo' Enter
expect "Do you want to proceed?" "claude inline permission selector appears in asking pane"
expect "Bash(cargo test)" "inline selector shows requested command"
expect "❯ [y] Yes" "inline selector highlights Yes choice"
key Enter
expect "claude[acceptEdits] perm=allow heard: [you]: NEED_PERM run cargo" "confirming with Enter unblocks claude turn"

key '/model agy flash' Enter
expect '@agy model set to `flash`' "/model switches agent model live"

key '/effort' Enter
expect "Effort · ↑↓ agent · ←→ level" "/effort opens the per-agent effort picker"
key Escape
gone "Effort · ↑↓ agent" "Esc closes the effort picker"

key '/writer agy' Enter
expect "Write baton handed to agy" "/writer hands write baton to agy"
key '/default agy' Enter
expect "→ agy >" "default prompt updates to agy"

key 'implement fix NEED_PERM' Enter
expect "Do you want to proceed?" "agy ACP inline permission selector appears in asking pane"
expect "run_command(cargo check)" "agy inline selector shows requested command"
key '1'
expect "agy[accept-edits:flash] perm=allow" "new writer agy runs via ACP with approval and updated model"

key '/permissions auto' Enter
expect "Writer permissions: auto" "/permissions switches writer policy to auto"
key 'run auto check NEED_PERM' Enter
expect "agy[accept-edits:flash] perm=allow saw_claude=False heard: [you]: run auto check NEED_PERM" "auto policy approves safe agy commands without prompting"

key '/permissions accept-edits' Enter
expect "Writer permissions: accept-edits" "/permissions restores accept-edits policy"

key '/add worker claude --model sonnet' Enter
expect "Added @worker" "/add activates a 3rd worker agent"
key '@worker write unit test' Enter
expect "claude[default:sonnet] heard: [you]: @worker write unit test" "added worker runs read-only while agy holds write baton"

key '/writer worker' Enter
expect "Write baton handed to worker" "/writer transfers single-writer baton to worker"
key '@worker apply test' Enter
expect "claude[acceptEdits:sonnet]" "worker now has acceptEdits when holding baton"

key '>> channel side note' Enter
expect "(read-only)" ">> prefix opens another thread"
key '<< send back to channel' Enter
expect "thread #" "<< prefix in channel thread sends to main channel too"
key Escape

# Vim only runs inside /sh now (the standalone /vim command was removed).
key '/sh' Enter
expect "sh · " "/sh opens the shell pane for Vim"
key 'vim Cargo.toml' Enter
expect "vim · Cargo.toml:" "vim inside /sh shows live file:line header"
expect "✦ Tangerine" "Vim pane shows Tangerine hover trigger"
key 'g' 'g'
expect "vim · Cargo.toml:1" "Vim cursor resets to line 1 cleanly"
T send-keys -t s C-\\
sleep 0.2
key 't'
expect "✦ Tangerine · Cargo.toml:1" "C-\\ t opens inline Tangerine panel pushing lower Vim lines down"
key 'explain this crate' Enter
expect "vim_ctx=True" "Tangerine warm Haiku worker receives full-file & cursor context"
expect "→ main (>>)" "Tangerine shows explicit [→ main (>>)] promote pill"
key '>>' Enter
expect "Moved Tangerine note into #tangent" ">> inside Tangerine moves note into #tangent"
key '@agy connect the dots' Enter
expect "tang_ctx=True" "all models in #tangent receive the Tangerine Q&A history context"
key Tab
key 'j'
expect "vim · Cargo.toml:2" "Tab from #tangent focuses Vim and tracks live cursor line"
key Tab
key '/threads' Enter
expect "Side threads are disabled while the shell pane is open" "side threads cannot be opened from main while Vim is open"
key Tab
key ':q!' Enter
expect "sh · " "exiting Vim returns to the shell pane"
key 'exit' Enter
expect "Shell session closed" "exiting the shell closes the pane cleanly"

key '/sh' Enter
expect "sh · " "/sh opens wide interactive shell pane with live cwd header"
key 'ls /nonexistent-tangent-smoke-path' Enter
expect "✗ exit" "non-zero shell command lights up subtle failure badge"
key C-t
expect "Enter: explain exit" "Ctrl-T opens Tangerine with one-Enter diagnosis of failed command"
key Enter
expect "vim_ctx=True" "Tangerine receives live shell context & command blocks"
key Escape
key 'vi Cargo.toml' Enter
expect "vim · Cargo.toml:" "running vi inside /sh transparently attaches the Vim context hook"
key ':q!' Enter
expect "sh · " "exiting vi inside /sh returns cleanly to the shell pane"
key 'exit' Enter
expect "Shell session closed" "exiting bash closes the shell pane cleanly"
key 'C-q'
sleep 0.6

start "-c"
expect "from Tangerine (Cargo.toml:" "tangent -c resumes previous channel history"
expect "worker ✎" "tangent -c restores added member and writer"
key 'C-q'
sleep 0.5
exit $fail
