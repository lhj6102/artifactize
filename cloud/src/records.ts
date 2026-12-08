import type { Session } from "./auth.js";
import { body, DAY_MS, decodeJson, HttpError, isoTime, json, noContent, object, parseJson, readBytes } from "./http.js";
import type { Clock, Env } from "./http.js";
import { ciPublisherId, teamNotFound, teamRole, userPublisherId } from "./teams.js";
import type { TeamAccess } from "./teams.js";

// Wire limits shared with the artifactize client. The execution is opaque to the store.
const RECORD_SCHEMA = 3;
const MAX_SUMMARY_BYTES = 256 * 1024;
const MAX_FULL_BYTES = 16 * 1024 * 1024;
const MAX_KEYS = 1_000;
// Allow even a fully escaped JSON spelling of a batch of 1,000 hex keys.
const LOOKUP_BODY_BYTES = 512 * 1024;
const REUSE_KEY = /^[0-9a-f]{64}$/;
// A unique object that never becomes visible in the index is abandoned after a day.
const STAGE_LIFETIME_MS = DAY_MS;
// Reads and writes both renew a record's 90-day retention.
const RECORD_IDLE_MS = 90 * DAY_MS;
// R2 accepts up to 1,000 deletions per call; page D1 work to the same size.
const CLEANUP_BATCH = 1_000;
// Use finer-than-millisecond stamps to disambiguate simultaneous updates of a key.
const MICROS_PER_MS = 1_000;

interface IndexedRecord {
  key: string;
  objectId: string;
  publisher: string;
  publishedUs: number;
}

const INDEX_FIELDS = "reuse_key AS key, object_id AS objectId, publisher, published_us AS publishedUs";

function keyFrom(value: string): string {
  if (!REUSE_KEY.test(value)) throw new HttpError(400, "Keys must be lowercase 64-digit hexadecimal reuse keys.");
  return value;
}

function kindOf(result: unknown): unknown {
  return result && typeof result === "object" && "kind" in result ? result.kind : undefined;
}

function recordPayload(bytes: Uint8Array, key: string, session: Session): Uint8Array | string {
  const text = decodeJson(bytes);
  const record = object(parseJson(text));
  const kind = kindOf(record.result);
  if (record.schema !== RECORD_SCHEMA || record.key !== key ||
      (kind !== "agent" && kind !== "runtime" && kind !== "human")) {
    throw new HttpError(400, `Records require schema ${RECORD_SCHEMA}, the path's key and a result kind.`);
  }
  const execution = record.execution == null ? undefined : object(record.execution);
  const limit = execution ? MAX_FULL_BYTES : MAX_SUMMARY_BYTES;
  if (bytes.byteLength > limit) throw new HttpError(413, `Record exceeds ${limit} bytes.`);
  // A full record can mirror the embedded execution. CI cannot hide a Human result
  // there (or present a Human profile) behind a different top-level result.
  if (session.kind === "ci" && [kind, kindOf(record.profile), kindOf(execution?.result),
      kindOf(execution?.profile)].includes("human")) {
    throw new HttpError(403, "Human sign-offs require a user session.");
  }

  // Normally store the original bytes (apart from leading JSON whitespace). If we
  // must remove caller-supplied stamps, preserve JSON numbers, including Rust u64s.
  if (!("publisher" in record || "publishedAt" in record)) return bytes.subarray(bytes.indexOf(0x7b));
  return withoutStamps(text);
}

// Workerd implements the JSON source context and raw primitive serialization. The
// Workers type declarations do not yet describe these ECMAScript APIs.
const losslessJson = JSON as JSON & {
  parse(text: string, reviver: (key: string, value: unknown, context?: { source?: string }) => unknown): unknown;
  rawJSON(source: string): object;
};

function withoutStamps(text: string): string {
  const payload = object(losslessJson.parse(text, (_key: string, value: unknown, context?: { source?: string }) =>
    typeof value === "number" && !Number.isSafeInteger(value) && context?.source !== undefined
      ? losslessJson.rawJSON(context.source)
      : value,
  ));
  delete payload.publisher;
  delete payload.publishedAt;
  return JSON.stringify(payload);
}

