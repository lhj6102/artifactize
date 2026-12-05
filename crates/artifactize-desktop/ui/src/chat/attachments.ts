// What a person attaches to a message, read in the window: images and text files the agent said
// it reads, and links. The library checks the same bounds again; reading here only says early
// why something cannot go, and the window never learns where a file lies, only its name.
import type { ChatAgentAccepts, ChatAttachment, ChatToolContent } from "../ipc/client";

/** Images the agents' CLIs read, which the conversation also shows inline. */
export const IMAGE_TYPES = ["image/png", "image/jpeg", "image/gif", "image/webp"];
/** The library's bounds on one message's attachments. */
export const MAX_ATTACHMENTS = 10;
export const MEDIA_BYTES = 4 * 1024 * 1024;
export const TEXT_BYTES = 256 * 1024;
const LINK_BYTES = 8 * 1024;

/** An attachment waiting in a composer, with what the composer calls it. */
export type Attached = { attachment: ChatAttachment; name: string };

/** Display an attachment already in the composer until the library returns the saved turn. */
export function preview({ attachment }: Attached): ChatToolContent {
  switch (attachment.kind) {
    case "image":
    case "mention": return attachment;
    case "file": return { kind: "resource", uri: attachment.name, mimeType: attachment.mimeType, text: attachment.text, truncated: false };
    case "link": return { ...attachment, label: null };
  }
}

/** What the Attach picker offers for an agent, as an `accept` list; `null` offers nothing. */
export function pickable(accepts: ChatAgentAccepts): string | null {
  if (accepts.files) return "";
  return accepts.images ? IMAGE_TYPES.join(",") : null;
}

/** Read a picked or pasted file as the attachment it can be, or say why it cannot. */
export async function readFile(file: File, accepts: ChatAgentAccepts): Promise<Attached> {
  const bytes = new Uint8Array(await read(file));
  if (IMAGE_TYPES.includes(file.type) && accepts.images) {
    return {
      attachment: { kind: "image", mimeType: file.type, data: base64(bytes) },
      name: file.name || "Image",
    };
  }
  if (!accepts.files) {
    throw new Error(
      accepts.images
        ? "This agent reads PNG, JPEG, GIF and WebP images only."
        : "This agent does not read attached files.",
    );
  }
  let text: string;
  try {
    text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    throw new Error(`${file.name} is not a text file${accepts.images ? " or a PNG, JPEG, GIF or WebP image" : ""}.`);
  }
  return {
    attachment: { kind: "file", name: file.name, mimeType: file.type || "text/plain", text },
    name: file.name,
  };
}

/** A link as typed, or why it cannot be attached. */
export function link(typed: string): Attached {
  const uri = typed.trim();
  let parsed: URL;
  try {
    parsed = new URL(uri);
  } catch {
    throw new Error("A link starts with http:// or https://.");
  }
  if (!["http:", "https:"].includes(parsed.protocol) || parsed.host === "") {
    throw new Error("A link starts with http:// or https://.");
  }
  if (new TextEncoder().encode(uri).length > LINK_BYTES) throw new Error("This link is too long to attach.");
  return { attachment: { kind: "link", uri }, name: uri };
}

/** Why `next` cannot join `attached`, or `null` when it fits the message's bounds. */
export function overBound(attached: readonly Attached[], next: Attached): string | null {
  const all = [...attached, next];
  if (all.length > MAX_ATTACHMENTS) return `A message can carry at most ${MAX_ATTACHMENTS} attachments.`;
  const media = all.reduce((sum, { attachment }) => sum + (attachment.kind === "image" ? attachment.data.length : 0), 0);
  if (media > MEDIA_BYTES) return `Attached images can hold at most ${MEDIA_BYTES / (1024 * 1024)} MiB together.`;
  const text = all.reduce(
    (sum, { attachment }) => sum + (attachment.kind === "file" ? new TextEncoder().encode(attachment.text).length : 0),
    0,
  );
  if (text > TEXT_BYTES) return `Attached files can hold at most ${TEXT_BYTES / 1024} KiB of text together.`;
  return null;
}

function read(file: Blob): Promise<ArrayBuffer> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as ArrayBuffer);
    reader.onerror = () => reject(new Error("The file could not be read."));
    reader.readAsArrayBuffer(file);
  });
}

function base64(bytes: Uint8Array): string {
  let binary = "";
  for (let at = 0; at < bytes.length; at += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
  }
  return btoa(binary);
}
