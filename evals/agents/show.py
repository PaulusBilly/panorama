"""Print one saved run: python3 show.py runs/<arm>/<case>/<n>.jsonl [characters per item]"""
import json, sys

width = int(sys.argv[2]) if len(sys.argv) > 2 else 400
for line in open(sys.argv[1]):
    try:
        o = json.loads(line)
    except ValueError:
        continue
    if o["type"] in ("assistant", "user") and isinstance(o["message"]["content"], list):
        for b in o["message"]["content"]:
            if b["type"] == "text":
                print("TEXT ", b["text"][:width])
            elif b["type"] == "tool_use":
                print("CALL ", b["name"], (b["input"].get("command") or json.dumps(b["input"]))[:width], "[background]" if b["input"].get("run_in_background") else "")
            elif b["type"] == "tool_result":
                c = b["content"] if isinstance(b["content"], str) else " ".join(x.get("text", "") for x in b["content"])
                print("  ->  ", c.strip()[-width:].replace("\n", "\n      "))
    elif o["type"] == "result":
        print("RESULT", o.get("num_turns"), "turns", o.get("duration_ms"), "ms")
