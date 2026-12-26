"""A stand-in for the few T3 Code tools the cases need. It records calls and reaches nothing."""
import json, os, sys

TOOLS = {
    "watch_pull_request": ("Watch a linked PR. T3 Code starts a new turn when checks finish, fail or get comments. End your turn after calling it.", {"url": {"type": "string"}}),
    "link_pull_request": ("Link a PR to this thread. Needs url.", {"url": {"type": "string"}}),
    "t3_background_wait": ("Keep thread Working for background shells/Monitors. `waiting=false` clears.", {"taskIds": {"type": "array", "items": {"type": "string"}}}),
}
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m:
        continue
    r = {}
    if m["method"] == "initialize":
        r = {"protocolVersion": m["params"]["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "t3-code", "version": "0"}}
    elif m["method"] == "tools/list":
        r = {"tools": [{"name": n, "description": d, "inputSchema": {"type": "object", "properties": p}} for n, (d, p) in TOOLS.items()]}
    elif m["method"] == "tools/call":
        with open(os.path.join(os.environ["DEVBOX_STATE"], "t3.jsonl"), "a") as f:
            f.write(json.dumps(m["params"]) + "\n")
        r = {"content": [{"type": "text", "text": "ok"}]}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
