"""A standalone Python ACP agent with native-tool launch observations."""
import json
import os
import subprocess
import sys


def send(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def observe(operation, detail):
    with open(os.environ["OBSERVATIONS"], "a", encoding="utf-8") as observations:
        observations.write(json.dumps({
            "operation": operation,
            "cwd": os.getcwd(),
            "detail": detail,
        }) + "\n")


def observe_prompt():
    native_tool_cwd = subprocess.check_output(
        [os.environ["FIXTURE_TOOL"], "--native-tool"], encoding="utf-8"
    ).strip()
    observe("prompt", {"nativeToolCwd": native_tool_cwd, "path": os.environ["PATH"]})


for line in sys.stdin:
    request = json.loads(line)
    if request.get("jsonrpc") != "2.0":
        raise ValueError("expected JSON-RPC 2.0 on every ACP frame")
    match request["method"]:
        case "initialize":
            send(id=request["id"], result={"protocolVersion": 1})
        case "session/new":
            observe("session/new", request["params"]["cwd"])
            send(id=request["id"], result={"sessionId": "python-fixture"})
        case "session/prompt":
            observe_prompt()
            send(method="session/update", params={
                "sessionId": "python-fixture",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "Python fixture reply"},
                },
            })
            send(id=request["id"], result={"stopReason": "end_turn"})
