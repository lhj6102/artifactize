// Minimal ACP preset with a real launcher chain, but no model, network or credentials.
if (process.argv.includes("--version")) {
  console.log("99.0.0");
} else {
  const lines = require("node:readline").createInterface({ input: process.stdin });
  const send = (message) => console.log(JSON.stringify({ jsonrpc: "2.0", ...message }));
  lines.on("line", (line) => {
    const { id, method } = JSON.parse(line);
    switch (method) {
      case "initialize":
        send({ id, result: { protocolVersion: 1, agentCapabilities: {} } });
        break;
      case "session/new":
        send({ id, result: { sessionId: "trusted-shim" } });
        break;
      case "session/prompt":
        send({ method: "session/update", params: { sessionId: "trusted-shim", update: {
          sessionUpdate: "agent_message_chunk", content: { type: "text", text: "trusted preset shim ran" },
        } } });
        send({ id, result: { stopReason: "end_turn" } });
        break;
    }
  });
}
