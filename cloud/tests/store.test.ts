import { afterEach, beforeEach, expect, test } from "vitest";
import { DAY, fails, Fixture, jsonAt, noContent, START } from "./fixture.js";

const ALICE = { id: 10, login: "alice" };
const BOB = { id: 20, login: "bob" };
const CAROL = { id: 30, login: "carol" };
const KEY = "1".repeat(64);
const OTHER_KEY = "2".repeat(64);
const NOT_FOUND_KEY = "3".repeat(64);
let service: Fixture;

beforeEach(async () => { service = await Fixture.start(); }, 30_000);
afterEach(async () => { await service?.dispose(); });

function record(key: string, kind: "human" | "runtime" = "runtime") {
  return {
    schema: 3, key, evalDefHash: "a".repeat(64), fingerprints: { app: "b".repeat(64) },
    verdict: "GREEN", evalId: "app/check", runId: "run-1", requestId: "req-1", executionId: "exec-1",
    profile: kind === "runtime" ? { kind, command: "echo", args: [] } : { kind },
    options: {}, result: { verdict: "GREEN", kind, issues: [] }, usage: null,
    startedAt: "2025-02-01T00:00:00Z", completedAt: "2025-02-01T00:00:01Z",
  };
}

function entry(team: string, key = KEY): string {
  return `/v1/teams/${team}/entries/${key}`;
}

function lookup(team: string, token: string, keys: string[], at?: number) {
  return service.send("POST", `/v1/teams/${team}/lookup`, { token, value: { keys }, at });
}

async function shared() {
  const alice = await service.signIn(ALICE);
  const bob = await service.signIn(BOB);
  const team = await service.createTeam(alice);
  const { code } = await service.issueInvite(alice, team.id);
  expect(await jsonAt(await service.accept(bob, code), 200)).toEqual({ ...team, role: "member" });
  return { alice, bob, team, base: `/v1/teams/${team.id}` };
}

function pending(interval: number) {
  return { error: expect.any(String), pending: true, interval };
}

test("OAuth pending, slow down and success, then relogin refreshes login and logout revokes only that session", async () => {
  const device = await service.device(ALICE, [
    { error: "authorization_pending" }, { error: "slow_down", interval: 12 }, { error: "authorization_pending" },
  ]);
  expect(device).toEqual({
    deviceCode: expect.any(String), userCode: "ABCD-EFGH", verificationUri: "https://github.test/login/device",
    interval: 5, expiresIn: 900,
  });
  expect(await jsonAt(await service.poll(device.deviceCode, START + 5_000), 428)).toEqual(pending(5));
  expect(await jsonAt(await service.poll(device.deviceCode, START + 10_000), 428)).toEqual(pending(12));
  expect(await jsonAt(await service.poll(device.deviceCode, START + 22_000), 428)).toEqual(pending(12));
  const { token, user } = await jsonAt<{ token: string; user: typeof ALICE }>(
    await service.poll(device.deviceCode, START + 34_000), 200,
  );
  expect(user).toEqual(ALICE);
  expect(await jsonAt(await service.send("GET", "/v1/whoami", { token }), 200)).toEqual({
    kind: "user", user: ALICE, teams: [],
  });
  await fails(await service.poll(device.deviceCode, START + 46_000), 410);
  const renamed = { ...ALICE, login: "alice-new" };
  const otherToken = await service.signIn(renamed);
  expect(otherToken).not.toBe(token);
  expect(await jsonAt(await service.send("GET", "/v1/whoami", { token }), 200)).toEqual({
    kind: "user", user: renamed, teams: [],
  });
  await noContent(await service.send("DELETE", "/v1/auth/session", { token }));
  await fails(await service.send("GET", "/v1/whoami", { token }), 401);
  expect(await jsonAt(await service.send("GET", "/v1/whoami", { token: otherToken }), 200)).toEqual({
    kind: "user", user: renamed, teams: [],
  });
});

test("OAuth expiry and denial end the flow; slow down without an interval backs off", async () => {
  const localExpiry = await service.device(ALICE, [{ error: "slow_down" }]);
  expect(await jsonAt(await service.poll(localExpiry.deviceCode, START + 5_000), 428)).toEqual(pending(10));
  await fails(await service.poll(localExpiry.deviceCode, START + 900_000), 410);
  for (const error of ["expired_token", "access_denied"]) {
    const device = await service.device(ALICE, [{ error }]);
    await fails(await service.poll(device.deviceCode, START + 5_000), 410);
    await fails(await service.poll(device.deviceCode, START + 10_000), 410);
  }
  await fails(await service.send("GET", "/v1/teams"), 401);
});

