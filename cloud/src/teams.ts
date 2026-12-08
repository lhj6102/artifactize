import { scopes, tokenDates, validPublisher } from "./auth.js";
import type { Membership, Role } from "./auth.js";
import { body, DAY_MS, HttpError, isoTime, json, noContent, randomToken, sha256 } from "./http.js";
import type { Clock } from "./http.js";

export function teamNotFound(): HttpError {
  return new HttpError(404, "Team not found.");
}

export async function teamRole(db: D1Database, teamId: string, userId: number): Promise<Role> {
  const role = await db.prepare("SELECT role FROM members WHERE team_id = ? AND user_id = ?")
    .bind(teamId, userId).first<Role>("role");
  if (!role) throw teamNotFound();
  return role;
}

function requireOwner(role: Role): void {
  if (role !== "owner") throw new HttpError(403, "Only an owner can do that.");
}

// Mutations recheck the acting user's role in the same statement as the change.
const IS_OWNER = "EXISTS (SELECT 1 FROM members WHERE team_id = ?1 AND user_id = ?2 AND role = 'owner')";

export async function createTeam(request: Request, db: D1Database, userId: number): Promise<Response> {
  const { name } = await body(request);
  if (typeof name !== "string" || !name.trim() || /\p{Cc}/u.test(name)) {
    throw new HttpError(400, "A non-empty team name without control characters is required.");
  }
  const id = crypto.randomUUID();
  const { meta } = await db.prepare(`
    INSERT INTO teams (id, name, creator_id) VALUES (?, ?, ?)
    ON CONFLICT (creator_id, name) DO NOTHING
  `).bind(id, name, userId).run();
  if (!meta.changes) throw new HttpError(409, "You already created a team with that name.");
  return json({ id, name, role: "owner" }, 201);
}

export interface TeamAccess {
  db: D1Database;
  teamId: string;
  userId: number;
  role: Role;
}

export async function deleteTeam({ db, teamId, userId, role }: TeamAccess): Promise<Response> {
  requireOwner(role);
  const result = await db.prepare(`DELETE FROM teams WHERE id = ?1 AND ${IS_OWNER}`).bind(teamId, userId).run();
  if (!result.meta.changes) throw teamNotFound();
  return noContent();
}

// An invite can be redeemed once, during the week after it is issued.
const INVITE_LIFETIME_MS = 7 * DAY_MS;

export async function invite({ db, teamId, userId, role }: TeamAccess, now: Clock): Promise<Response> {
  requireOwner(role);
  const code = randomToken();
  const codeHash = await sha256(code);
  const expiresAt = now() + INVITE_LIFETIME_MS;
  const result = await db.prepare(`
    INSERT INTO invites (team_id, code_hash, expires_at) SELECT ?1, ?3, ?4 WHERE ${IS_OWNER}
  `).bind(teamId, userId, codeHash, expiresAt).run();
  if (!result.meta.changes) throw teamNotFound();
  return json({ code, expiresAt: isoTime(expiresAt) }, 201);
}

export async function acceptInvite(db: D1Database, code: string, userId: number, now: Clock): Promise<Response> {
  const codeHash = await sha256(code);
  const at = now();
  const joined = await db.prepare(`
    UPDATE invites SET redeemed_by = ?1
    WHERE code_hash = ?2 AND expires_at > ?3 AND redeemed_by IS NULL
      AND NOT EXISTS (SELECT 1 FROM members WHERE team_id = invites.team_id AND user_id = ?1)
    RETURNING team_id AS id, (SELECT name FROM teams WHERE id = invites.team_id) AS name
  `).bind(userId, codeHash, at).first<Omit<Membership, "role">>();
  if (joined) return json({ ...joined, role: "member" });
  const alreadyMember = await db.prepare(`
    SELECT 1 FROM invites JOIN members USING (team_id)
    WHERE code_hash = ? AND expires_at > ? AND redeemed_by IS NULL AND user_id = ?
  `).bind(codeHash, at, userId).first();
  if (alreadyMember) throw new HttpError(409, "You already belong to this team.");
  throw new HttpError(410, "The invite was used, expired or no longer exists.");
}

interface Member {
  id: number;
  login: string;
  role: Role;
}

export async function members({ db, teamId }: TeamAccess): Promise<Response> {
  const { results } = await db.prepare(`
    SELECT users.id, login, role FROM members JOIN users ON users.id = user_id
    WHERE team_id = ? ORDER BY login, users.id
  `).bind(teamId).all<Member>();
  return json(results);
}

function memberNotFound(): HttpError {
  return new HttpError(404, "Member not found.");
}

function ownerConstraint(error: unknown): never {
  if (error instanceof Error && error.message.includes("last_owner")) {
    throw new HttpError(409, "The team must keep at least one owner.");
  }
  throw error;
}

