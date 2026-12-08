export interface Env {
  DB: D1Database;
  RECORDS: R2Bucket;
  GITHUB_CLIENT_ID: string;
  GITHUB_CLIENT_SECRET: string;
  GITHUB_BASE_URL?: string;
}

export type Clock = () => number;

export class HttpError extends Error {
  constructor(readonly status: number, message: string) {
    super(message);
  }
}

export function json(body: unknown, status = 200): Response {
  return Response.json(body, { status, headers: { "Cache-Control": "no-store" } });
}

export function errorResponse(error: unknown): Response {
  // Platform and upstream errors may contain request URLs or credentials.
  const failure = error instanceof HttpError ? error : new HttpError(500, "Internal review store error.");
  const response = json({ error: failure.message }, failure.status);
  if (failure.status === 401) response.headers.set("WWW-Authenticate", "Bearer");
  return response;
}

export function noContent(): Response {
  return new Response(null, { status: 204, headers: { "Cache-Control": "no-store" } });
}

export function object(value: unknown): Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    throw new HttpError(400, "Expected a JSON object.");
  }
  return value as Record<string, unknown>;
}

export async function readBytes(request: Request, limit: number): Promise<Uint8Array> {
  const tooLarge = () => new HttpError(413, `Request exceeds ${limit} bytes.`);
  if (Number(request.headers.get("Content-Length")) > limit) throw tooLarge();
  if (!request.body) return new Uint8Array();
  const reader = request.body.getReader();
  try {
    const chunks: Uint8Array[] = [];
    let size = 0;
    for (;;) {
      const chunk = await reader.read();
      if (chunk.done) break;
      size += chunk.value.byteLength;
      if (size > limit) {
        await reader.cancel();
        throw tooLarge();
      }
      chunks.push(chunk.value);
    }
    if (chunks.length === 1) return chunks[0];
    const bytes = new Uint8Array(size);
    let offset = 0;
    for (const chunk of chunks) {
      bytes.set(chunk, offset);
      offset += chunk.byteLength;
    }
    return bytes;
  } finally {
    reader.releaseLock();
  }
}

export function decodeJson(bytes: Uint8Array): string {
  try {
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(bytes);
  } catch {
    throw new HttpError(400, "Expected UTF-8 JSON.");
  }
}

export function parseJson(text: string): unknown {
  try {
    return JSON.parse(text) as unknown;
  } catch {
    throw new HttpError(400, "Expected valid JSON.");
  }
}

// Non-record inputs need only room for the requested names or device code.
const CONTROL_BODY_BYTES = 4 * 1024;

export async function body(request: Request, limit = CONTROL_BODY_BYTES): Promise<Record<string, unknown>> {
  return object(parseJson(decodeJson(await readBytes(request, limit))));
}

export function randomToken(): string {
  // 256 bits from the Workers CSPRNG; hex is safe in headers and URL segments.
  return encodeHex(crypto.getRandomValues(new Uint8Array(32)));
}

function encodeHex(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

export async function sha256(secret: string): Promise<string> {
  return encodeHex(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(secret))));
}

export const DAY_MS = 86_400_000;
export const SECOND_MS = 1_000;
export const isoTime = (ms: number): string => new Date(ms).toISOString();
