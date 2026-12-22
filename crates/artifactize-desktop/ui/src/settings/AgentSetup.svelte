<script lang="ts">
  // An agent's setup (J-SET-SIGN-IN, J-SET-CAPABILITIES, D-SET-5): its CLI's sign-in as the
  // CLI reports it in the header row, the facts that have a value, and one row of actions. A
  // Registry or custom agent shows its command and is removed here (D-SET-9).
  import Icon from "../shell/Icon.svelte";
  import { getSettingsState } from "./settings-state.svelte";

  const s = getSettingsState();
  const info = $derived(s.info);
  const entry = $derived(s.chatAgent);
  const status = $derived(info ? s.agentStatuses.get(info.id) : undefined);
  const probe = $derived(entry ? s.chatAgentProbes.get(entry.id) : undefined);
  const updating = $derived(info !== null && s.updatingAgent === info.id);
  const busy = $derived(s.agentBusy || s.updatingAgent !== null);
  const signing = $derived(info !== null && s.signingIn?.agent === info.id);

  /** The state in the header row, as the CLI reports it, and its tone. */
  const header = $derived.by((): { text: string; tone: "ink" | "muted" | "yellow" | "red"; dot: "on" | "off" | "signing" | "error" } | null => {
    if (signing) return { text: "Signing in", tone: "yellow", dot: "signing" };
    if (!status) return null;
    if (!("state" in status)) return { text: "Checking sign-in…", tone: "muted", dot: "off" };
    switch (status.state) {
      case "signedIn":
        return { text: "Signed in", tone: "ink", dot: "on" };
      case "signedOut":
        return { text: "Not signed in", tone: "muted", dot: "off" };
      case "missing":
        return { text: "Not installed", tone: "muted", dot: "off" };
      case "tooOld":
        return { text: "Too old", tone: "muted", dot: "off" };
      default:
        return { text: status.error, tone: "red", dot: "error" };
    }
  });
</script>

