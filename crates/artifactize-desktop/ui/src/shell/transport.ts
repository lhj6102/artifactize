// The browser's counterpart to Tauri invoke and listen. One tab owns one snapshot, job
// namespace and event stream. The proof is origin-scoped; the HttpOnly cookie alone is not.
import type { Failure } from "../ipc/bindings";

const tab = crypto.randomUUID();
const proofKey = "artifactize.browser.proof";
const events = new EventTarget();
export function viewerSession(): number | null {
  const viewer = new URLSearchParams(location.search).get("viewer");
  return viewer !== null && /^(0|[1-9]\d*)$/.test(viewer) && Number(viewer) <= 0xffffffff ? Number(viewer) : null;
}

function headers(): Record<string, string> {
  const proof = localStorage.getItem(proofKey);
  return { "X-Artifactize": "1", "X-Artifactize-Tab": tab, ...(proof ? { "X-Artifactize-Proof": proof } : {}) };
}

async function post(path: string, args: unknown): Promise<Response> {
  const viewer = viewerSession();
  return fetch(path, {
    method: "POST", mode: "same-origin", redirect: "error",
    headers: { ...headers(), "Content-Type": "application/json", ...(viewer === null ? {} : { "X-Artifactize-Viewer": String(viewer) }) },
    body: JSON.stringify(args),
  });
}

export async function session(): Promise<{ paired: true } | { paired: false; codeFile: string }> {
  const response = await fetch("/session", { headers: headers(), mode: "same-origin", redirect: "error", cache: "no-store" });
  if (!response.ok) throw new Error((await response.json() as Failure).message);
  return response.json();
}

export async function pair(code: string): Promise<void> {
  const response = await post("/pair", { code });
  if (!response.ok) throw new Error((await response.json() as Failure).message);
  const { proof } = await response.json() as { proof: string };
  localStorage.setItem(proofKey, proof);
}

/** A refused action is never retried, even after pairing. Specta expects the raw Failure. */
export async function invoke<T>(command: string, args: unknown = {}): Promise<T> {
  const response = await post(`/api/${command}`, args);
  if (response.status === 401) events.dispatchEvent(new Event("expired"));
  const answer = await response.json();
  if (!response.ok) throw answer;
  return answer;
}

export function connect(expired: () => void, offline: (lost: boolean) => void): () => void {
  const stream = new EventSource(`/events?tab=${tab}`);
  events.addEventListener("expired", expired);
  stream.onmessage = ({ data }) => {
    const { event, payload } = JSON.parse(data);
    events.dispatchEvent(new CustomEvent(event, { detail: payload }));
  };
  stream.onopen = () => {
    offline(false);
    // Changes may have arrived between the first read and subscription, or while reconnecting.
    events.dispatchEvent(new CustomEvent("state-changed", { detail: { resync: true } }));
  };
  stream.onerror = () => {
    offline(true);
    if (stream.readyState === EventSource.CLOSED) expired();
  };
  return () => {
    events.removeEventListener("expired", expired);
    stream.close();
  };
}

export async function listen<T>(event: string, callback: (message: { event: string; payload: T }) => void, once = false) {
  const handle = (message: Event) => callback({ event, payload: (message as CustomEvent<T>).detail });
  events.addEventListener(event, handle, { once });
  return () => events.removeEventListener(event, handle);
}

export const once = <T>(event: string, callback: (message: { event: string; payload: T }) => void) => listen(event, callback, true);

// Event traffic in the browser is one-way. Only the desktop pet uses the emitter.
export async function emit(): Promise<never> {
  throw new Error("Only the local runtime sends events.");
}

export const convertFileSrc = (session: string) => `/plugin/${encodeURIComponent(session)}?tab=${tab}`;
