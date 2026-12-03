// A Run's code against a mocked command boundary (J-RUN-CODE): the explorer and the file it
// opens on, the verdicts on the lines that declare them, a click that opens the same Detail as
// the graph, a macro's eval line raising the Artifacts it stands for, and a new snapshot that
// lights the code again in place.
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/svelte";
import { afterEach, expect, it, vi } from "vitest";
import type { CodeMark, RunCode } from "../ipc/client";
import { renderHosted } from "../test-host";
import CodeView from "./CodeView.svelte";
import { branchKey } from "./fixtures";

afterEach(() => {
  cleanup();
  clearMocks();
});

const MACRO = 'artf! krate(dir) = {\n  path = "@{param dir}"\n\n  eval tests : runtime(command = "true", args = []) = {\n    title = "Tests pass"\n  }\n}\n';
const APP = 'artf core = krate!(dir = "core")\nartf cli = krate!(dir = "cli") // the command line\n\nartf docs = {\n  eval reads : agent = {}\n}\n';

const mark = (artifact: string, word: "green" | "red" | null, detail = ""): CodeMark => ({
  node: `a:${artifact}`,
  tab: `e:${artifact}/tests`,
  name: `${artifact} / tests`,
  verdict: word === null ? null : { word, detail },
});

function code(cli: "green" | "red"): RunCode {
  const light = cli === "red" ? "red" : "green";
  const tally = { passed: cli === "red" ? 1 : 2, of: 2 };
  return {
    entries: [
      { path: ".artifactize", name: ".artifactize", depth: 0, folder: true, light, tally },
      { path: ".artifactize/app.artf", name: "app.artf", depth: 1, folder: false, light, tally },
      { path: ".artifactize/rust.artf", name: "rust.artf", depth: 1, folder: false, light, tally },
    ],
    files: [
      {
        path: ".artifactize/app.artf",
        text: APP,
        lines: [
          { number: 1, declares: { kind: "artifact", node: "a:core", name: "core", light: "green", tally: { passed: 1, of: 1 }, made: [mark("core", "green", "2s")] } },
          { number: 2, declares: { kind: "artifact", node: "a:cli", name: "cli", light, tally: { passed: cli === "red" ? 0 : 1, of: 1 }, made: [mark("cli", cli, cli === "red" ? "exit 1 · 3s" : "3s")] } },
          { number: 4, declares: { kind: "artifact", node: "a:docs", name: "docs", light: null, tally: null, made: [] } },
          { number: 5, declares: { kind: "eval", mark: { node: "a:docs", tab: "e:docs/reads", name: "docs / reads", verdict: null } } },
        ],
      },
      {
        path: ".artifactize/rust.artf",
        text: MACRO,
        lines: [{ number: 4, declares: { kind: "shared", light, tally, evals: [mark("core", "green", "2s"), mark("cli", cli, "3s")] } }],
      },
    ],
  };
}

function mount(opened: { node: string; tab: string | null } | null = null) {
  const onopen = vi.fn();
  const onclose = vi.fn();
  const view = renderHosted(CodeView, { run: "run-1", branch: branchKey("main"), revision: 1, opened, onopen, onclose });
  return { ...view, onopen, onclose };
}

it("opens on the first file that is not GREEN, its lines numbered and its declarations lit above them", async () => {
  mockIPC((command) => (command === "run_code" ? code("red") : null));
  mount();
  const view = await screen.findByRole("region", { name: "Code" });
  // Both files are RED: the first in the explorer's order shows, under its path.
  expect(within(view).getByText(".artifactize/app.artf")).toBeTruthy();
  const explorer = screen.getByRole("navigation", { name: "The Run's code" });
  expect(within(explorer).getAllByRole("treeitem").map((row) => row.textContent?.replace(/\s+/g, " ").trim())).toEqual([".artifactize 1/2", "app.artf 1/2", "rust.artf 1/2"]);
  expect(within(explorer).getByRole("treeitem", { selected: true }).textContent).toContain("app.artf");
  // An `artf` line's lens is its node's tally; a call's eval stands under it with its word and
  // what its summary says first; an eval the Run did not select says so.
  const cli = view.querySelector('[data-decl=".artifactize/app.artf:2"]')!;
  expect(cli.textContent).toContain("0/1");
  expect(cli.textContent).toContain("artf cli = krate!");
  expect(view.querySelector(".comment")?.textContent).toBe("// the command line");
  const made = view.querySelector('[data-decl=".artifactize/app.artf:2:e:cli/tests"]')!;
  expect(made.textContent).toContain("tests");
  expect(made.textContent).toContain("RED");
  expect(made.textContent).toContain("exit 1 · 3s");
  expect(view.querySelector('[data-decl=".artifactize/app.artf:5"]')?.textContent).toContain("not part of this Run");
});

