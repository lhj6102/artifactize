// What `@` names in the composer (J-CHAT-MENTION): where the word being typed starts, what a
// mention is called, and the composer's text once one is chosen. What `@` finds is the
// library's (`chatMentions`); this only reads the composer's text.
import type { ChatMention } from "../ipc/client";

/** The `@` word the caret ends: an `@` at the start or after a space, then what is typed up to
 * the caret, with no space in it. */
export type MentionAt = { start: number; query: string };

export function mentionAt(text: string, caret: number): MentionAt | null {
  const before = text.slice(0, caret);
  const word = /(?:^|\s)@([^\s@]*)$/.exec(before);
  if (!word) return null;
  const query = word[1];
  return { start: before.length - query.length - 1, query };
}

/** What a mention is called, in the composer and in the conversation: a path from the
 * checkout's root (a folder's ending in `/`), an Artifact's name or a Run's ID. */
export function mentionName(mention: ChatMention): string {
  switch (mention.kind) {
    case "file":
      return mention.folder ? `${mention.path}/` : mention.path;
    case "artifact":
      return mention.name;
    case "run":
      return mention.id;
  }
}

/** The icon a mention is drawn with. */
export function mentionIcon(mention: ChatMention): "file" | "folder" | "artifact" | "run" {
  return mention.kind === "file" ? (mention.folder ? "folder" : "file") : mention.kind;
}

/** The same thing named twice. */
export function sameMention(one: ChatMention, other: ChatMention): boolean {
  return mentionName(one) === mentionName(other) && one.kind === other.kind;
}

/** The composer's text and caret once `mention` takes the `@` word at `at`, which the caret
 * ends: the word becomes `@name`, followed by a space. */
export function withMention(text: string, at: MentionAt, mention: ChatMention): { text: string; caret: number } {
  const end = at.start + 1 + at.query.length;
  const written = `@${mentionName(mention)} `;
  const rest = text.slice(end).replace(/^ /, "");
  return { text: text.slice(0, at.start) + written + rest, caret: at.start + written.length };
}
