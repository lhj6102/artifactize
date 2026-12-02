<script lang="ts">
  // Consent to a pinned install (J-SET-REGISTRY, J-SET-ADAPTER, D-OVL-8): a Registry agent or a
  // built-in agent's Chat adapter, its full spec and SHA-256 shown before anything is installed.
  import { Dialog } from "bits-ui";
  import { getSettingsState } from "./settings-state.svelte";

  const s = getSettingsState();
</script>

<Dialog.Root
  open={s.consent !== null}
  onOpenChange={(open) => {
    if (!open) s.consent = null;
  }}
>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog registry-consent">
      <Dialog.Title class="dialog-title">{s.consent?.kind === "adapter" ? "Install the Chat adapter" : "Install the agent from the Registry"}</Dialog.Title>
      {#if s.consent}
        {@const consent = s.consent}
        {@const spec = consent.spec}
        <!-- Nothing is installed without the SHA-256 shown here (D-SET-9, D-OVL-8). -->
        {@const undigested = !spec.artifactSha256}
        <form
          class="dialog-layout"
          onsubmit={(event) => {
            event.preventDefault();
            if (!undigested) void s.install(consent);
          }}
        >
          <div class="dialog-body">
            <dl class="facts">
              <dt>Agent</dt>
              <dd>{spec.displayName} (<span class="mono">{spec.registryId}</span>)</dd>
              <dt>Pinned version</dt>
              <dd class="mono">{spec.exactVersion}</dd>
              <dt>Platform</dt>
              <dd class="mono">{spec.platform}</dd>
              <dt>Distribution</dt>
              <dd class="mono">{spec.distributionKind}</dd>
              <dt>Source</dt>
              <dd class="mono">{spec.packageOrUrl}</dd>
              {#if (spec.args ?? []).length > 0}
                <dt>Arguments</dt>
                <dd class="mono">{(spec.args ?? []).join(" ")}</dd>
              {/if}
              <dt>Environment</dt>
              <dd class="mono">
                {#if Object.keys(spec.envPairs ?? {}).length > 0}
                  {Object.entries(spec.envPairs ?? {})
                    .map(([key, value]) => `${key}=${value}`)
                    .join(", ")}
                {:else}
                  None
                {/if}
              </dd>
              <dt>SHA-256</dt>
              <dd class="mono">{spec.artifactSha256 ?? "Not published by the Registry"}</dd>
            </dl>
            {#if !undigested && (spec.distributionKind === "npx" || spec.distributionKind === "uvx")}
              <label class="consent-opt">
                <input
                  type="checkbox"
                  checked={spec.buildScriptsAllowed}
                  onchange={(event) => {
                    if (s.consent) s.consent = { ...s.consent, spec: { ...s.consent.spec, buildScriptsAllowed: event.currentTarget.checked } };
                  }}
                /> Allow package build scripts (off by default)
              </label>
            {/if}
            {#if undigested}
              <p class="consent-opt">The Registry publishes no SHA-256 for it, so it cannot be installed.</p>
            {/if}
            {#if s.consentError}<p class="error" role="alert">{s.consentError}</p>{/if}
          </div>
          <div class="dialog-actions">
            <Dialog.Close class="button">Cancel</Dialog.Close>
            <button class="button primary" type="submit" disabled={s.installing || undigested}>
              {s.installing ? "Installing…" : "Install"}
            </button>
          </div>
        </form>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<style>
  :global(.dialog.registry-consent) { width: min(480px, 92vw); }
  /* The dialog renders outside Settings, so it carries Settings' facts grid itself. */
  .dialog-body .facts {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: 4px 16px;
    margin: 0;
  }
  .dialog-body dt { color: var(--ink-2); }
  .dialog-body dd { margin: 0; overflow-wrap: anywhere; }
  .dialog-body .error { margin: 8px 0 0; color: var(--red); }
  .mono { font-family: var(--mono); }
  .consent-opt { display: flex; align-items: center; gap: 4px; margin-top: 8px; font-size: var(--text-small); }
</style>