interface RecordAccess {
  // Placeholders 1 and 2 are the team ID and member/token ID respectively.
  predicate: string;
  id: string | number;
  publisherId: string;
  publisher: string;
}

async function recordAccess(db: D1Database, session: Session, teamId: string, write: boolean): Promise<RecordAccess> {
  if (session.kind === "user") {
    await teamRole(db, teamId, session.user.id);
    return {
      predicate: "EXISTS (SELECT 1 FROM members WHERE team_id = ?1 AND user_id = ?2)",
      id: session.user.id,
      publisherId: userPublisherId(session.user.id),
      publisher: session.user.login,
    };
  }
  if (session.teamId !== teamId) throw teamNotFound();
  if (write && !session.canPublish) throw new HttpError(403, "This token lacks the publish scope.");
  return {
    predicate: `EXISTS (SELECT 1 FROM ci_tokens WHERE team_id = ?1 AND id = ?2${write ? " AND can_publish = 1" : ""})`,
    id: session.id,
    publisherId: ciPublisherId(session.id),
    publisher: session.name,
  };
}

function stamp({ publisher, publishedUs }: Pick<IndexedRecord, "publisher" | "publishedUs">) {
  const remainder = (publishedUs % MICROS_PER_MS).toString().padStart(3, "0");
  const publishedAt = `${isoTime(Math.floor(publishedUs / MICROS_PER_MS)).slice(0, -1)}${remainder}Z`;
  return { publisher, publishedAt };
}

export async function publish(request: Request, env: Env, session: Session, teamId: string, reuseKey: string, now: Clock): Promise<Response> {
  const db = env.DB;
  const access = await recordAccess(db, session, teamId, true);
  const key = keyFrom(reuseKey);
  const payload = recordPayload(await readBytes(request, MAX_FULL_BYTES), key, session);
  const objectId = crypto.randomUUID();
  await db.prepare("INSERT INTO record_objects (id, state, discard_at) VALUES (?, 'staged', ?)")
    .bind(objectId, now() + STAGE_LIFETIME_MS).run();
  try {
    await env.RECORDS.put(objectId, payload);
    const at = now();
    const indexed = await db.prepare(`
      INSERT INTO record_index (team_id, reuse_key, object_id, publisher_id, publisher, published_us, touched_at)
      SELECT ?1, ?3, ?4, ?5, ?6, ?7, ?8
      WHERE ${access.predicate} AND EXISTS (
        SELECT 1 FROM record_objects WHERE id = ?4 AND state = 'staged' AND discard_at > ?8
      )
      ON CONFLICT (team_id, reuse_key) DO UPDATE SET
        object_id = excluded.object_id, publisher_id = excluded.publisher_id, publisher = excluded.publisher,
        published_us = max(excluded.published_us, record_index.published_us + 1),
        touched_at = max(excluded.touched_at, record_index.touched_at)
      RETURNING publisher, published_us AS publishedUs
    `).bind(teamId, access.id, key, objectId, access.publisherId, access.publisher, at * MICROS_PER_MS, at)
      .first<Pick<IndexedRecord, "publisher" | "publishedUs">>();
    if (!indexed) throw teamNotFound();
    return json(stamp(indexed), 201);
  } catch (error) {
    // Don't retire an object if the index transaction committed but its reply was lost.
    await db.prepare("UPDATE record_objects SET state = 'retired', discard_at = NULL WHERE id = ? AND state = 'staged'")
      .bind(objectId).run().catch(() => undefined);
    throw error;
  }
}

async function* lookupJson(env: Env, records: IndexedRecord[]): AsyncGenerator<Uint8Array> {
  const encoder = new TextEncoder();
  yield encoder.encode('{"records":{');
  let separator = "";
  for (const record of records) {
    const entry = await env.RECORDS.get(record.objectId);
    if (!entry) {
      // An in-flight lookup can race a replacement or deletion. Missing storage for
      // an object still in the index is an error, not a cache miss.
      const current = await env.DB.prepare("SELECT 1 FROM record_index WHERE object_id = ?").bind(record.objectId).first();
      if (current) throw new Error("An indexed review record has no body.");
      continue;
    }
    const stamps = JSON.stringify(stamp(record));
    yield encoder.encode(`${separator}"${record.key}":${stamps.slice(0, -1)},`);
    let firstChunk = true;
    for await (const chunk of entry.body) {
      // Each R2 object holds an un-stamped JSON object starting with '{'. Insert
      // the index's authoritative stamps without parsing any of the stored body.
      yield firstChunk ? chunk.subarray(1) : chunk;
      firstChunk = false;
    }
    separator = ",";
  }
  yield encoder.encode("}}");
}

