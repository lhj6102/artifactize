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
    void browser.check();
    return () => browser.close();
  });

  function submit(event: SubmitEvent & { currentTarget: HTMLFormElement }) {
    event.preventDefault();
    const field = event.currentTarget.elements.namedItem("code") as HTMLInputElement;
    const code = field.value.trim();
    field.value = "";
    if (code) void browser.check(code);
  }
</script>

{#if browser.ready}
  {#if viewer !== null}
    <ViewerWindow session={viewer} />
  {:else if query.has("viewer")}
    <p role="alert">This viewer link is invalid.</p>
  {:else}
    <App request={query.get("request")} run={query.get("run")} />
  {/if}
  {#if browser.offline}<div role="status" class="offline">Disconnected from Artifactize. Waiting to reconnect…</div>{/if}
{:else}
  <main class="dialog pair">
    <h1 class="dialog-title">Connect to Artifactize</h1>
    {#if browser.path}
      <form class="dialog-layout" onsubmit={submit} autocomplete="off">
        <div class="dialog-body">
          <p>Open this file on your computer and paste its code here. Don’t share it in chat.</p>
          <p class="path">{browser.path}</p>
          <label>Pairing code<input name="code" type="password" class="field-input" autocomplete="off" required disabled={browser.busy} /></label>
          {#if browser.error}<p role="alert">{browser.error}</p>{/if}
        </div>
        <div class="dialog-actions"><button type="submit" class="button primary" disabled={browser.busy}>Connect</button></div>
      </form>
    {:else if browser.error}
      <div class="dialog-body"><p role="alert">{browser.error}</p></div>
      <div class="dialog-actions"><button class="button" onclick={() => void browser.check()}>Try again</button></div>
    {:else}
      <div class="dialog-body" role="status">Checking the local session…</div>
    {/if}
  </main>
{/if}

<style>
  .pair { width: min(480px, 92vw); }
  h1 { margin: 0; }
  .path { font-family: var(--mono); overflow-wrap: anywhere; user-select: text; }
  input { display: block; width: 100%; margin-top: var(--gap); }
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
