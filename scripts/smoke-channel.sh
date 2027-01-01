#!/usr/bin/env bash
# End-to-end smoke test for the tangent channel UI
# using tiny fake claude, agy, and codex streaming scripts in a private tmux server.
set -uo pipefail

BIN="$PWD/target/release/tangent"
[ -x "$BIN" ] || { echo "build first: cargo build --release" >&2; exit 1; }
WORK=$(mktemp -d "/tmp/tg-smoke.XXXXXX")
SOCK_BASE="tangent-ch-smoke-$$"
RUN_N=0
SOCK=""
T() { tmux -L "$SOCK" "$@"; }
cleanup() {
    env XDG_CONFIG_HOME="$WORK/cfg" XDG_STATE_HOME="$WORK/state" "$BIN" kill-server >/dev/null 2>&1 || true
    for i in $(seq 1 "$RUN_N"); do
        tmux -L "${SOCK_BASE}-${i}" kill-server 2>/dev/null || true
    done
    rm -rf "$WORK"
}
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
        if "DELAY_TURN" in last_line:
            time.sleep(2.0)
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
import json, sys, uuid, time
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
            if "SLOW_TURN" in last_line:
                time.sleep(10)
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
cat > "$WORK/bin/fake-codex" <<'PY'
#!/usr/bin/env python3
import json, sys, uuid
tid = str(uuid.uuid4())
sandbox = "read-only"
approval = "never"
model = ""
for line in sys.stdin:
    line = line.strip()
    if not line: continue
    obj = json.loads(line)
    m = obj.get("method")
    rid = obj.get("id")
    if m == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"serverInfo": {"name": "fake-codex"}}}), flush=True)
    elif m in ("thread/start", "thread/resume"):
        params = obj.get("params", {})
        if params.get("threadId"):
            tid = params["threadId"]
        sandbox = params.get("sandbox", sandbox)
        approval = params.get("approvalPolicy", approval)
        model = params.get("model", model)
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"thread": {"id": tid}}}), flush=True)
    elif m == "turn/start":
        params = obj.get("params", {})
        parts = params.get("input", [])
        prompt = "\n".join(p.get("text", "") for p in parts if isinstance(p, dict))
        last_line = [l for l in prompt.splitlines() if l.strip()][-1] if prompt.strip() else ""
        turn_id = "turn-" + str(uuid.uuid4())[:8]
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {"turn": {"id": turn_id}}}), flush=True)
        print(json.dumps({"jsonrpc": "2.0", "method": "turn/started", "params": {"turn": {"id": turn_id}}}), flush=True)
        perm_res = ""
        if "NEED_PERM" in last_line and approval == "on-request":
            print(json.dumps({
                "jsonrpc": "2.0",
                "id": 901,
                "method": "item/commandExecution/requestApproval",
                "params": {"command": "cargo check", "reason": "Verify crate"}
            }), flush=True)
            resp_line = sys.stdin.readline()
            if resp_line:
                resp = json.loads(resp_line)
                perm_res = " perm=" + resp.get("result", {}).get("decision", "none")
        mtag = f":{model}" if model else ""
        reply = f"codex[{sandbox}:{approval}{mtag}]{perm_res} heard: {last_line}"
        print(json.dumps({"jsonrpc": "2.0", "method": "item/reasoning/summaryTextDelta", "params": {"delta": "Reviewing workspace state."}}), flush=True)
        print(json.dumps({"jsonrpc": "2.0", "method": "item/started", "params": {"item": {"id": "ci-1", "type": "commandExecution", "command": "cargo check", "status": "inProgress"}}}), flush=True)
        print(json.dumps({"jsonrpc": "2.0", "method": "item/completed", "params": {"item": {"id": "ci-1", "type": "commandExecution", "command": "cargo check", "status": "completed", "exitCode": 0, "aggregatedOutput": "ok"}}}), flush=True)
        print(json.dumps({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {"delta": reply}}), flush=True)
        print(json.dumps({"jsonrpc": "2.0", "method": "thread/tokenUsage/updated", "params": {"tokenUsage": {"modelContextWindow": 200000, "last": {"inputTokens": 4000, "outputTokens": 55, "cachedInputTokens": 1000, "reasoningOutputTokens": 12, "totalTokens": 5055}, "total": {"inputTokens": 4000, "outputTokens": 55, "cachedInputTokens": 1000, "reasoningOutputTokens": 12}}}}), flush=True)
        print(json.dumps({"jsonrpc": "2.0", "method": "turn/completed", "params": {"turn": {"id": turn_id, "status": "completed", "durationMs": 600}}}), flush=True)
    elif rid is not None:
        print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {}}), flush=True)
