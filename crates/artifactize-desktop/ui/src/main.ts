import { mount } from "svelte";
import "./app.css";

if (import.meta.env.MODE === "e2e") await import("@wdio/tauri-plugin");

const target = document.getElementById("app") as HTMLElement;
if (import.meta.env.MODE === "web") {
  const { default: Browser } = await import("./shell/Browser.svelte");
  mount(Browser, { target });
} else {
  // Only desktop windows have a pet overlay and are already authenticated by the host.
  const query = new URLSearchParams(location.search);
  const viewer = query.get("viewer");
  const pet = query.get("pet");
  if (viewer !== null) mount((await import("./viewers/ViewerWindow.svelte")).default, { target, props: { session: Number(viewer) } });
  else if (pet !== null) mount((await import("./pet/PetWindow.svelte")).default, { target, props: { request: pet } });
  else mount((await import("./App.svelte")).default, { target });
}