it("opens the same Detail as the graph, an Artifact on its tab and an eval on its own, and closes it from a plain line", async () => {
  mockIPC((command) => (command === "run_code" ? code("red") : null));
  const { onopen, onclose } = mount();
  const view = await screen.findByRole("region", { name: "Code" });
  await fireEvent.click(view.querySelector('[data-decl=".artifactize/app.artf:2"] .line .src')!);
  expect(onopen).toHaveBeenLastCalledWith("a:cli");
  await fireEvent.click(view.querySelector('[data-decl=".artifactize/app.artf:2:e:cli/tests"]')!);
  expect(onopen).toHaveBeenLastCalledWith("a:cli", "e:cli/tests");
  // An eval the Run did not select opens nothing.
  await fireEvent.click(view.querySelector('[data-decl=".artifactize/app.artf:5"] [role="button"]')!);
  expect(onopen).toHaveBeenCalledTimes(2);
  // A line that declares nothing closes the Detail.
  const plain = [...view.querySelectorAll(".lines > .line")].find((line) => line.querySelector(".no")?.textContent === "6")!;
  await fireEvent.click(plain);
  expect(onclose).toHaveBeenCalled();
});

it("chooses the opened eval's file, marks its line, and lists a macro's Artifacts from its eval line", async () => {
  mockIPC((command) => (command === "run_code" ? code("red") : null));
  const { onopen, rerender } = mount();
  const explorer = await screen.findByRole("navigation", { name: "The Run's code" });
  await fireEvent.click(within(explorer).getByText("rust.artf"));
  const view = screen.getByRole("region", { name: "Code" });
  const shared = view.querySelector('[data-decl=".artifactize/rust.artf:4"]') as HTMLElement;
  expect(shared.textContent).toContain("1/2");
  await fireEvent.click(within(shared).getByRole("button"));
  const list = await screen.findByRole("listbox", { name: "The Artifacts the macro made" });
  expect(within(list).getAllByRole("option").map((row) => row.textContent?.replace(/\s+/g, " ").trim())).toEqual(["core / tests GREEN", "cli / tests RED"]);
  await fireEvent.click(within(list).getByText("cli / tests"));
  expect(onopen).toHaveBeenLastCalledWith("a:cli", "e:cli/tests");
  expect(screen.queryByRole("listbox")).toBeNull();
  // Opened elsewhere (the graph, Find): its call's line in its own file shows, marked.
  await rerender({ opened: { node: "a:core", tab: "e:core/tests" } });
  await waitFor(() => expect(within(explorer).getByRole("treeitem", { selected: true }).textContent).toContain("app.artf"));
  expect(view.querySelector('[data-decl=".artifactize/app.artf:1:e:core/tests"]')?.classList.contains("opened")).toBe(true);
});

it("folds a folder and keeps its light, and lights the code again in place for a new snapshot", async () => {
  let reading = code("red");
  mockIPC((command) => (command === "run_code" ? reading : null));
  const { rerender } = mount();
  const explorer = await screen.findByRole("navigation", { name: "The Run's code" });
  await fireEvent.click(within(explorer).getByText(".artifactize"));
  expect(within(explorer).getAllByRole("treeitem")).toHaveLength(1);
  expect(within(explorer).getByRole("treeitem").getAttribute("aria-expanded")).toBe("false");
  expect(within(explorer).getByRole("treeitem").textContent).toContain("1/2");
  await fireEvent.click(within(explorer).getByText(".artifactize"));
  await fireEvent.click(within(explorer).getByText("rust.artf"));
  reading = code("green");
  await rerender({ revision: 2 });
  const view = screen.getByRole("region", { name: "Code" });
  // The file chosen stays; its line says the new verdict.
  await waitFor(() => expect(view.querySelector('[data-decl=".artifactize/rust.artf:4"]')?.textContent).toContain("2/2"));
  expect(within(explorer).getByRole("treeitem", { selected: true }).textContent).toContain("rust.artf");
});
