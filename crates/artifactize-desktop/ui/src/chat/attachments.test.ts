import { describe, expect, it } from "vitest";
import { MAX_ATTACHMENTS, MEDIA_BYTES, TEXT_BYTES, link, overBound, pickable, type Attached } from "./attachments";

const image = (bytes: number): Attached => ({
  attachment: { kind: "image", mimeType: "image/png", data: "A".repeat(bytes) },
  name: "shot.png",
});
const file = (bytes: number): Attached => ({
  attachment: { kind: "file", name: "notes.txt", mimeType: "text/plain", text: "a".repeat(bytes) },
  name: "notes.txt",
});

describe("a message's attachments stay within the library's bounds", () => {
  it("counts them, their images and their files' text together", () => {
    expect(overBound([], image(MEDIA_BYTES))).toBeNull();
    expect(overBound([image(MEDIA_BYTES - 1)], image(2))).toMatch(/at most 4 MiB/);
    expect(overBound([file(TEXT_BYTES)], file(1))).toMatch(/at most 256 KiB/);
    const many = Array.from({ length: MAX_ATTACHMENTS }, () => link("https://example.com/"));
    expect(overBound(many.slice(1), link("https://example.com/"))).toBeNull();
    expect(overBound(many, link("https://example.com/"))).toMatch(/at most 10 attachments/);
  });

  it("offers only what the agent reads", () => {
    expect(pickable({ images: false, files: false })).toBeNull();
    expect(pickable({ images: true, files: false })).toBe("image/png,image/jpeg,image/gif,image/webp");
    expect(pickable({ images: false, files: true })).toBe("");
  });

  it("takes only web links", () => {
    expect(link(" https://example.com/a ").attachment).toEqual({ kind: "link", uri: "https://example.com/a" });
    expect(() => link("javascript:alert(1)")).toThrow(/http/);
    expect(() => link(`https://example.com/${"a".repeat(8 * 1024)}`)).toThrow(/too long/);
  });
});