test("team names are unique only per creator; outsiders see 404; deletion removes access and the team's resources", async () => {
  const { alice, bob, team, base } = await shared();
  const sameName = await service.createTeam(bob, team.name);
  expect(sameName.id).not.toBe(team.id);
  expect(team.id).toMatch(/^[a-zA-Z0-9_-]+$/);
  await fails(await service.send("POST", "/v1/teams", { token: alice, value: { name: team.name } }), 409);
  expect(await jsonAt(await service.send("GET", "/v1/teams", { token: alice }), 200)).toEqual([team]);
  expect(await jsonAt(await service.send("GET", "/v1/whoami", { token: bob }), 200)).toEqual({
    kind: "user", user: BOB, teams: expect.arrayContaining([sameName, { ...team, role: "member" }]),
  });
  await fails(await service.send("GET", `/v1/teams/${sameName.id}/members`, { token: alice }), 404);
  await fails(await lookup(sameName.id, alice, [KEY]), 404);
  await fails(await service.send("DELETE", base, { token: bob }), 403);
  const invite = await service.issueInvite(alice, team.id);
  const ci = await service.createToken(alice, team.id, "build", ["read", "publish"]);
  await jsonAt(await service.send("PUT", entry(team.id), { token: ci.token, value: record(KEY) }), 201);
  await noContent(await service.send("DELETE", base, { token: alice }));
  const carol = await service.signIn(CAROL);
  await fails(await service.accept(carol, invite.code), 410);
  await fails(await service.send("GET", "/v1/whoami", { token: ci.token }), 401);
  await fails(await lookup(team.id, bob, [KEY]), 404);
  const recreated = await service.createTeam(alice, team.name);
  expect(recreated.id).not.toBe(team.id);
  expect(await jsonAt(await lookup(recreated.id, alice, [KEY]), 200)).toEqual({ records: {} });
});

test("invites expire in seven days, and racing acceptances can create only one membership", async () => {
  const alice = await service.signIn(ALICE);
  const bob = await service.signIn(BOB);
  const carol = await service.signIn(CAROL);
  const team = await service.createTeam(alice);
  const { code, expiresAt } = await service.issueInvite(alice, team.id);
  expect(expiresAt).toBe(new Date(START + 7 * DAY).toISOString());
  const responses = await Promise.all([service.accept(bob, code, START + 7 * DAY - 1), service.accept(carol, code, START + 7 * DAY - 1)]);
  expect(responses.map(response => response.status).sort()).toEqual([200, 410]);
  for (const response of responses) {
    if (response.status === 200) expect(await jsonAt(response, 200)).toEqual({ ...team, role: "member" });
    else await fails(response, 410);
  }
  const fresh = await service.issueInvite(alice, team.id);
  await fails(await service.accept(bob, fresh.code, START + 7 * DAY), 410);
  expect(await jsonAt(await service.send("GET", `/v1/teams/${team.id}/members`, { token: alice }), 200))
    .toEqual([ { ...ALICE, role: "owner" }, { ...(responses[0].status === 200 ? BOB : CAROL), role: "member" } ]);
});

test("owners manage roles and member leave/removal purges only the requested publisher's records", async () => {
  const { alice, bob, team, base } = await shared();
  const role = (token: string, id: number, role: string) => service.send("PATCH", `${base}/members/${id}`, { token, value: { role } });
  const leave = (token: string, id: number, purge = false) => service.send("DELETE", `${base}/members/${id}${purge ? "?purge=1" : ""}`, { token });
  expect(await jsonAt(await service.send("GET", `${base}/members`, { token: bob }), 200)).toEqual([
    { ...ALICE, role: "owner" }, { ...BOB, role: "member" },
  ]);
  await fails(await role(bob, BOB.id, "owner"), 403);
  await fails(await leave(bob, ALICE.id), 403);
  await fails(await role(alice, ALICE.id, "member"), 409);
  const aliceRecord = record(KEY, "human");
  const bobRecord = record(OTHER_KEY);
  await jsonAt(await service.send("PUT", entry(team.id), { token: alice, value: aliceRecord }), 201);
  await jsonAt(await service.send("PUT", entry(team.id, OTHER_KEY), { token: bob, value: bobRecord }), 201);
  await fails(await leave(alice, ALICE.id, true), 409);
  expect(await jsonAt(await lookup(team.id, alice, [KEY, OTHER_KEY]), 200)).toMatchObject({ records: { [KEY]: aliceRecord, [OTHER_KEY]: bobRecord } });
  expect(await jsonAt(await role(alice, BOB.id, "owner"), 200)).toEqual({ ...BOB, role: "owner" });
  expect(await jsonAt(await role(bob, ALICE.id, "member"), 200)).toEqual({ ...ALICE, role: "member" });
  await noContent(await leave(alice, ALICE.id));
  await fails(await lookup(team.id, alice, [KEY]), 404);
  expect(await jsonAt(await lookup(team.id, bob, [KEY, OTHER_KEY]), 200)).toMatchObject({ records: { [KEY]: aliceRecord, [OTHER_KEY]: bobRecord } });
  const rejoin = await service.issueInvite(bob, team.id);
  await jsonAt(await service.accept(alice, rejoin.code), 200);
  await noContent(await leave(bob, ALICE.id, true));
  expect(await jsonAt(await lookup(team.id, bob, [KEY, OTHER_KEY]), 200)).toEqual({ records: { [OTHER_KEY]: expect.objectContaining(bobRecord) } });
  await fails(await leave(bob, BOB.id), 409);
});

