import { readFile, readdir } from "node:fs/promises";
import { fileURLToPath, URL } from "node:url";
import { build } from "esbuild";
import { Miniflare, Response } from "miniflare";
import type { Request, RequestInit } from "miniflare";
import { expect } from "vitest";
import { unstable_splitSqlQuery } from "wrangler";

const ROOT = new URL("../", import.meta.url);
const ORIGIN = "https://worker.test";
const GITHUB = "https://github.test";
const CLIENT_ID = "fixture-client";
export const START = Date.parse("2025-02-03T10:11:12Z");
export const DAY = 24 * 60 * 60 * 1_000;

export interface User { id: number; login: string }
interface Poll { error: string; interval?: number }
interface Device { user: User; polls: Poll[] }
interface Team { id: string; name: string; role: "owner" | "member" }

class GitHub {
  private readonly ready: Device[] = [];
  private readonly devices = new Map<string, Device>();
  private readonly identities = new Map<string, User>();

  arm(user: User, polls: Poll[]): void {
    this.ready.push({ user, polls: [...polls] });
  }

  async fetch(request: Request): Promise<Response> {
    const url = new URL(request.url);
    expect(url.origin).toBe(GITHUB);
    if (url.pathname === "/login/device/code" && request.method === "POST") {
      const form = new URLSearchParams(await request.text());
      expect(form.get("client_id")).toBe(CLIENT_ID);
      const next = this.ready.shift();
      if (!next) return new Response(null, { status: 500 });
      const device_code = crypto.randomUUID();
      this.devices.set(device_code, next);
      return Response.json({
        device_code, user_code: "ABCD-EFGH", verification_uri: `${GITHUB}/login/device`,
        expires_in: 900, interval: 5,
      });
    }
    if (url.pathname === "/login/oauth/access_token" && request.method === "POST") {
      const form = new URLSearchParams(await request.text());
      expect([...form.keys()].sort()).toEqual(["client_id", "device_code", "grant_type"]);
      expect(form.get("client_id")).toBe(CLIENT_ID);
      expect(form.get("grant_type")).toBe("urn:ietf:params:oauth:grant-type:device_code");
      const deviceCode = form.get("device_code") ?? "";
      const device = this.devices.get(deviceCode);
      if (!device) return Response.json({ error: "incorrect_device_code" }, { status: 400 });
      const next = device.polls.shift();
      if (next) return Response.json(next, { status: 400 });
      this.devices.delete(deviceCode);
      const access_token = crypto.randomUUID();
      this.identities.set(access_token, device.user);
      return Response.json({ access_token });
    }
    if (url.pathname === "/user" && request.method === "GET") {
      const token = request.headers.get("Authorization")?.replace(/^Bearer /, "") ?? "";
      const user = this.identities.get(token);
      this.identities.delete(token);
      return user ? Response.json(user) : new Response(null, { status: 401 });
    }
    return new Response(null, { status: 404 });
  }
}

interface Send {
  token?: string;
  value?: unknown;
  raw?: RequestInit["body"];
  at?: number;
}

export class Fixture {
  private constructor(private readonly emulator: Miniflare, private readonly github: GitHub) {}

  static async start(worker: "production" | "test-clock" = "test-clock"): Promise<Fixture> {
    const github = new GitHub();
    const bundle = await build({
      entryPoints: [fileURLToPath(new URL(worker === "production" ? "src/index.ts" : "tests/worker.ts", ROOT))],
      bundle: true, format: "esm", write: false,
    });
    const emulator = new Miniflare({
      modules: true,
      host: "127.0.0.1", port: 0, cf: false,
      script: bundle.outputFiles[0].text,
      compatibilityDate: "2026-07-08",
      d1Databases: ["DB"],
      r2Buckets: ["RECORDS"],
      bindings: { GITHUB_BASE_URL: GITHUB, GITHUB_CLIENT_ID: CLIENT_ID },
      outboundService: (request: Request) => github.fetch(request),
      unsafeTriggerHandlers: true, logRequests: false,
    });
    try {
      const db = await emulator.getD1Database("DB");
      const dir = new URL("migrations/", ROOT);
      for (const name of (await readdir(dir)).filter(name => name.endsWith(".sql")).sort()) {
        const sql = await readFile(new URL(name, dir), "utf-8");
        await db.batch(unstable_splitSqlQuery(sql).map(statement => db.prepare(statement)));
      }
    } catch (error) {
      await emulator.dispose();
      throw error;
    }
    return new Fixture(emulator, github);
  }

  async url(): Promise<string> {
    return (await this.emulator.ready).href;
  }

  armLogin(user: User): void {
    this.github.arm(user, []);
  }

  dispose(): Promise<void> {
    return this.emulator.dispose();
  }

  send(method: string, path: string, { token, value, raw, at = START }: Send = {}): Promise<Response> {
    const headers: Record<string, string> = { "x-test-clock": String(at) };
    if (token) headers.Authorization = `Bearer ${token}`;
    if (value !== undefined || raw !== undefined) headers["Content-Type"] = "application/json";
    return this.emulator.dispatchFetch(`${ORIGIN}${path}`, { method, headers, body: raw ?? JSON.stringify(value) });
  }

  async device(user: User, polls: Poll[] = []) {
    this.github.arm(user, polls);
    return jsonAt<{ deviceCode: string; userCode: string; verificationUri: string; interval: number; expiresIn: number }>(
      await this.send("POST", "/v1/auth/device"), 200,
    );
  }

  poll(deviceCode: string, at?: number): Promise<Response> {
    return this.send("POST", "/v1/auth/device/token", { value: { deviceCode }, at });
  }

  async signIn(user: User): Promise<string> {
    const device = await this.device(user);
    const result = await jsonAt<{ token: string; user: User }>(await this.poll(device.deviceCode), 200);
    expect(result.user).toEqual(user);
    return result.token;
  }

  async createTeam(token: string, name = "Reviews"): Promise<Team> {
    return jsonAt(await this.send("POST", "/v1/teams", { token, value: { name } }), 201);
  }

  async issueInvite(token: string, team: string): Promise<{ code: string; expiresAt: string }> {
    return jsonAt(await this.send("POST", `/v1/teams/${team}/invites`, { token }), 201);
  }

  accept(token: string, code: string, at?: number): Promise<Response> {
    return this.send("POST", `/v1/invites/${code}/accept`, { token, at });
  }

  async createToken(token: string, team: string, name: string, scopes: string[]) {
    return jsonAt<{ token: string; name: string; scopes: string[] }>(
      await this.send("POST", `/v1/teams/${team}/tokens`, { token, value: { name, scopes } }), 201,
    );
  }

  async cron(at: number): Promise<void> {
    const response = await this.emulator.dispatchFetch(`${ORIGIN}/cdn-cgi/handler/scheduled?time=${at}`);
    expect(response.status).toBe(200);
    expect(await response.text()).toBe("ok");
  }
}

export async function jsonAt<T>(response: Response, status: number): Promise<T> {
  const text = await response.text();
  expect(response.status, response.status === status ? undefined : text.slice(0, 512)).toBe(status);
  expect(response.headers.get("content-type")).toContain("application/json");
  return JSON.parse(text) as T;
}

export async function fails(response: Response, status: number): Promise<void> {
  expect(await jsonAt(response, status)).toEqual({ error: expect.stringMatching(/\.$/) });
  if (status === 401) expect(response.headers.get("www-authenticate")).toBe("Bearer");
}

export async function noContent(response: Response): Promise<void> {
  expect(response.status).toBe(204);
  expect(await response.text()).toBe("");
}
