import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";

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
const desktop = "artifactize-desktop";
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
  [chatCli, ["CD-DEPENDS / CD-NO-VERIFY / CC-ONE-SEAM", [...base, client]]],
  [desktop, ["DS-DEPENDS / CC-ONE-SEAM", [...base, core, tools, client]]],
]);

// The spec names packages by role. A binary protocol is a seam, but is not a Rust
// linkage seam: e.g. clients can run the Chat daemon without linking its crate.
const domains = [base, [harness, core, tools, mcp, cli], [acp], [daemon, client, chatCli], [desktop]];
const linkSeams = new Set([...base, core, tools, acp, client]);
const domainOf = new Map(domains.flatMap((domain) => domain.map((name) => [name, domain])));
const contractLinks = new Map([
  ["contract-tests-base", base],
  ["contract-tests-verify", [core, tools]],
  ["contract-tests-acp", [acp]],
  ["contract-tests-chat", [client]],
]);

const args = ["metadata", "--no-deps", "--format-version", "1"];
if (process.argv[2]) args.push("--manifest-path", process.argv[2]);

// --no-deps reads the declared dependency edges without resolving the lockfile.
const { packages, workspace_members: workspaceMembers, workspace_root: root } = JSON.parse(
  execFileSync("cargo", args, { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 }),
);
const members = new Set(workspaceMembers);
const crates = new Map(packages.filter(({ id }) => members.has(id)).map((pkg) => [pkg.name, pkg]));
const libraries = new Map([...crates].map(([name, pkg]) => [name,
  pkg.targets.find(({ crate_types: types }) => types.some((type) =>
    ["lib", "rlib", "dylib", "proc-macro"].includes(type),
  )),
]));

function* productionSources(directory) {
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name);
    if (entry.isDirectory() && entry.name !== "tests") yield* productionSources(path);
    if (entry.isFile() && entry.name.endsWith(".rs") && entry.name !== "tests.rs") yield path;
  }
}