test("CI token whoami, scopes, disclosures, team isolation, revocation and exact purge provenance", async () => {
  const { alice, bob, team, base } = await shared();
  const outsider = await service.createTeam(bob, "Other team");
  const read = await service.createToken(alice, team.id, "read-ci", ["read"]);
  const first = await service.createToken(alice, team.id, "build", ["read", "publish"]);
  expect(read).toEqual({ name: "read-ci", scopes: ["read"], token: expect.any(String) });
  expect(first).toEqual({ name: "build", scopes: ["read", "publish"], token: expect.any(String) });
  for (const ci of [read, first]) {
    expect(await jsonAt(await service.send("GET", "/v1/whoami", { token: ci.token, at: START + DAY }), 200)).toEqual({
      kind: "ci", name: ci.name, team: { id: team.id, name: team.name }, scopes: ci.scopes,
    });
  }
  await fails(await service.send("GET", "/v1/teams", { token: read.token }), 403);
  await fails(await service.send("DELETE", base, { token: first.token }), 403);
  await fails(await service.send("POST", `${base}/invites`, { token: first.token }), 403);
  await fails(await service.send("GET", `${base}/members`, { token: first.token }), 403);
  await fails(await service.send("GET", `${base}/tokens`, { token: read.token }), 403);
  await fails(await service.send("DELETE", entry(team.id), { token: first.token }), 403);
  await fails(await lookup(outsider.id, first.token, [KEY]), 404);
  await fails(await service.send("PUT", entry(outsider.id), { token: first.token, value: record(KEY) }), 404);
  await fails(await service.send("PUT", entry(team.id), { token: read.token, value: record(KEY) }), 403);
  await fails(await service.send("PUT", entry(team.id), { token: first.token, value: record(KEY, "human") }), 403);
  await fails(await service.send("PUT", entry(team.id), { token: first.token, value: {
    ...record(KEY), execution: { result: { kind: "human" } },
  } }), 403);
  await jsonAt(await service.send("PUT", entry(team.id), { token: first.token, value: record(KEY) }), 201);
  expect(await jsonAt(await lookup(team.id, read.token, [KEY]), 200)).toMatchObject({ records: { [KEY]: { publisher: "build" } } });
  expect(await jsonAt(await service.send("GET", `${base}/tokens`, { token: alice }), 200)).toEqual([first, read].map(ci => ({
    name: ci.name, scopes: ci.scopes, createdAt: new Date(START).toISOString(), lastUsedAt: new Date(START + DAY).toISOString(),
  })));
  await noContent(await service.send("DELETE", `${base}/tokens/build`, { token: alice }));
  await fails(await lookup(team.id, first.token, [KEY]), 401);
  const second = await service.createToken(alice, team.id, "build", ["read", "publish"]);
  await jsonAt(await service.send("PUT", entry(team.id, OTHER_KEY), { token: second.token, value: record(OTHER_KEY) }), 201);
  await noContent(await service.send("DELETE", `${base}/tokens/build?purge=1`, { token: alice }));
  await fails(await lookup(team.id, second.token, [OTHER_KEY]), 401);
  expect(await jsonAt(await lookup(team.id, read.token, [KEY, OTHER_KEY]), 200)).toEqual({ records: { [KEY]: expect.objectContaining({ publisher: "build" }) } });
});