export async function changeRole(request: Request, access: TeamAccess, memberId: number): Promise<Response> {
  const { db, teamId, userId } = access;
  requireOwner(access.role);
  const { role } = await body(request);
  if (role !== "owner" && role !== "member") throw new HttpError(400, "Role must be owner or member.");
  const changed = await db.prepare(`
    UPDATE members SET role = ?4 WHERE team_id = ?1 AND user_id = ?3 AND ${IS_OWNER}
    RETURNING user_id AS id, (SELECT login FROM users WHERE id = members.user_id) AS login, role
  `).bind(teamId, userId, memberId, role).first<Member>().catch(ownerConstraint);
  if (!changed) throw memberNotFound();
  return json(changed);
}

export const userPublisherId = (id: number): string => `user:${id}`;
export const ciPublisherId = (id: string): string => `ci:${id}`;

export async function removeMember(access: TeamAccess, memberId: number, purge: boolean): Promise<Response> {
  const { db, teamId, userId, role } = access;
  if (memberId !== userId) requireOwner(role);
  const authorized = `(?2 = ?3 OR ${IS_OWNER})`;
  const remove = db.prepare(`DELETE FROM members WHERE team_id = ?1 AND user_id = ?3 AND ${authorized}`)
    .bind(teamId, userId, memberId);
  const deletes = purge ? [db.prepare(`
    DELETE FROM record_index WHERE team_id = ?1 AND publisher_id = ?4 AND ${authorized}
      AND EXISTS (SELECT 1 FROM members WHERE team_id = ?1 AND user_id = ?3)
  `).bind(teamId, userId, memberId, userPublisherId(memberId)), remove] : [remove];
  // If the owner constraint rejects removal, the record purge rolls back too.
  const changed = (await db.batch(deletes).catch(ownerConstraint)).at(-1)?.meta.changes;
  if (!changed) throw memberNotFound();
  return noContent();
}

interface TokenRow {
  name: string;
  canPublish: 0 | 1;
  createdAt: number;
  lastUsedAt: number | null;
}

export async function createToken(request: Request, access: TeamAccess, now: Clock): Promise<Response> {
  const { db, teamId, userId, role } = access;
  requireOwner(role);
  const { name, scopes: requested } = await body(request);
  if (!validPublisher(name) || name === "." || name === "..") {
    throw new HttpError(400, "Token names must be 1–64 letters, digits, dots, hyphens or underscores, and cannot be dot path segments.");
  }
  if (!Array.isArray(requested) || requested[0] !== "read" ||
      !(requested.length === 1 || (requested.length === 2 && requested[1] === "publish"))) {
    throw new HttpError(400, "Scopes must be [\"read\"] or [\"read\",\"publish\"].");
  }
  const canPublish = requested.length === 2 ? 1 : 0;
  const token = randomToken();
  const tokenHash = await sha256(token);
  const result = await db.prepare(`
    INSERT INTO ci_tokens (team_id, id, token_hash, name, can_publish, created_at)
    SELECT ?1, ?3, ?4, ?5, ?6, ?7 WHERE ${IS_OWNER} ON CONFLICT (team_id, name) DO NOTHING
  `).bind(teamId, userId, crypto.randomUUID(), tokenHash, name, canPublish, now()).run();
  if (!result.meta.changes) {
    requireOwner(await teamRole(db, teamId, userId));
    throw new HttpError(409, "That token name is already in use.");
  }
  return json({ name, scopes: scopes(canPublish), token }, 201);
}

export async function tokens({ db, teamId, userId, role }: TeamAccess): Promise<Response> {
  requireOwner(role);
  const { results } = await db.prepare(`
    SELECT name, can_publish AS canPublish, created_at AS createdAt, last_used_at AS lastUsedAt
    FROM ci_tokens WHERE team_id = ?1 AND ${IS_OWNER} ORDER BY name
  `).bind(teamId, userId).all<TokenRow>();
  return json(results.map(row => ({ name: row.name, scopes: scopes(row.canPublish), ...tokenDates(row) })));
}

export async function revokeToken({ db, teamId, userId, role }: TeamAccess, name: string, purge: boolean): Promise<Response> {
  requireOwner(role);
  const remove = db.prepare(`DELETE FROM ci_tokens WHERE team_id = ?1 AND name = ?3 AND ${IS_OWNER}`)
    .bind(teamId, userId, name);
  const deletes = purge ? [db.prepare(`
    DELETE FROM record_index WHERE team_id = ?1 AND ${IS_OWNER} AND publisher_id = (
      SELECT 'ci:' || id FROM ci_tokens WHERE team_id = ?1 AND name = ?3
    )
  `).bind(teamId, userId, name), remove] : [remove];
  if (!(await db.batch(deletes)).at(-1)?.meta.changes) throw new HttpError(404, "Token not found.");
  return noContent();
}
