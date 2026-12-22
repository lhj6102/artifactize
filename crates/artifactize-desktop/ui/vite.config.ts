import { svelte } from "@sveltejs/vite-plugin-svelte";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vitest/config";
import type { Plugin } from "vite";

/** The project's brand marks, imported by the app and tests. */
const brand = fileURLToPath(new URL("../../../assets/brand", import.meta.url));
/** The real installable plugin is an explicit input of the bridge integration test only. */
const htmlExample = fileURLToPath(new URL("../../../examples/plugins/html/viewer.html", import.meta.url));

// The web build still uses Specta's generated commands, event names, argument encoding and
// error handling. Drop desktop-only members before bundling: observeCommands enumerates the
// object, so the bundler cannot otherwise shake off e.g. the Chat and login commands.
function browserBindings(): Plugin {
  return {
    name: "browser-bindings",
    enforce: "pre",
    async transform(source, id) {
      if (!id.endsWith("/src/ipc/bindings.ts")) return;
      const ts = await import("typescript");
      const file = ts.createSourceFile(id, source, ts.ScriptTarget.Latest);
      const keep = /^(launch|browse|redraw|paneComplete|detail|detailRow|requestDetail|graph|neighbours|find|favorites|starredArtifacts|starArtifact|definition|definitionSource|runCode|activeReviewSet|artifactTools|artifactToolRun|stateChanged|runFinished|activeReviewChanged|(?:human|current|viewer|transcript)[A-Z].*)$/;
      let code = source;
      for (const statement of [...file.statements].reverse()) {
        if (!ts.isVariableStatement(statement)) continue;
        const { name, initializer } = statement.declarationList.declarations[0];
        if (!["commands", "events"].includes(name.getText(file)) || !initializer || !ts.isObjectLiteralExpression(initializer)) continue;
        const members = initializer.properties.filter((member) => member.name && keep.test(member.name.getText(file)));
        code = code.slice(0, initializer.getStart(file)) + "{" + members.map((member) => member.getText(file)).join(",\n") + "}" + code.slice(initializer.end);
      }
      return code;
    },
  };
}

export default defineConfig(({ mode }) => {
  const web = mode === "web";
  const transport = fileURLToPath(new URL("./src/shell/transport.ts", import.meta.url));
  return {
    plugins: [svelte(), ...(web ? [browserBindings()] : [])],
    clearScreen: false,
    server: { port: 1420, strictPort: true },
    build: { target: "safari16", outDir: web ? "dist-web" : "dist", emptyOutDir: true },
    resolve: {
      alias: { "@brand": brand, ...(web ? { "@tauri-apps/api/core": transport, "@tauri-apps/api/event": transport } : {}) },
      ...(process.env.VITEST ? { conditions: ["browser"] } : {}),
    },
    test: {
      environment: "jsdom",
      include: [web ? "src/**/*.web.test.ts" : "src/**/*.test.ts"],
      exclude: web ? [] : ["src/**/*.web.test.ts"],
      alias: [{ find: /^@html-example(?=\?|$)/, replacement: htmlExample }],
    },
  };
});
