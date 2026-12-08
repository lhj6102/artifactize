import { authenticate, finishDevice, logout, memberships, startDevice, userSession, whoami } from "./auth.js";
import { errorResponse, HttpError, json } from "./http.js";
import type { Clock, Env } from "./http.js";
import { cleanup, deleteRecord, drainRetired, lookup, publish } from "./records.js";
import {
  acceptInvite, changeRole, createTeam, createToken, deleteTeam, invite, members, removeMember,
  revokeToken, teamRole, tokens,
} from "./teams.js";

function routeNotFound(): HttpError {
  return new HttpError(404, "Route not found.");
}

function segment(value: string): string {
  try {
    return decodeURIComponent(value);
  } catch {
    throw new HttpError(400, "Invalid URL segment.");
  }
}

function memberId(value: string): number {
  const id = Number(value);
  if (!/^[0-9]+$/.test(value) || !Number.isSafeInteger(id) || id <= 0) {
    throw new HttpError(404, "Member not found.");
  }
  return id;
}

async function route(request: Request, env: Env, now: Clock): Promise<Response> {
  const db = env.DB;
  const url = new URL(request.url);
  const method = request.method;
  const path = url.pathname;
  if (method === "POST" && path === "/v1/auth/device") return startDevice(env, now);
  if (method === "POST" && path === "/v1/auth/device/token") return finishDevice(request, env, now);

  const session = await authenticate(request, db, now);
  if (method === "GET" && path === "/v1/whoami") return whoami(db, session);
  if (method === "DELETE" && path === "/v1/auth/session") return logout(db, session);

  const acceptance = path.match(/^\/v1\/invites\/([^/]+)\/accept$/);
  if (method === "POST" && acceptance) {
    return acceptInvite(db, segment(acceptance[1]), userSession(session).user.id, now);
  }
  if (path === "/v1/teams") {
    const { user } = userSession(session);
    if (method === "GET") return json(await memberships(db, user.id));
    if (method === "POST") return createTeam(request, db, user.id);
    throw routeNotFound();
  }

  const teamRoute = path.match(/^\/v1\/teams\/([^/]+)(?:\/([^/]+)(?:\/([^/]+))?)?$/);
  if (!teamRoute) throw routeNotFound();
  const [, rawTeam, action, arg] = teamRoute;
  const teamId = segment(rawTeam);
  if (action === "lookup" && !arg && method === "POST") return lookup(request, env, session, teamId, now);
  if (action === "entries" && arg && method === "PUT") return publish(request, env, session, teamId, segment(arg), now);

  const { user } = userSession(session);
  const access = { db, teamId, userId: user.id, role: await teamRole(db, teamId, user.id) };
  const purge = url.searchParams.get("purge") === "1";
  if (!action && method === "DELETE") return deleteTeam(access);
  if (action === "invites" && !arg && method === "POST") return invite(access, now);
  if (action === "members") {
    if (!arg && method === "GET") return members(access);
    if (arg && method === "PATCH") return changeRole(request, access, memberId(segment(arg)));
    if (arg && method === "DELETE") return removeMember(access, memberId(segment(arg)), purge);
  }
  if (action === "tokens") {
    if (!arg && method === "POST") return createToken(request, access, now);
    if (!arg && method === "GET") return tokens(access);
    if (arg && method === "DELETE") return revokeToken(access, segment(arg), purge);
  }
  if (action === "entries" && arg && method === "DELETE") return deleteRecord(access, segment(arg));
  throw routeNotFound();
}

export function worker(now: Clock = Date.now): ExportedHandler<Env> {
  return {
    async fetch(request, env, context) {
      try {
        const response = await route(request, env, now);
        if (response.status === 204 || (response.status === 201 && request.method === "PUT")) {
          // Index removals are immediate. Reclaim their R2 bodies out of band;
          // the daily cron also retries any failed deletion.
          context.waitUntil(drainRetired(env, now()).catch(() => undefined));
        }
        return response;
      } catch (error) {
        return errorResponse(error);
      }
    },
    async scheduled(controller, env) {
      try {
        await cleanup(env, controller.scheduledTime);
      } catch {
        throw new Error("Review store cleanup failed.");
      }
    },
  };
}

export default worker();