PY
chmod +x "$WORK/bin/fake-claude" "$WORK/bin/fake-agy" "$WORK/bin/fake-codex"
# Members added at runtime (`/add worker claude`) fall back to the default
# `claude`/`agy`/`codex` commands; shadow those on PATH so no real CLI (and no
# real API spend or repo edits) is ever reached.
ln -s fake-claude "$WORK/bin/claude"
ln -s fake-agy "$WORK/bin/agy"
ln -s fake-codex "$WORK/bin/codex"

cat > "$WORK/cfg/tangent/config.toml" <<EOF
[channel]
default = "claude"
writer = "claude"

[channel.members.claude]
kind = "claude"
command = ["$WORK/bin/fake-claude"]

[channel.members.agy]
kind = "gemini"
command = ["$WORK/bin/fake-agy"]

[channel.members.chatgpt]
kind = "chatgpt"
command = ["$WORK/bin/fake-codex"]
EOF

start() {
    if [ -n "$SOCK" ]; then
        T kill-server 2>/dev/null || true
    fi
    RUN_N=$((RUN_N + 1))
    SOCK="${SOCK_BASE}-${RUN_N}"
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

start "--no-daemon"
expect "Trust this folder?" "a new folder asks before any agent starts"
key y
gone "Trust this folder?" "trusting the folder closes the question"
expect "claude ✎" "channel starts with claude as writer"
expect "agy" "channel starts with agy active"
expect "chatgpt" "channel starts with chatgpt active"
expect "→ claude ▾ >" "input prompt shows default target"

key '@'
expect "@ mention" "typing @ opens mention help popup"
expect "@claude" "mention popup lists @claude"
expect "@agy" "mention popup lists @agy"
expect "@chatgpt" "mention popup lists @chatgpt"
expect "@all" "mention popup lists @all"
key Escape
key C-u

key '/'
expect "/ commands" "typing / opens slash-command autocomplete popup"
expect "/new" "slash popup lists /new"
key 'hop'
expect "/hops" "slash popup filters to /hops while typing"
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

key '@claude @agy SLOW_TURN together' Enter
expect "s · @claude " "footer lists both running agents"
gone "Live (" "no separate strip for concurrent agents"
key Escape
expect "[a] all" "Esc offers a choice when two agents run"
key 'a'
gone "s · @claude " "stopping all clears the footer"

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
expect "→ agy ▾ >" "default prompt updates to agy"

key 'C-\'
key 't'
expect "Talk to (1-9" "C-\\ t opens 1-key target picker"
key Escape
gone "Talk to (1-9" "Esc closes target picker"

key '/view claude agy' Enter
expect "@claude ▾" "/view opens Agent View split panes"
expect "@agy ✎ ▾" "Agent View shows second agent pane"
key '/view off' Enter
expect "Closed Agent View" "/view off returns to unified timeline"

key 'implement fix NEED_PERM' Enter
expect "Do you want to proceed?" "agy ACP inline permission selector appears in asking pane"
expect "run_command(cargo check)" "agy inline selector shows requested command"
key '1'
expect "agy[accept-edits:flash] perm=allow" "new writer agy runs via ACP with approval and updated model"

key '/permissions auto' Enter
expect "Permissions: auto" "/permissions switches policy to auto"
key 'run auto check NEED_PERM' Enter
expect "agy[accept-edits:flash] perm=allow saw_claude=False heard: [you]: run auto check NEED_PERM" "auto policy approves safe agy commands without prompting"

key BTab
expect "Mode (1-4" "Shift-Tab opens 1-key permission mode picker"
key '4'
expect "mode: yolo (all)" "picking 4 switches directly to yolo (all)"

key BTab
key '1'
expect "mode: accept-edits" "picking 1 jumps directly back to accept-edits"

key '/pin Keep one writer per repo' Enter
expect "Pinned #1: Keep one writer per repo" "/pin records channel decision"
key '/pins' Enter
expect "Pinned decisions (1):" "/pins lists pinned decisions"
key '/unpin 1' Enter
expect "Unpinned #1:" "/unpin removes pinned decision"
key '/doctor' Enter
expect "Tangent Doctor" "/doctor posts environment diagnostics"

# A Mac copies with pbcopy; elsewhere tmux stores what the terminal was sent.
T set -s set-clipboard on
key '/copy' Enter
expect "Copied #" "/copy copies the latest reply"
if [ "$(uname)" = Darwin ]; then COPIED="$(pbpaste)"; else COPIED="$(T show-buffer 2>/dev/null || true)"; fi
if printf '%s' "$COPIED" | grep -qF "heard:"; then
    echo "ok   /copy reaches the clipboard"
else
    echo "FAIL /copy reaches the clipboard (got \"$COPIED\")"; fail=1
fi

key '@chatgpt inspect codex' Enter
expect "codex[read-only:never] heard: [you]: @chatgpt inspect codex" "chatgpt runs read-only with approvalPolicy=never"
expect "55 out" "chatgpt turn usage stats render in header"

key '/writer chatgpt' Enter
expect "Write baton handed to chatgpt" "/writer hands write baton to chatgpt"
key '@chatgpt run check NEED_PERM' Enter
expect "Do you want to proceed?" "chatgpt inline permission selector appears when holding baton"
expect "Bash(cargo check)" "chatgpt inline selector shows requested command"
key Enter
expect "codex[workspace-write:on-request] perm=accept heard: [you]: @chatgpt run check NEED_PERM" "confirming unblocks chatgpt writer turn"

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

key '/hops 5' Enter
expect "Auto-handoff limit → 5 hops" "/hops updates auto-handoff limit live"
key 'C-q'
sleep 0.6

start "--no-daemon"
expect "worker ✎" "restarting tangent restores added member and writer"
gone "Trust this folder?" "a trusted folder is remembered after a restart"
expect "Auto-handoff limit → 5 hops" "restarting tangent resumes previous channel history"
key 'C-q'
sleep 0.5

# --- Native daemon detach / reattach end-to-end checks ---
start ""
expect "worker ✎" "daemon auto-starts and attaches seamlessly"

# Single-instance lock: `--no-daemon` refuses to start while a daemon holds state_dir().
NO_DAEMON_OUT=$(env PATH="$WORK/bin:$PATH" XDG_CONFIG_HOME="$WORK/cfg" XDG_STATE_HOME="$WORK/state" "$BIN" --no-daemon 2>&1 || true)
if echo "$NO_DAEMON_OUT" | grep -qF "another tangent instance"; then
    echo "ok   --no-daemon refuses to start alongside live daemon"
else
    echo "FAIL --no-daemon lock check ($NO_DAEMON_OUT)"
    fail=1
fi

key '@worker DELAY_TURN survive detach' Enter
sleep 0.4
key '/detach' Enter
expect "[tangent] Detached" "/detach disconnects client while keeping daemon running"
sleep 2.6

start ""
expect "While you were away" "reattaching after background completion shows away summary"
key Escape
expect "heard: [you]: @worker DELAY_TURN survive detach" "reattaching sees turn that finished while detached"

# Detach with an open permission card, reattach at a different size, and resolve it.
key '@worker NEED_PERM while detached' Enter
expect "Do you want to proceed?" "permission card appears before detach"
key 'C-q'
expect "[d] detach" "Ctrl-Q prompts to detach or quit in daemon mode"
key 'd'
expect "[tangent] Detached" "pressing d on Ctrl-Q prompt detaches cleanly"

# Reattach at a smaller terminal size (110x28): pending permission card is still there and resolves.
RUN_N=$((RUN_N + 1))
SOCK="${SOCK_BASE}-${RUN_N}"
env PATH="$WORK/bin:$PATH" XDG_CONFIG_HOME="$WORK/cfg" XDG_STATE_HOME="$WORK/state" \
    tmux -L "$SOCK" new-session -d -s s -x 110 -y 28 -c "$PWD" "'$BIN'; sleep 60"
expect "Do you want to proceed?" "reattaching at 110x28 preserves pending permission card"
key Enter
expect "perm=allow heard: [you]: @worker NEED_PERM while detached" "resolving permission card after reattach unblocks turn"

# Second terminal takeover cleanly detaches the first terminal.
FIRST_SOCK="$SOCK"
RUN_N=$((RUN_N + 1))
SOCK="${SOCK_BASE}-${RUN_N}"
env PATH="$WORK/bin:$PATH" XDG_CONFIG_HOME="$WORK/cfg" XDG_STATE_HOME="$WORK/state" \
    tmux -L "$SOCK" new-session -d -s s -x 150 -y 36 -c "$PWD" "'$BIN'; sleep 60"
expect "worker ✎" "second terminal attaches and takes over session"
TOOK_OVER=0
for _ in $(seq 1 20); do
    if tmux -L "$FIRST_SOCK" capture-pane -p -t s | grep -qF "attached from another terminal"; then
        TOOK_OVER=1
        break
    fi
    sleep 0.15
done
if [ "$TOOK_OVER" -eq 1 ]; then
    echo "ok   first terminal receives clean takeover detach notice"
else
    echo "FAIL first terminal takeover detach notice"
    tmux -L "$FIRST_SOCK" capture-pane -p -t s
    fail=1
fi

# Abrupt client hangup mid-turn does not interrupt the daemon's running turn,
# and the disconnected client process exits cleanly instead of spinning on POLLHUP.
PANE_PID=$(tmux -L "$SOCK" list-panes -t s -F '#{pane_pid}' | head -n 1 || true)
CLIENT_PID=""
if [ -n "$PANE_PID" ]; then
    CLIENT_PID=$(pgrep -P "$PANE_PID" | head -n 1 || true)
fi
key '@worker DELAY_TURN survive sigkill' Enter
sleep 0.4
T kill-server 2>/dev/null || true
sleep 0.5
if [ -n "$CLIENT_PID" ] && kill -0 "$CLIENT_PID" 2>/dev/null; then
    echo "FAIL client pid $CLIENT_PID lingered after PTY hangup"
    kill -9 "$CLIENT_PID" 2>/dev/null || true
    fail=1
else
    echo "ok   client exits cleanly on PTY hangup (no CPU spin)"
fi
sleep 2.2
start ""
expect "While you were away" "reattaching after abrupt disconnect shows away summary"
key Escape
expect "heard: [you]: @worker DELAY_TURN survive sigkill" "abrupt client disconnect leaves turn running to completion"
key '/detach' Enter
expect "[tangent] Detached" "detach before frozen-client check"

# Frozen client (connects, attaches, never reads) must NOT freeze daemon or kill-server.
python3 - "$WORK/state/tangent/daemon.sock" <<'PY' &
import json, socket, struct, sys, time
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(sys.argv[1])
payload = json.dumps({"type": "attach", "cols": 120, "rows": 36, "build_id": "", "resume": None}).encode()
s.sendall(struct.pack(">I", len(payload) + 1) + b"\x02" + payload)
time.sleep(15)
PY
FROZEN_PID=$!
sleep 0.4
KILL_OUT=$(env PATH="$WORK/bin:$PATH" XDG_CONFIG_HOME="$WORK/cfg" XDG_STATE_HOME="$WORK/state" "$BIN" kill-server 2>&1)
KILL_RC=$?
kill "$FROZEN_PID" 2>/dev/null || true
if [ "$KILL_RC" -eq 0 ] && echo "$KILL_OUT" | grep -qF "Stopped tangent server"; then
    echo "ok   tangent kill-server stops daemon cleanly even with a frozen client"
else
    echo "FAIL tangent kill-server with frozen client (rc=$KILL_RC: $KILL_OUT)"
    fail=1
fi
exit $fail