test("lookup returns only present keys; latest server stamp wins over completedAt and supplied stamps", async () => {
  const { alice, bob, team } = await shared();
  const original = record(KEY);
  const first = await jsonAt<{ publishedAt: string; publisher: string }>(
    await service.send("PUT", entry(team.id), { token: alice, value: original }), 201,
  );
  expect(first.publisher).toBe(ALICE.login);
  expect(Date.parse(first.publishedAt)).toBe(START);
  const replacement = { ...original, completedAt: "2025-01-01T00:00:00Z" };
  // Rust payloads can contain full-width integers; a forged stamp must not cause truncation.
  const raw = JSON.stringify({ ...replacement, publisher: "imposter", publishedAt: "2050-01-01T00:00:00Z" })
    .replace(/}$/, ',"execution":{"sample":18446744073709551615}}');
  const second = await jsonAt<{ publishedAt: string; publisher: string }>(
    await service.send("PUT", entry(team.id), { token: bob, raw, at: START }), 201,
  );
  expect(second.publisher).toBe(BOB.login);
  expect(Date.parse(second.publishedAt)).toBe(START);
  expect(second.publishedAt > first.publishedAt).toBe(true);
  const keys = [KEY, NOT_FOUND_KEY, ...Array.from({ length: 998 }, (_, index) => index.toString(16).padStart(64, "0"))];
  const response = await lookup(team.id, alice, keys);
  expect(response.status).toBe(200);
  const text = await response.text();
  expect(text).toContain('"sample":18446744073709551615');
  expect(JSON.parse(text)).toEqual({ records: { [KEY]: { ...replacement, ...second, execution: expect.any(Object) } } });
  await fails(await lookup(team.id, alice, [...keys, KEY]), 400);
  await fails(await lookup(team.id, alice, ["not-a-key"]), 400);
  await fails(await service.send("PUT", entry(team.id), { token: alice, value: record(OTHER_KEY) }), 400);
  await fails(await service.send("PUT", entry(team.id), { token: alice, value: { ...original, schema: 2 } }), 400);
  await fails(await service.send("DELETE", entry(team.id), { token: bob }), 403);
  await noContent(await service.send("DELETE", entry(team.id), { token: alice }));
  expect(await jsonAt(await lookup(team.id, bob, [KEY]), 200)).toEqual({ records: {} });
});

function sizedRecord(bytes: number, full: boolean): string {
  const prefix = JSON.stringify({ ...record(KEY), ...(full ? { execution: {} } : {}) }).slice(0, -1) + ',"testPadding":"';
  return prefix + "x".repeat(bytes - Buffer.byteLength(prefix) - 2) + '"}';
}

test("summary and full bodies accept exact limits and reject one more byte", { timeout: 30_000 }, async () => {
  const alice = await service.signIn(ALICE);
  const team = await service.createTeam(alice);
  for (const [full, bytes] of [[false, 256 * 1024], [true, 16 * 1024 * 1024]] as const) {
    const raw = sizedRecord(bytes, full);
    await jsonAt(await service.send("PUT", entry(team.id), { token: alice, raw }), 201);
    const response = await lookup(team.id, alice, [KEY]);
    const payload = await jsonAt<{ records: Record<string, { testPadding: string }> }>(response, 200);
    expect(payload.records[KEY].testPadding.length).toBe(JSON.parse(raw).testPadding.length);
    await fails(await service.send("PUT", entry(team.id), { token: alice, raw: raw + " " }), 413);
  }
});

test("daily cron expires records idle for ninety days, including reads and replacements as activity", async () => {
  const alice = await service.signIn(ALICE);
  const team = await service.createTeam(alice);
  for (const key of [KEY, OTHER_KEY, NOT_FOUND_KEY]) {
    await jsonAt(await service.send("PUT", entry(team.id, key), { token: alice, value: record(key) }), 201);
  }
  await service.cron(START + 90 * DAY - 1);
  expect(await jsonAt(await lookup(team.id, alice, [KEY, OTHER_KEY, NOT_FOUND_KEY], START), 200)).toMatchObject({
    records: { [KEY]: { key: KEY }, [OTHER_KEY]: { key: OTHER_KEY }, [NOT_FOUND_KEY]: { key: NOT_FOUND_KEY } },
  });
  await jsonAt(await lookup(team.id, alice, [OTHER_KEY], START + 30 * DAY), 200);
  await jsonAt(await service.send("PUT", entry(team.id, NOT_FOUND_KEY), { token: alice, value: record(NOT_FOUND_KEY), at: START + 30 * DAY }), 201);
  await service.cron(START + 90 * DAY);
  expect(await jsonAt(await lookup(team.id, alice, [KEY, OTHER_KEY, NOT_FOUND_KEY], START + 30 * DAY), 200)).toEqual({
    records: { [OTHER_KEY]: expect.objectContaining({ key: OTHER_KEY }), [NOT_FOUND_KEY]: expect.objectContaining({ key: NOT_FOUND_KEY }) },
  });
  await service.cron(START + 120 * DAY);
  expect(await jsonAt(await lookup(team.id, alice, [OTHER_KEY, NOT_FOUND_KEY], START + 120 * DAY), 200)).toEqual({ records: {} });
});
