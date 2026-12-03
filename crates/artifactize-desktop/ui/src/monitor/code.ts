// How the Code view lays out what the library read (J-RUN-CODE): the explorer's visible rows,
// a file's lines with what each declares, the file it opens on and where an opened Artifact or
// eval stands. The verdicts, lights and tallies are the library's; nothing here decides one.
import type { CodeDeclares, CodeEntry, CodeFile, CodeMark, CodeWord, Light, RunCode } from "../ipc/client";
import { LIGHTS, type IconName } from "../shell/icons";

/** What a declaration of the Code view opens: an Artifact's Detail on its own tab or an eval's. */
export type Opening = { node: string; tab: string | null };

/** One line of a file: its number, its text, and what it declares, if anything. */
export type Row = { number: number; text: string; declares: CodeDeclares | null };

/** A file's lines, numbered from 1 as in the file; a last newline adds no line. */
export function rows(file: CodeFile): Row[] {
  const texts = file.text.split(/\r?\n/);
  if (texts.length > 1 && texts.at(-1) === "") texts.pop();
  const declared = new Map(file.lines.map((line) => [line.number, line.declares]));
  return texts.map((text, at) => ({ number: at + 1, text, declares: declared.get(at + 1) ?? null }));
}

/** A line split where a `//` comment starts outside a string: the code, then the comment. */
export function comment(text: string): [string, string] {
  let quoted = false;
  for (let at = 0; at < text.length; at++) {
    const char = text[at];
    if (char === "\\" && quoted) at++;
    else if (char === '"') quoted = !quoted;
    else if (!quoted && char === "/" && text[at + 1] === "/") return [text.slice(0, at), text.slice(at)];
  }
  return [text, ""];
}

/** The explorer's rows shown: an entry under a folded folder is not. Entries come in the
 * library's order, each folder followed by what is under it. */
export function visible(entries: readonly CodeEntry[], folded: ReadonlySet<string>): CodeEntry[] {
  const shown: CodeEntry[] = [];
  let hiddenBelow: number | null = null;
  for (const entry of entries) {
    if (hiddenBelow !== null && entry.depth > hiddenBelow) continue;
    hiddenBelow = entry.folder && folded.has(entry.path) ? entry.depth : null;
    shown.push(entry);
  }
  return shown;
}

/** The marks a declaration stands for: an Artifact's made evals, an eval, or a macro's evals. */
export function marks(declares: CodeDeclares): CodeMark[] {
  if (declares.kind === "artifact") return declares.made;
  if (declares.kind === "eval") return [declares.mark];
  return declares.evals;
}

/** Whether `declares` is what `opened` opened: an `artf` line its Artifact's own tab, an eval
 * line its eval's tab, a macro's eval line any of its evals' tabs. */
export function isOpened(declares: CodeDeclares, opened: Opening | null): boolean {
  if (opened === null) return false;
  if (declares.kind === "artifact") return declares.node === opened.node && (opened.tab === null || opened.tab === opened.node);
  if (declares.kind === "eval") return declares.mark.tab === opened.tab;
  return declares.evals.some((mark) => mark.tab === opened.tab);
}

/** Where `opened` is declared: its file and line; for an eval a macro made, the line of the call
 * that made it, which is its Artifact's own, before the macro's line that stands for them all.
 * None when the Run's code does not declare it. */
export function where(code: RunCode, opened: Opening | null): { path: string; number: number } | null {
  if (opened === null) return null;
  let shared: { path: string; number: number } | null = null;
  for (const file of code.files) {
    for (const line of file.lines) {
      const declares = line.declares;
      const at = { path: file.path, number: line.number };
      if (declares.kind === "artifact" && opened.tab !== null && declares.made.some((mark) => mark.tab === opened.tab)) return at;
      if (declares.kind === "shared") shared ??= isOpened(declares, opened) ? at : null;
      else if (isOpened(declares, opened)) return at;
    }
  }
  return shared;
}

/** The file the Code view opens on: the opened Artifact's or eval's, else the first whose light
 * is not GREEN, else the first. */
export function opening(code: RunCode, opened: Opening | null): string | null {
  const at = where(code, opened);
  if (at) return at.path;
  const lights = new Map(code.entries.map((entry) => [entry.path, entry.light]));
  const unsettled = code.files.find((file) => {
    const light = lights.get(file.path);
    return light !== undefined && light !== null && light !== "green";
  });
  return (unsettled ?? code.files[0])?.path ?? null;
}

/** A verdict's look: its icon, its colour's token and its word. */
export type Look = { icon: IconName; colour: string; word: string };

const WORDS: Record<CodeWord, Look> = {
  green: { icon: "green", colour: "--green", word: "GREEN" },
  red: { icon: "red", colour: "--red", word: "RED" },
  error: { icon: "error", colour: "--error", word: "ERROR" },
  running: { icon: "running", colour: "--running", word: "Running" },
  human: { icon: "human", colour: "--human", word: "Waiting for a person" },
  waiting: { icon: "waiting", colour: "--queued", word: "Waiting" },
  blocked: { icon: "blocked", colour: "--blocked", word: "Blocked" },
};

/** An eval the Run did not select. */
export const NOT_RUN: Look = { icon: "notrun", colour: "--ink-2", word: "not part of this Run" };

/** The look of an eval's verdict, or of an eval the Run did not select. */
export function wordLook(mark: CodeMark): Look {
  return mark.verdict ? WORDS[mark.verdict.word] : NOT_RUN;
}

/** The look of a light: an Artifact's, a macro eval line's or a file's. */
export function lightLook(light: Light | null): Look {
  return light === null ? NOT_RUN : { ...LIGHTS[light], word: "" };
}

/** A declaration's key, unique in the Run's code. */
export const keyOf = (path: string, number: number): string => `${path}:${number}`;