export async function lookup(request: Request, env: Env, session: Session, teamId: string, now: Clock): Promise<Response> {
  const db = env.DB;
  const access = await recordAccess(db, session, teamId, false);
  const { keys } = await body(request, LOOKUP_BODY_BYTES);
  if (!Array.isArray(keys) || keys.length > MAX_KEYS ||
      !keys.every((key: unknown) => typeof key === "string" && REUSE_KEY.test(key))) {
    throw new HttpError(400, `Supply at most ${MAX_KEYS} lowercase 64-digit hexadecimal reuse keys.`);
  }
  // json_each binds the key set as one parameter, below D1's per-query parameter cap.
  const { results } = await db.prepare(`
    UPDATE record_index SET touched_at = max(touched_at, ?3)
    WHERE team_id = ?1 AND ${access.predicate} AND reuse_key IN (SELECT value FROM json_each(?4))
    RETURNING ${INDEX_FIELDS}
  `).bind(teamId, access.id, now(), JSON.stringify(keys)).all<IndexedRecord>();
  // A legal batch can far exceed isolate memory. Stream bodies directly from R2.
  const chunks = lookupJson(env, results);
  const stream = new ReadableStream<Uint8Array>({
    async pull(controller) {
      const chunk = await chunks.next();
      if (chunk.done) controller.close();
      else controller.enqueue(chunk.value);
    },
    async cancel() {
      await chunks.return(undefined);
    },
  });
  return new Response(stream, {
    headers: { "Content-Type": "application/json", "Cache-Control": "no-store" },
  });
}

export async function deleteRecord({ db, teamId, userId, role }: TeamAccess, reuseKey: string): Promise<Response> {
  if (role !== "owner") throw new HttpError(403, "Only an owner can do that.");
  await db.prepare(`
    DELETE FROM record_index WHERE team_id = ?1 AND reuse_key = ?3 AND EXISTS (
      SELECT 1 FROM members WHERE team_id = ?1 AND user_id = ?2 AND role = 'owner'
    )
  `).bind(teamId, userId, keyFrom(reuseKey)).run();
  return noContent();
}

export async function drainRetired(env: Env, at: number): Promise<number> {
  const db = env.DB;
  // Claim expired uploads before deletion so they cannot be activated by a racing PUT.
  const { results } = await db.prepare(`
    UPDATE record_objects SET state = 'retired', discard_at = NULL WHERE id IN (
      SELECT id FROM record_objects WHERE state = 'retired' OR (state = 'staged' AND discard_at <= ?) LIMIT ?
    ) RETURNING id
  `).bind(at, CLEANUP_BATCH).all<{ id: string }>();
  const ids = results.map(row => row.id);
  if (ids.length === 0) return 0;
  await env.RECORDS.delete(ids);
  await db.prepare("DELETE FROM record_objects WHERE id IN (SELECT value FROM json_each(?))")
    .bind(JSON.stringify(ids)).run();
  return ids.length;
}

export async function cleanup(env: Env, at: number): Promise<void> {
  const db = env.DB;
  await db.batch([
    db.prepare("DELETE FROM device_flows WHERE expires_at <= ?").bind(at),
    db.prepare("DELETE FROM invites WHERE expires_at <= ?").bind(at),
  ]);
  const expire = db.prepare(`
    DELETE FROM record_index WHERE rowid IN (
      SELECT rowid FROM record_index WHERE touched_at <= ? LIMIT ?
    ) RETURNING rowid
  `).bind(at - RECORD_IDLE_MS, CLEANUP_BATCH);
  while ((await expire.all()).results.length === CLEANUP_BATCH) {
    // Each statement commits a bounded batch and queues its bodies for deletion.
  }
  while (await drainRetired(env, at) === CLEANUP_BATCH) {
    // A deletion is acknowledged in D1 only after R2 confirms it.
  }
}
