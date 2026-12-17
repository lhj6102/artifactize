// Both Cargo and publication build the same locked UI in private scratch. In
// particular, a simultaneous desktop build can install dependencies or empty
// its dist without changing any input to this build.
import { execSync, spawnSync } from "node:child_process";
import { cp, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { join, relative, sep } from "node:path";

const repo = join(import.meta.dirname, "../..");
const ui = "crates/artifactize-desktop/ui";
const inputs = ["src", "index.html", "package.json", "patches", "pnpm-lock.yaml", "pnpm-workspace.yaml",
  "svelte.config.js", "tsconfig.json", "vite.config.ts"];

async function compile(directory) {
  const cwd = join(directory, ui);
  const { packageManager } = JSON.parse(await readFile(join(cwd, "package.json"), "utf8"));
  if (!/^pnpm@\d+\.\d+\.\d+$/.test(packageManager)) throw new Error("expected the UI's exact pnpm version");
  // Plain Cargo CI jobs have Node and npm but no pnpm setup. Use the same
  // version there and locally. Only fixed commands and the checked pin go to
  // the shell, which resolves npm/pnpm's command wrappers on Windows too.
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
    !/^(?:CARGO_(?:REGISTRY|REGISTRIES_.+)_TOKEN|ACTIONS_ID_TOKEN_REQUEST_.+|GH_TOKEN|GITHUB_TOKEN|NPM_TOKEN|NODE_AUTH_TOKEN)$/i.test(name)));
  const installed = spawnSync("pnpm --version", { cwd, env, shell: true, encoding: "utf8" });
  const pnpm = `pnpm@${installed.stdout?.trim()}` === packageManager ? "pnpm" : `npx --yes ${packageManager}`;
  const options = { cwd, env, stdio: ["ignore", 2, 2] }; // stdout is Cargo's directive channel
  execSync(`${pnpm} install --frozen-lockfile --prefer-offline`, options);
  execSync("npm run build:web", options);
  return join(cwd, "dist-web");
}

// Generate relative include_bytes! paths so the package can move between
// machines and never needs the developer's checkout or build directory.
async function embed(dist, output) {
  const files = (await readdir(dist, { recursive: true, withFileTypes: true }))
    .filter((entry) => entry.isFile())
    .map((entry) => relative(dist, join(entry.parentPath, entry.name)).split(sep).join("/"))
    .sort();
  if (!files.includes("index.html")) throw new Error("web build did not produce index.html");
  const rows = files.map((name) => {
    const literal = JSON.stringify(name);
    return `    (${literal}, include_bytes!(${literal})),`;
  });
  await cp(dist, output, { recursive: true });
  await writeFile(join(output, "files.rs"), `&[\n${rows.join("\n")}\n]\n`);
}

export async function buildWeb(scratch, output, cargo = false) {
  const work = await mkdtemp(join(scratch, "web-"));
  try {
    for (const path of ["assets/brand", ...inputs.map((name) => `${ui}/${name}`)]) {
      const input = join(repo, path);
      if (cargo) console.log(`cargo:rerun-if-changed=${input}`);
      await cp(input, join(work, path), { recursive: true });
    }
    await embed(await compile(work), output);
  } finally {
    await rm(work, { recursive: true, force: true });
  }
}

if (process.argv[2] === "--cargo") {
  const output = join(process.env.OUT_DIR, "web-dist");
  await rm(output, { recursive: true, force: true });
  await buildWeb(process.env.OUT_DIR, output, true);
} else if (process.argv[2] === "--package") {
  await buildWeb(process.env.RUNNER_TEMP, join(import.meta.dirname, "web-dist"));
}