// Tokenize just enough Rust to read use trees without mistaking strings, doc examples or
// comments for imports. In particular raw strings and nested block comments can span lines.
function rustTokens(source) {
  const tokens = [];
  const lex = /\s+|\/\/[^\n]*|\/\*|[bc]?r(#*)"|[bc]?"(?:\\[\s\S]|[^"\\])*"|b?'(?:\\(?:u\{[\da-fA-F_]+\}|x[\da-fA-F]{2}|.)|[^'\\])'|(?:r#)?[A-Za-z_]\w*|::|./gsu;
  for (let match; (match = lex.exec(source)) !== null;) {
    const [token, hashes] = match;
    if (/^\s|^\/\//u.test(token)) continue;
    if (token === "/*") {
      const delimiters = /\/\*|\*\//g;
      delimiters.lastIndex = lex.lastIndex;
      let depth = 1;
      let delimiter;
      while (depth && (delimiter = delimiters.exec(source)) !== null) {
        depth += delimiter[0] === "/*" ? 1 : -1;
      }
      lex.lastIndex = depth ? source.length : delimiters.lastIndex;
    } else if (hashes !== undefined) {
      const end = source.indexOf(`"${hashes}`, lex.lastIndex);
      lex.lastIndex = end < 0 ? source.length : end + 1 + hashes.length;
      tokens.push("<literal>");
    } else {
      tokens.push(token);
    }
  }
  return tokens;
}

// Flatten groups (including `{self as alias}`) so each leaf can be checked on its own.
function useTree(tokens, start, prefix, visit) {
  let i = start;
  if (tokens[i] === "::") i++;
  const path = [...prefix];
  while (tokens[i] !== "{") {
    const name = tokens[i++]?.replace(/^r#/, "");
    if (!name || !/^(?:\w+|\*)$/.test(name)) return start;
    path.push(name);
    if (tokens[i] !== "::") {
      if (path.at(-1) === "self" && path.length > 1) path.pop();
      const alias = tokens[i] === "as" ? tokens[i + 1]?.replace(/^r#/, "") : path.at(-1);
      visit(path, alias);
      return tokens[i] === "as" ? i + 2 : i;
    }
    i++;
  }
  i++;
  while (tokens[i] !== "}") {
    const end = useTree(tokens, i, path, visit);
    if (end === i) return start;
    i = end;
    if (tokens[i] === ",") i++;
    else if (tokens[i] !== "}") return start;
  }
  return i + 1;
}

// A package becomes another linkage surface when the seam forwards its crate binding
// or globs its namespace. Individual compatibility items do not add a linkage seam.
function workspaceRelays(source, dependencies) {
  const tokens = rustTokens(source);
  const imports = [];
  for (let i = 0; i < tokens.length; i++) {
    const isPublic = tokens[i - 1] === "pub";
    const start = tokens[i] === "use" ? i + 1
      : tokens[i] === "extern" && tokens[i + 1] === "crate" ? i + 2 : null;
    if (start === null) continue;
    const leaves = [];
    const end = useTree(tokens, start, [], (path, alias) => leaves.push({ path, alias, isPublic }));
    if (tokens[end] === ";") imports.push(...leaves);
  }
  // A private crate alias can be globbed by a public use in the same source file.
  const cratesByBinding = new Map(dependencies);
  for (const { path, alias } of imports) {
    if (path.length === 1 && alias !== "_" && dependencies.has(path[0])) {
      cratesByBinding.set(alias, dependencies.get(path[0]));
    }
  }
  return new Set(imports.filter(({ isPublic, path }) =>
    isPublic && (path.length === 1 || path.at(-1) === "*"),
  ).map(({ path }) => cratesByBinding.get(path[0])).filter(Boolean));
}

const violations = [];
const exposed = new Set();
for (const [name, { dependencies }] of crates) {
  const policy = boundaries.get(name);
  const contract = contractLinks.get(name);
  if (!policy && !contract) violations.push(`EG-BOUNDARY: ${name} has no declared domain`);
  const [clause, allowed] = policy ?? ["EG-BOUNDARY", []];
  for (const dep of dependencies) {
    // `name` is Cargo's package name even when a manifest renamed the dependency.
    if (!crates.has(dep.name)) continue;
    const seam = domainOf.get(name) === domainOf.get(dep.name) || linkSeams.has(dep.name);
    if (contract ? dep.kind === "dev" && contract.includes(dep.name) : allowed.includes(dep.name) && seam) continue;
    const kind = [dep.kind ?? "normal", dep.target].filter(Boolean).join(", ");
    violations.push(`${contract ? "EG-CONTRACT-TESTS" : clause}: ${name} -> ${dep.name} (${kind})`);
  }

  if (!linkSeams.has(name)) continue;
  const library = libraries.get(name);
  if (!library) {
    violations.push(`${clause}: declared linkage seam ${name} has no Rust library target`);
    continue;
  }
  const bindings = new Map(dependencies.flatMap((dep) => {
    const target = libraries.get(dep.name);
    return dep.kind === null && target ? [[(dep.rename ?? target.name).replaceAll("-", "_"), dep.name]] : [];
  }));
  if (!bindings.size) continue;
  for (const file of productionSources(dirname(library.src_path))) {
    for (const to of workspaceRelays(readFileSync(file, "utf8"), bindings)) {
      exposed.add(`${name} -> ${to}`);
      for (const [consumer, [consumerClause, consumerAllowed]] of boundaries) {
        if (domainOf.get(consumer) === domainOf.get(name) || !consumerAllowed.includes(name) || consumerAllowed.includes(to)) continue;
        violations.push(`${consumerClause}: ${relative(root, file)} re-exports ${to} through ${name} to ${consumer}`);
      }
    }
  }
}

if (process.argv[3] === "--fingerprint") {
  console.log(createHash("sha256").update(JSON.stringify([...exposed].sort())).digest("hex"));
} else if (violations.length) {
  console.error([...new Set(violations)].sort().join("\n"));
  process.exitCode = 1;
}
