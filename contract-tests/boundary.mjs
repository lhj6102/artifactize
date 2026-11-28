import { execFileSync } from "node:child_process";

const foundation = "artifactize-foundation";
const provider = "artifactize-provider";
const harness = "artifactize-harness";
const core = "artifactize-core";
const tools = "artifactize-tools";
const mcp = "artifactize-mcp";
const cli = "artifactize";
const acp = "artifactize-acp";
const daemon = "artifactize-chat";
const client = "artifactize-chat-client";
const chatCli = "artifactize-chat-cli";
const base = [foundation, provider];
const verifyLibraries = [...base, harness, core, tools];

const boundaries = new Map([
  [foundation, ["FND-DEPENDS", []]],
  [provider, ["PRV-DEPENDS", [foundation]]],
  [harness, ["VE-DEPENDS / VE-NO-CHAT", base]],
  [core, ["VE-DEPENDS / VE-NO-CHAT", [...base, harness, tools]]],
  [tools, ["VE-DEPENDS / VE-NO-CHAT", base]],
  [mcp, ["VE-DEPENDS / VE-NO-CHAT", verifyLibraries]],
  [cli, ["VE-DEPENDS / VE-NO-CHAT", [...verifyLibraries, mcp]]],
  [acp, ["ACP-DEPENDS", base]],
  // The client crate owns the shared Chat wire types; it cannot link the daemon.
  [daemon, ["CD-DEPENDS / CD-NO-VERIFY", [...base, acp, client]]],
  [client, ["CD-DEPENDS / CD-NO-VERIFY", base]],
  [chatCli, ["CD-DEPENDS / CD-NO-VERIFY", [...base, client]]],
  // Temporary library edge during the phase-A extraction. The desktop RPC migration removes it.
  ["artifactize-desktop", ["DS-DEPENDS", [...base, core, tools, client, daemon]]],
]);

const contractDomains = new Map([
  ["contract-tests-base", base],
  ["contract-tests-verify", [harness, core, tools, mcp, cli]],
  ["contract-tests-acp", [acp]],
  ["contract-tests-chat", [daemon, client, chatCli]],
]);

const args = ["metadata", "--no-deps", "--format-version", "1"];
if (process.argv[2]) args.push("--manifest-path", process.argv[2]);

// Even with --no-deps, metadata includes every member's targets and feature declarations.
const metadataBuffer = 16 * 1024 * 1024;
const { packages, workspace_members: workspaceMembers } = JSON.parse(execFileSync("cargo", args, {
  encoding: "utf8",
  maxBuffer: metadataBuffer,
  stdio: ["ignore", "pipe", "inherit"],
}));
const members = new Set(workspaceMembers);
const crates = packages.filter(({ id }) => members.has(id));
const names = new Set(crates.map(({ name }) => name));
const violations = [];
for (const { name, dependencies } of crates) {
  const [clause, allowed] = boundaries.get(name) ?? ["EG-BOUNDARY", []];
  const domain = contractDomains.get(name);
  for (const dep of dependencies) {
    // `name` is Cargo's package name even when a manifest renamed the dependency.
    if (!names.has(dep.name)) continue;
    if (domain ? dep.kind === "dev" && domain.includes(dep.name) : allowed.includes(dep.name)) continue;
    const kind = [dep.kind ?? "normal", dep.target].filter(Boolean).join(", ");
    violations.push(`${domain ? "EG-CONTRACT-TESTS" : clause}: ${name} -> ${dep.name} (${kind})`);
  }
}
if (violations.length) {
  console.error(violations.sort().join("\n"));
  process.exitCode = 1;
}
