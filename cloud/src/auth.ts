import { body, HttpError, isoTime, json, noContent, randomToken, SECOND_MS, sha256 } from "./http.js";
import type { Clock, Env } from "./http.js";

interface User {
  id: number;
  login: string;
}

export type Role = "owner" | "member";
export interface Membership {
  id: string;
  name: string;
  role: Role;
}

interface UserSession {
  kind: "user";
  user: User;
  tokenHash: string;
}

interface CiSession {
  kind: "ci";
  id: string;
  name: string;
  teamId: string;
  canPublish: 0 | 1;
}

export type Session = UserSession | CiSession;

export function userSession(session: Session): UserSession {
  if (session.kind !== "user") throw new HttpError(403, "A user session is required.");
  return session;
}

export function scopes(canPublish: 0 | 1): ["read"] | ["read", "publish"] {
  return canPublish ? ["read", "publish"] : ["read"];
}

export async function authenticate(request: Request, db: D1Database, now: Clock): Promise<Session> {
  const bearer = request.headers.get("Authorization")?.match(/^Bearer ([0-9a-f]{64})$/i);
  if (!bearer) throw new HttpError(401, "A valid bearer token is required.");
  const tokenHash = await sha256(bearer[1]);
  const user = await db.prepare(`
    SELECT users.id, login FROM sessions JOIN users ON sessions.user_id = users.id WHERE token_hash = ?
  `).bind(tokenHash).first<User>();
  if (user) return { kind: "user", user, tokenHash };
  const token = await db.prepare(`
    UPDATE ci_tokens SET last_used_at = max(coalesce(last_used_at, 0), ?) WHERE token_hash = ?
    RETURNING id, name, team_id AS teamId, can_publish AS canPublish
  `).bind(now(), tokenHash).first<Omit<CiSession, "kind">>();
  if (token) return { kind: "ci", ...token };
  throw new HttpError(401, "Invalid or revoked bearer token.");
}

export async function logout(db: D1Database, session: Session): Promise<Response> {
  await db.prepare("DELETE FROM sessions WHERE token_hash = ?").bind(userSession(session).tokenHash).run();
  return noContent();
}

export async function memberships(db: D1Database, userId: number): Promise<Membership[]> {
  const { results } = await db.prepare(`
    SELECT teams.id, name, role FROM members JOIN teams ON teams.id = team_id
    WHERE user_id = ? ORDER BY name, teams.id
  `).bind(userId).all<Membership>();
  return results;
}

export async function whoami(db: D1Database, session: Session): Promise<Response> {
  if (session.kind === "user") {
    return json({ kind: session.kind, user: session.user, teams: await memberships(db, session.user.id) });
  }
  const team = await db.prepare("SELECT id, name FROM teams WHERE id = ?")
    .bind(session.teamId).first<{ id: string; name: string }>();
  if (!team) throw new HttpError(401, "Invalid or revoked bearer token.");
  return json({ kind: session.kind, name: session.name, team, scopes: scopes(session.canPublish) });
}

const GITHUB_LOGIN = "https://github.com";
const GITHUB_API = "https://api.github.com";
const GITHUB_DEVICE_GRANT = "urn:ietf:params:oauth:grant-type:device_code";
// RFC 8628 adds five seconds after slow_down and defaults to five if no interval arrives.
const POLL_DELAY_SECONDS = 5;

async function github(env: Env, path: string, options: { form: Record<string, string> } | { accessToken: string }): Promise<Record<string, unknown>> {
  const upstream = env.GITHUB_BASE_URL ?? ("form" in options ? GITHUB_LOGIN : GITHUB_API);
  try {
    const response = await fetch(new URL(path, upstream), {
      redirect: "manual",
      headers: {
        Accept: "application/json",
        "User-Agent": "artifactize-cloud",
        ...("accessToken" in options ? { Authorization: `Bearer ${options.accessToken}` } : {}),
      },
      ...("form" in options ? { method: "POST", body: new URLSearchParams(options.form) } : {}),
    });
    const value: unknown = await response.json();
    if ((response.ok || ("form" in options && response.status === 400)) &&
        value !== null && typeof value === "object" && !Array.isArray(value)) {
      return value as Record<string, unknown>;
    }
  } catch {
    // Do not propagate anything that could contain GitHub credentials.
  }
  throw new HttpError(502, "GitHub sign-in is unavailable.");
}

function positiveSeconds(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0 ? value : undefined;
}

