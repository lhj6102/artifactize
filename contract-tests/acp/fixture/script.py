"""A standalone ACP agent reporting the directory it actually runs in."""
import json
import os
import sys


def send(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


for line in sys.stdin:
    request = json.loads(line)
    match request["method"]:
        case "initialize":
            send(id=request["id"], result={"protocolVersion": 1})
        case "session/new":
            send(id=request["id"], result={"sessionId": "python-fixture"})
        case "session/prompt":
            send(method="session/update", params={
                "sessionId": "python-fixture",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": os.getcwd()},
                },
            })
            send(id=request["id"], result={"stopReason": "end_turn"})
