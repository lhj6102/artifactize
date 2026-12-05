import { describe, expect, it } from "vitest";
import type { ChatMention } from "../ipc/client";
import { mentionAt, mentionIcon, mentionName, sameMention, withMention } from "./mentions";

const file: ChatMention = { kind: "file", path: "release/notes.md", folder: false };
const folder: ChatMention = { kind: "file", path: "release", folder: true };
const run: ChatMention = { kind: "run", id: "run-7" };
const artifact: ChatMention = { kind: "artifact", name: "ship" };

describe("mentionAt", () => {
  it("finds the @ word the caret ends, at the start or after a space", () => {
    expect(mentionAt("@", 1)).toEqual({ start: 0, query: "" });
    expect(mentionAt("fix @rel", 8)).toEqual({ start: 4, query: "rel" });
    expect(mentionAt("fix\n@rel", 8)).toEqual({ start: 4, query: "rel" });
    expect(mentionAt("fix @rel and more", 8)).toEqual({ start: 4, query: "rel" });
  });

  it("is no mention inside a word, after a space, or with the caret elsewhere", () => {
    expect(mentionAt("me@example.com", 14)).toBeNull();
    expect(mentionAt("fix @rel ", 9)).toBeNull();
    expect(mentionAt("fix @rel", 3)).toBeNull();
    expect(mentionAt("fix", 3)).toBeNull();
    expect(mentionAt("@@", 2)).toBeNull();
  });
});

describe("withMention", () => {
  it("puts the chosen name in the @ word's place, with one space after it", () => {
    expect(withMention("fix @rel", { start: 4, query: "rel" }, file)).toEqual({ text: "fix @release/notes.md ", caret: 22 });
    expect(withMention("@ then", { start: 0, query: "" }, run)).toEqual({ text: "@run-7 then", caret: 7 });
    expect(withMention("see @sh please", { start: 4, query: "sh" }, artifact)).toEqual({ text: "see @ship please", caret: 10 });
  });
});

describe("a mention's name and icon", () => {
  it("names a file by its path, a folder with its slash, an Artifact and a Run by theirs", () => {
    expect([file, folder, artifact, run].map(mentionName)).toEqual(["release/notes.md", "release/", "ship", "run-7"]);
    expect([file, folder, artifact, run].map(mentionIcon)).toEqual(["file", "folder", "artifact", "run"]);
  });

  it("knows the same thing named twice, and a file from a folder of its name", () => {
    expect(sameMention(file, { ...file })).toBe(true);
    expect(sameMention(folder, { kind: "file", path: "release", folder: false })).toBe(false);
    expect(sameMention(run, artifact)).toBe(false);
  });
});
