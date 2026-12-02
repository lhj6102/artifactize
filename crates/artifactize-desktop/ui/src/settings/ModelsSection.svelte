<script lang="ts">
  // Models (J-SET-MODELS, D-SET-11): List models, then one row per model with what it serves
  // there, Chat · Review, Chat or Review; the reason an entry not set up gives, or a failure.
  import { getSettingsState } from "./settings-state.svelte";

  const s = getSettingsState();
  const roles = (chat: boolean, review: boolean) => [chat ? "Chat" : null, review ? "Review" : null].filter(Boolean).join(" · ");
</script>

<section aria-labelledby="models-title">
  <h2 id="models-title">Models</h2>
  <div class="row">
    <button class="button" type="button" disabled={s.listing} onclick={() => void s.listModels()}>List models</button>
  </div>
  {#if s.models?.kind === "failed"}
    <p class="error" role="alert">{s.models.error}</p>
  {:else if s.models?.kind === "note"}
    <p class="muted">{s.models.text}</p>
  {:else if s.models?.kind === "models"}
    {#if s.models.models.length === 0}
      <p class="muted">No models listed.</p>
    {:else}
      <ul class="models" aria-label="Models">
        {#each s.models.models as model (model.slug)}
          <li>{model.displayName}<code>{model.slug}</code><span class="roles">{roles(model.chat, model.review)}</span></li>
        {/each}
      </ul>
    {/if}
  {/if}
</section>

<style>
  .roles {
    margin-left: auto;
    color: var(--ink-2);
    font-size: var(--text-small);
  }
</style>
