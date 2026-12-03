// The stand-in `claude` program, reached through CLI sign-in commands and stream-json.
import { spawn } from "node:child_process";
import { existsSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { createInterface } from "node:readline";

const NL = String.fromCharCode(10);
const args = process.argv.slice(2);
const [group, command] = args;
const signedIn = process.env.DESKTOP_TEST_CLAUDE_SIGNED_IN;
if (!signedIn) process.exit(2);

if (group === "--version") {
  process.stdout.write(`2.1.332 (Claude Code)${NL}`);
} else if ((args.includes("-p") || args.includes("--print")) && args.includes("stream-json") && existsSync(signedIn)) {
  const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
  for await (const line of input) {
    const message = JSON.parse(line);
    if (message.type !== "control_request") process.exit(2);
    const request = message.request?.subtype;
    if (request !== "initialize" && request !== "get_settings") process.exit(2);
    const response = request === "initialize"
      ? { models: [{ value: "default", displayName: "Default" }, { value: "sonnet", displayName: "Fixture Sonnet" }] }
      : {};
    process.stdout.write(JSON.stringify({
      type: "control_response",
      response: { subtype: "success", request_id: message.request_id, response },
    }) + NL);
  }
} else if (group !== "auth") {
  process.exit(2);
} else if (command === "status") {
  const signed = existsSync(signedIn);
  process.stdout.write(JSON.stringify(signed ? { loggedIn: true, authMethod: "claude.ai", subscriptionType: "max", email: "person@example.com" }
    : { loggedIn: false, authMethod: "none" }) + NL);
  process.exit(signed ? 0 : 1);
} else if (command === "logout") {
  rmSync(signedIn, { force: true });
  process.stdout.write("Successfully logged out." + NL);
} else if (command === "login") {
  // A sign-in nobody finishes ends by itself.
  setTimeout(() => process.exit(1), 120000).unref();
  const server = createServer((request, response) => {
    if (request.url?.startsWith("/oauth/authorize")) {
      response.writeHead(302, { location: "/callback" }).end();
    } else if (request.url === "/callback") {
      writeFileSync(signedIn, "claude.ai");
      response.end("signed in", () => {
        process.stdout.write("Login successful." + NL);
        process.exit(0);
      });
    } else response.writeHead(404).end();
  });
  server.listen(0, "127.0.0.1", () => {
    const address = server.address();
    if (!address || typeof address === "string") process.exit(1);
    const url = `http://127.0.0.1:${address.port}/oauth/authorize?code=true`;
    process.stdout.write(`Opening browser to sign in${NL}If the browser didn't open, visit: ${url}${NL}`);
    // As Claude Code does, it opens the system browser itself: the fixture's stand-in.
    const browser = spawn(process.env.DESKTOP_TEST_NODE ?? "node", [process.env.DESKTOP_TEST_BROWSER_CLIENT ?? "", url], { stdio: "inherit" });
    browser.once("error", () => process.exit(1));
  });
} else process.exit(2);
