// The browser's counterpart to Tauri invoke and listen. One tab owns one snapshot, job
// namespace and event stream. There is no credential: the local runtime admits same-origin
// JSON commands with the Artifactize header, which a page from another site cannot send.
const tab = crypto.randomUUID();
/** EventSource reconnects after a dropped connection by itself, but gives up on a refusal. */
const RETRY_MS = 3000;
const events = new EventTarget();
export function viewerSession(): number | null {
  const viewer = new URLSearchParams(location.search).get("viewer");
  return viewer !== null && /^(0|[1-9]\d*)$/.test(viewer) && Number(viewer) <= 0xffffffff ? Number(viewer) : null;
}

/** A refused action is never retried, not even after reconnecting. Specta expects the raw Failure. */
export async function invoke<T>(command: string, args: unknown = {}): Promise<T> {
  const viewer = viewerSession();
  const response = await fetch(`/api/${command}`, {
    method: "POST", mode: "same-origin", redirect: "error",
    headers: {
      "X-Artifactize": "1", "X-Artifactize-Tab": tab, "Content-Type": "application/json",
      ...(viewer === null ? {} : { "X-Artifactize-Viewer": String(viewer) }),
    },
    body: JSON.stringify(args),
  });
  const answer = await response.json();
  if (!response.ok) throw answer;
  return answer;
}

/** Follow the runtime's events while the page is open, reopening a refused stream. */
export function connect(offline: (lost: boolean) => void): () => void {
  let stream: EventSource;
  let retry: ReturnType<typeof setTimeout> | undefined;
  const open = () => {
    stream = new EventSource(`/events?tab=${tab}`);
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
      if (stream.readyState === EventSource.CLOSED) retry = setTimeout(open, RETRY_MS);
    };
  };
  open();
  return () => {
    clearTimeout(retry);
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

export const convertFileSrc = (session: string) => `/plugin/${encodeURIComponent(session)}`;
