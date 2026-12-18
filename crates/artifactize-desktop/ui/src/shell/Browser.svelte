<script lang="ts">
  import { onMount } from "svelte";
  import App from "../App.svelte";
  import ViewerWindow from "../viewers/ViewerWindow.svelte";
  import { Browser, setBrowser } from "./browser-session.svelte";
  import { viewerSession } from "./transport";

  const browser = new Browser();
  setBrowser(browser);
  const viewer = viewerSession();
  const query = new URLSearchParams(location.search);
  onMount(() => {
    browser.open();
    return () => browser.close();
  });
</script>

{#if viewer !== null}
  <ViewerWindow session={viewer} />
{:else if query.has("viewer")}
  <p role="alert">This viewer link is invalid.</p>
{:else}
  <App request={query.get("request")} run={query.get("run")} />
{/if}
{#if browser.offline}<div role="status" class="offline">Disconnected from Artifactize. Waiting to reconnect…</div>{/if}

<style>
  [role="alert"] { color: var(--red); }
  .offline {
    position: fixed;
    z-index: 100;
    inset: 0 0 auto;
    padding: var(--gap) var(--pad);
    text-align: center;
    color: var(--red);
    background: var(--surface-dialog);
  }
</style>