{#if info}
  <section aria-labelledby="agent-title">
    <h2 id="agent-title">
      {info.name}
      {#if header}
        <span class="state {header.tone}" data-testid="agent-state"><span class="dot {header.dot}"></span>{header.text}</span>
      {/if}
    </h2>
    {#if status && "state" in status}
      <dl class="facts" aria-label="{info.name} setup">
        {#if status.state === "signedIn" && status.account}
          <dt>Account</dt>
          <dd>{status.account}</dd>
        {/if}
        <dt>CLI</dt>
        {#if status.state === "missing"}
          <dd class="muted-text">Not found on the PATH.</dd>
        {:else if status.state === "tooOld"}
          <dd>{status.version ? `${status.path ?? info.program} · ${status.version}; needs ${status.requiredVersion}` : status.error}</dd>
        {:else}
          <dd>{status.path ?? info.program}{status.version ? ` · ${status.version}` : ""}</dd>
        {/if}
        <dt>Login kept by</dt>
        <dd>{info.keptBy}</dd>
        <dt>Chat</dt>
        <dd>ACP · {info.chat.kind === "native" ? info.chat.command : "built into artifactize"}</dd>
        <dt>Review</dt>
        {#if info.review.kind === "harness"}
          <dd>artifactize harness{info.review.experimental ? " · experimental" : ""}{status.reviewNeeds ? `; needs ${status.reviewNeeds}` : ""}</dd>
        {:else}
          <dd class="muted-text">Chat only. {info.review.reason}</dd>
        {/if}
        {#if entry?.nativeSandboxNote}
          <dt>Isolation</dt>
          <dd>{entry.nativeSandboxNote}</dd>
        {/if}
      </dl>
    {/if}
    <div class="row">
      {#if signing}
        <button class="button" type="button" onclick={() => s.cancelSignIn()}>Cancel sign-in</button>
      {:else}
        <button class="button" type="button" disabled={busy || !status || !("state" in status)} onclick={() => void s.checkAgain(info.id)}>Check again</button>
        {#if status && "state" in status && status.state === "signedIn"}
          <button class="button" type="button" disabled={busy} onclick={() => void s.signOut(info)}>Sign out</button>
        {:else if status && "state" in status && (status.state === "missing" || (status.state === "tooOld" && !info.supportsUpdate))}
          <button class="button" type="button" onclick={() => void s.openLink(info.installUrl)}>How to install</button>
        {:else if status && "state" in status && status.state !== "tooOld"}
          <button class="button" type="button" disabled={busy || s.signingIn !== null} onclick={() => void s.signIn(info)}>Sign in</button>
        {/if}
        {#if !info.supportsUpdate && status && "state" in status && status.path !== null && status.state !== "tooOld"}
          <button class="button" type="button" onclick={() => void s.openLink(info.installUrl)}>How to install</button>
        {/if}
        {#if info.supportsUpdate && status && "state" in status && status.path !== null}
          <button class="button" type="button" disabled={busy || s.signingIn !== null} onclick={() => void s.updateAgent(info)}>{updating ? "Updating…" : "Update"}</button>
        {/if}
        {#if updating}<span class="muted-text" role="status">Updates after this agent’s running Chat turns finish.</span>{/if}
      {/if}
    </div>
    {#if signing && s.signingIn?.prompt?.byHand}
      {@const prompt = s.signingIn.prompt}
      <button class="fold" type="button" aria-expanded={s.byHand} onclick={() => (s.byHand = !s.byHand)}>
        <Icon name={s.byHand ? "unfold" : "fold"} />Finish by hand
      </button>
      {#if s.byHand}
        <pre class="url" aria-label="Sign-in URL">{prompt.url}</pre>
        <form
          class="row"
          onsubmit={(event) => {
            event.preventDefault();
            void s.paste();
          }}
        >
          <input
            class="input"
            aria-label="Sign-in code"
            placeholder="Paste the code the sign-in page gives"
            autocomplete="off"
            spellcheck="false"
            bind:value={s.signingIn.code}
          />
          <button class="button" type="submit">Finish sign-in</button>
        </form>
      {/if}
    {/if}
    {#if s.notice}<p class="warn" role="status">{s.notice}</p>{/if}
  </section>
{:else if entry}
  {@const signingEntry = s.signingIn?.agent === entry.id}
  <section aria-labelledby="agent-title">
    <h2 id="agent-title">
      {entry.name}
      {#if signingEntry}
        <span class="state yellow" data-testid="agent-state"><span class="dot signing"></span>Signing in</span>
      {:else if probe?.kind === "ready"}
        <span class="state ink" data-testid="agent-state"><span class="dot on"></span>Ready</span>
      {:else if probe && probe.kind !== "loading"}
        <span class="state muted" data-testid="agent-state"><span class="dot off"></span>Not ready</span>
      {/if}
    </h2>
    <dl class="facts" aria-label="{entry.name} setup">
      <dt>Command</dt>
      <dd class="mono">{[entry.command, ...entry.args].join(" ")}</dd>
      {#if entry.registry}
        <dt>Pinned version</dt>
        <dd class="mono">{entry.registry.exactVersion} ({entry.registry.distributionKind})</dd>
      {/if}
      {#if entry.secretEnvKeys.length > 0}
        <dt>Secret env</dt>
        <dd class="mono">{entry.secretEnvKeys.join(", ")}</dd>
      {/if}
      {#if probe?.kind === "missing" || probe?.kind === "notSetUp" || probe?.kind === "tooOld"}
        <dt>Chat</dt>
        <dd class="muted-text">{probe.reason}</dd>
      {:else if probe?.kind === "failed"}
        <dt>Chat</dt>
        <dd class="error-text">{probe.error}</dd>
      {:else}
        <dt>Chat</dt>
        <dd>ACP · {entry.command}</dd>
      {/if}
      <dt>Review</dt>
      <dd class="muted-text">Chat only. artifactize has no reviewer harness for {entry.name}.</dd>
      <dt>Isolation</dt>
      <dd>{entry.nativeSandboxNote}</dd>
    </dl>
    <div class="row">
      {#if signingEntry}
        <button class="button" type="button" onclick={() => s.cancelSignIn()}>Cancel sign-in</button>
      {:else}
        <button class="button" type="button" disabled={probe?.kind === "loading"} onclick={() => void s.checkAgain(entry.id)}>Check again</button>
        <!-- An agent that signs itself in over ACP: one button for each way it offers. -->
        {#if probe?.kind === "notSetUp"}
          {#each probe.authMethods as method (method.id)}
            <button class="button" type="button" disabled={s.signingIn !== null} onclick={() => void s.authenticate(entry, method)}>
              {probe.authMethods.length === 1 ? "Sign in" : `Sign in with ${method.name}`}
            </button>
          {/each}
        {/if}
      {/if}
      {#if entry.tier === "custom"}
        <button class="button" type="button" onclick={() => s.editCustomAgent(entry)}>Edit</button>
      {/if}
      <button class="button" type="button" disabled={s.saving} onclick={() => void s.removeAgent(entry.id)}>Remove agent</button>
    </div>
  </section>
{/if}
{#if s.error}<p class="error" role="alert">{s.error}</p>{/if}

<style>
  h2 { gap: 8px; }
  /* D-SET-5: the state at the header row's right, at its weight. */
  .state {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin-left: auto;
    font-weight: 400;
  }
  .state.ink { color: var(--ink); }
  .state.muted { color: var(--ink-2); }
  .state.yellow { color: var(--yellow); }
  .state.red { color: var(--red); }
  .dot {
    flex: none;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--surface-panel);
    box-shadow: inset 0 0 0 1.5px var(--ink-2);
  }
  .dot.on { background: var(--ink); box-shadow: none; }
  .dot.signing { background: var(--yellow); box-shadow: none; }
  .dot.error { background: var(--red); box-shadow: none; }
  .muted-text { color: var(--ink-2); }
  .error-text { color: var(--red); }
  .mono { font-family: var(--mono); }
  /* Finish by hand: a header row with the fold icon (D-INS-9). */
  .fold {
    display: flex;
    align-items: center;
    gap: 4px;
    min-height: var(--row);
    padding: 0;
    border: 0;
    background: none;
    font: inherit;
    font-size: var(--text-small);
    font-weight: 600;
    color: var(--ink);
    cursor: pointer;
  }
  .fold :global(svg) { color: var(--ink-2); }
</style>