export async function startDevice(env: Env, now: Clock): Promise<Response> {
  const data = await github(env, "/login/device/code", { form: { client_id: env.GITHUB_CLIENT_ID } });
  const { device_code: deviceCode, user_code: userCode, verification_uri: verificationUri } = data;
  const interval = positiveSeconds(data.interval) ?? POLL_DELAY_SECONDS;
  const expiresIn = positiveSeconds(data.expires_in);
  if (typeof deviceCode !== "string" || !deviceCode || typeof userCode !== "string" || !userCode ||
      typeof verificationUri !== "string" || !verificationUri || expiresIn === undefined) {
    throw new HttpError(502, "GitHub did not start device sign-in.");
  }
  await env.DB.prepare("INSERT INTO device_flows (code_hash, expires_at, interval) VALUES (?, ?, ?)")
    .bind(await sha256(deviceCode), now() + expiresIn * SECOND_MS, interval).run();
  return json({ deviceCode, userCode, verificationUri, interval, expiresIn });
}

function deviceGone(): HttpError {
  return new HttpError(410, "Device sign-in expired or was denied. Start sign-in again.");
}

export async function finishDevice(request: Request, env: Env, now: Clock): Promise<Response> {
  const { deviceCode } = await body(request);
  if (typeof deviceCode !== "string" || !deviceCode) throw new HttpError(400, "A device code is required.");
  const db = env.DB;
  const codeHash = await sha256(deviceCode);
  const flow = await db.prepare("SELECT interval FROM device_flows WHERE code_hash = ? AND expires_at > ?")
    .bind(codeHash, now()).first<{ interval: number }>();
  if (!flow) throw deviceGone();

  const data = await github(env, "/login/oauth/access_token", { form: {
    client_id: env.GITHUB_CLIENT_ID,
    client_secret: env.GITHUB_CLIENT_SECRET,
    device_code: deviceCode,
    grant_type: GITHUB_DEVICE_GRANT,
  } });
  switch (data.error) {
    case "authorization_pending":
    case "slow_down": {
      const increase = data.error === "slow_down" ? POLL_DELAY_SECONDS : 0;
      const minimum = positiveSeconds(data.interval) ?? 0;
      const next = await db.prepare(`
        UPDATE device_flows SET interval = max(interval + ?, ?)
        WHERE code_hash = ? AND expires_at > ? RETURNING interval
      `).bind(increase, minimum, codeHash, now()).first<{ interval: number }>();
      if (!next) throw deviceGone();
      return json({ error: "GitHub authorization is pending.", pending: true, interval: next.interval }, 428);
    }
    case "expired_token":
    case "access_denied":
    case "incorrect_device_code":
      await db.prepare("DELETE FROM device_flows WHERE code_hash = ?").bind(codeHash).run();
      throw deviceGone();
  }
  if (typeof data.access_token !== "string" || !data.access_token) {
    throw new HttpError(502, "GitHub did not complete device sign-in.");
  }
  const { id, login } = await github(env, "/user", { accessToken: data.access_token });
  if (typeof id !== "number" || !Number.isSafeInteger(id) || id <= 0 || !validPublisher(login)) {
    throw new HttpError(502, "GitHub did not return a user identity.");
  }

  const token = randomToken();
  const tokenHash = await sha256(token);
  // D1 batches are transactional. A concurrent completion cannot issue a second session,
  // and a failed session insert does not consume the local flow.
  const issuedAt = now();
  const [, session] = await db.batch([
    db.prepare(`
      INSERT INTO users (id, login) SELECT ?, ? FROM device_flows WHERE code_hash = ? AND expires_at > ?
      ON CONFLICT (id) DO UPDATE SET login = excluded.login
    `).bind(id, login, codeHash, issuedAt),
    db.prepare(`
      INSERT INTO sessions (token_hash, user_id)
      SELECT ?, ? FROM device_flows WHERE code_hash = ? AND expires_at > ?
    `).bind(tokenHash, id, codeHash, issuedAt),
    db.prepare("DELETE FROM device_flows WHERE code_hash = ?").bind(codeHash),
  ]);
  if (!session.meta.changes) throw deviceGone();
  return json({ token, user: { id, login } });
}

// The Record reader's TokenName type is also used for both kinds of publisher.
export function validPublisher(value: unknown): value is string {
  return typeof value === "string" && /^[a-zA-Z0-9_.-]{1,64}$/.test(value);
}

export function tokenDates(row: { createdAt: number; lastUsedAt: number | null }) {
  return { createdAt: isoTime(row.createdAt), lastUsedAt: row.lastUsedAt === null ? null : isoTime(row.lastUsedAt) };
}
