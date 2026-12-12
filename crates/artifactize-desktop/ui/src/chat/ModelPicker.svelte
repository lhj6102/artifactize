<script lang="ts">
  // Target & Config Picker (J-CHAT-MODEL, D-CHAT-7): Settings' one list, every ready agent and
  // then every API provider set up, each a group of its models with their reasoning efforts in
  // shared columns (an agent's thought levels), an agent's mode and its other options rows under
  // its models, grouped values under their headings and an on/off option as one switch; Manage
  // agents ends the menu.
  import type { Attachment } from "svelte/attachments";
  import { getAppState } from "../shell/app.svelte";
  import { composing } from "../shell/keys";
  import { raisedRoom } from "../shell/raised-room";
  import Icon from "../shell/Icon.svelte";
  import { providerName } from "../settings/provider-names";
  import type { ChatConfigChoice, ChatConfigOption, ChatConfigSelection, ChatDirectBackend, ChatSession } from "../ipc/client";
  import { directBackendName, triggerSummary, type MenuAgent, type MenuProvider } from "./model-providers";

  let { session }: { session: ChatSession } = $props();
  const app = getAppState();
  const c = app.chat;
  const target = $derived(session.target);
  const liveOptions = $derived(c.view?.session.id === session.id ? c.view.liveConfigOptions : []);
  const activeAgentOptions = $derived.by(() => {
    if (target?.engine !== "acp") return [];
    if (liveOptions.length > 0) return liveOptions;
    const found = c.agents.find((item) => item.entry.id === target.agent);
    return found?.availability.kind === "ready" ? found.availability.configOptions : [];
  });
  const triggerLabel = $derived(
    target ? triggerSummary(target, c.agents.map((item) => item.entry), activeAgentOptions) : null,
  );
  const query = $derived(c.modelQuery.trim().toLowerCase());
  const matches = (...values: string[]) => values.some((value) => value.toLowerCase().includes(query));

  /** An agent's group: its model rows (the model option's choices, or the agent alone when it
   * offers none), its thought levels as efforts, and its other options (Mode) as rows. */
  type AgentGroup = {
    item: MenuAgent;
    options: ChatConfigOption[];
    model: ChatConfigOption | null;
    thought: ChatConfigOption | null;
    rows: ChatConfigChoice[];
    extra: ChatConfigOption[];
  };

  function agentOptionsFor(item: MenuAgent): ChatConfigOption[] {
    if (target?.engine === "acp" && target.agent === item.entry.id && liveOptions.length > 0) return liveOptions;
    return item.availability.kind === "ready" ? item.availability.configOptions : [];
  }

  const agentGroups = $derived.by(() =>
    c.agents.flatMap<AgentGroup>((item) => {
      if (item.availability.kind === "missing" || item.availability.kind === "notSetUp") return [];
      const options = agentOptionsFor(item);
      const model = options.find((opt) => opt.category === "model") ?? null;
      const thought = options.find((opt) => opt.category === "thought_level") ?? null;
      // The mode first, then every other option the agent offers for its session.
      const extra = [
        ...options.filter((opt) => opt.category === "mode"),
        ...options.filter((opt) => opt.category === "other"),
      ];
      const named = matches(item.entry.name, item.entry.id);
      const rows = (model?.choices ?? []).filter((choice) => !query || named || matches(choice.name, choice.value));
      if (query && !named && rows.length === 0) return [];
      return [{ item, options, model, thought, rows, extra: query && !named ? [] : extra }];
    }),
  );

  const groups = $derived.by(() =>
    c.providers.flatMap<MenuProvider & { name: string }>(({ provider, directBackend, listing }) => {
      if (listing.kind === "notSetUp") return [];
      const name = providerName(provider);
      const matchesProvider = matches(name, provider);
      if (listing.kind !== "models") return query ? [] : [{ provider, directBackend, name, listing }];
      const models = matchesProvider
        ? listing.models
        : listing.models.filter(({ slug, displayName }) => matches(slug, displayName));
      return models.length || (!query && matchesProvider)
        ? [{ provider, directBackend, name, listing: { kind: "models" as const, models } }]
        : [];
    }),
  );

  /** One column per effort any listed model offers, an API provider's or an agent's thought
   * level, so an effort stands in one place down the menu. */
  const efforts = $derived([
    ...new Set([
      ...agentGroups.flatMap(({ thought }) => (thought?.choices ?? []).map((choice) => choice.value)),
      ...c.providers.flatMap(({ listing }) =>
        listing.kind === "models" ? listing.models.flatMap((item) => item.efforts) : [],
      ),
    ]),
  ]);
  /** An option's values in the order the agent lists them, each run of one group together. */
  function grouped(choices: ChatConfigChoice[]): { group: string | null; choices: ChatConfigChoice[] }[] {
    const runs: { group: string | null; choices: ChatConfigChoice[] }[] = [];
    for (const choice of choices) {
      const group = choice.group ?? null;
      const last = runs.at(-1);
      if (last && last.group === group) last.choices.push(choice);
      else runs.push({ group, choices: [choice] });
    }
    return runs;
  }

  /** An option row's cells: as many as the widest run of its values and the effort columns. */
  const modeCells = $derived(
    Math.max(
      efforts.length,
      ...agentGroups.flatMap(({ extra }) =>
        extra.flatMap((opt) => (opt.kind === "boolean" ? [1] : grouped(opt.choices).map((run) => run.choices.length))),
      ),
    ),
  );

  /** What is not set up yet, agents and API providers together (D-CHAT-7). */
  const notSetUp = $derived([
    ...c.agents
      .filter((item) => item.availability.kind === "missing" || item.availability.kind === "notSetUp")
      .map((item) => item.entry.name),
    ...c.providers.filter(({ listing }) => listing.kind === "notSetUp").map(({ provider }) => providerName(provider)),
  ]);

  let trigger: HTMLButtonElement;

  const room = raisedRoom("above");
  const focus: Attachment<HTMLInputElement> = (input) => input.focus({ preventScroll: true });
  const dismiss: Attachment<HTMLElement> = (picker) => {
    if (!c.picking || app.mode !== "chat") return;
    const outside = (event: PointerEvent) => {
      if (!event.composedPath().includes(picker)) c.picking = false;
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || composing(event)) return;
      event.preventDefault();
      event.stopPropagation();
      c.picking = false;
      trigger.focus({ preventScroll: true });
    };
    window.addEventListener("pointerdown", outside, true);
    window.addEventListener("keydown", escape, true);
    return () => {
      window.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("keydown", escape, true);
    };
  };

  function pickDirect(directBackend: ChatDirectBackend, model: string, effort: string | null) {
    trigger.focus({ preventScroll: true });
    void c.setTarget(session.id, { engine: "direct", backend: directBackend, model, effort });
  }

  /** Keep explicit choices; defaults reported by another session are not permission choices. */
  function pickAgent(group: AgentGroup, set: { option: ChatConfigOption; value: string }[]) {
    trigger.focus({ preventScroll: true });
    const agentId = group.item.entry.id;
    const localOptions = isAgent(group) && liveOptions.length > 0;
    const base: ChatConfigSelection[] =
      target?.engine === "acp" && target.agent === agentId && (target.config ?? []).length > 0
        ? [...(target.config ?? [])]
        : group.options
            .filter((opt) => opt.currentValue !== "" && (localOptions || opt.category === "model" || opt.category === "thought_level"))
            .map((opt) => ({ id: opt.id, value: opt.currentValue, category: opt.category }));
    const changed = set.map(({ option }) => option.id);
    const config = [
      ...base.filter((item) => !changed.includes(item.id)),
      ...set.map(({ option, value }) => ({ id: option.id, value, category: option.category })),
    ];
    void c.setTarget(session.id, { engine: "acp", agent: agentId, config });
  }

  function current(group: AgentGroup, option: ChatConfigOption | null): string | null {
    if (!option) return null;
    if (target?.engine === "acp" && target.agent === group.item.entry.id) {
      const saved = (target.config ?? []).find((item) => item.id === option.id);
      if (saved) return saved.value;
    }
    return option.currentValue;
  }

  const isAgent = (group: AgentGroup) => target?.engine === "acp" && target.agent === group.item.entry.id;

  /** The mode the session's agent reports, when it is not the one chosen for its next turn. */
  function reported(group: AgentGroup, option: ChatConfigOption): string | null {
    if (!isAgent(group) || option.category !== "mode" || option.currentValue === "") return null;
    return current(group, option) === option.currentValue ? null : option.currentValue;
  }
</script>

{#snippet cells(group: AgentGroup, option: ChatConfigOption, choices: ChatConfigChoice[], value: string | null)}
  {@const now = reported(group, option)}
  {#each Array.from({ length: modeCells }, (_, index) => choices[index]) as choice, index (choice?.value ?? `empty-${index}`)}
    {#if choice}
      <button
        class="item effort"
        class:bypass={choice.bypassWarning && option.category === "mode"}
        class:reported={now === choice.value}
        title={choice.bypassWarning && option.category === "mode" ? "This mode may approve the agent's actions without asking" : undefined}
        role="menuitemradio"
        aria-label={`${group.item.entry.name} ${option.name} · ${choice.name}${now === choice.value ? " (the agent's mode now)" : ""}`}
        aria-checked={isAgent(group) && value === choice.value}
        disabled={c.choosing.has(session.id)}
        onclick={() => pickAgent(group, [{ option, value: choice.value }])}
      >{choice.name}</button>
    {:else}
      <span class="effort" aria-hidden="true"></span>
    {/if}
  {/each}
{/snippet}

{#snippet efforted(group: AgentGroup, choice: ChatConfigChoice | null, name: string)}
  {@const selected = isAgent(group) && (choice === null || current(group, group.model) === choice.value)}
  {@const thought = current(group, group.thought)}
  {@const offered = new Set((group.thought?.choices ?? []).map((each) => each.value))}
  <div class="item-row" class:selected role="presentation">
    <button
      class="item name"
      role="menuitemradio"
      aria-checked={selected}
      disabled={c.choosing.has(session.id)}
      onclick={() => pickAgent(group, choice && group.model ? [{ option: group.model, value: choice.value }] : [])}
    >{name}</button>
    {#each efforts as effort (effort)}
      {#if group.thought && offered.has(effort)}
        {@const thoughtOption = group.thought}
        <button
          class="item effort"
          role="menuitemradio"
          aria-label={`${name} · ${effort}`}
          aria-checked={selected && thought === effort}
          disabled={c.choosing.has(session.id)}
          onclick={() =>
            pickAgent(group, [
              ...(choice && group.model ? [{ option: group.model, value: choice.value }] : []),
              { option: thoughtOption, value: effort },
            ])}
        >{thoughtOption.choices.find((each) => each.value === effort)?.name ?? effort}</button>
      {:else}
        <span class="effort" aria-hidden="true"></span>
      {/if}
    {/each}
  </div>
{/snippet}

<div class="picker" {@attach dismiss}>
  <button
    class="model"
    bind:this={trigger}
    disabled={session.unavailable !== null}
    aria-haspopup="menu"
    aria-expanded={c.picking}
    aria-busy={c.choosing.has(session.id)}
    onclick={() => (c.picking ? (c.picking = false) : void c.openPicker())}
  >
    <span class="model-name" class:empty={!triggerLabel}>{triggerLabel ?? "Choose a model"}</span><Icon name="unfold" />
  </button>
  {#if c.picking && session.unavailable === null}
    <div
      class="menu"
      {@attach room}
      role="menu"
      aria-label="Targets"
      style:--effort-width={`${modeCells * 52}px`}
    >
      <input
        class="filter"
        type="search"
        aria-label="Filter targets"
        placeholder="Filter targets"
        value={c.modelQuery}
        oninput={(event) => (c.modelQuery = event.currentTarget.value)}
        {@attach focus}
      />
      {#if c.providerError}<p class="note failed">{c.providerError}</p>{/if}

      {#each agentGroups as group (group.item.entry.id)}
        {@const item = group.item}
        <div role="group" aria-label={item.entry.name}>
          <p class="label">{item.entry.name}</p>
          {#if item.availability.kind === "loading"}
            <p class="note">Reading models…</p>
          {:else if item.availability.kind === "failed"}
            <p class="note failed">{item.availability.error}</p>
          {:else if item.availability.kind === "tooOld"}
            <p class="note failed">{item.availability.reason}</p>
          {:else}
            {#if group.model}
              {#each group.rows as choice, index (choice.value)}
                {#if choice.group && choice.group !== group.rows[index - 1]?.group}
                  <p class="sublabel">{choice.group}</p>
                {/if}
                {@render efforted(group, choice, choice.name)}
              {/each}
            {:else}
              {@render efforted(group, null, item.entry.name)}
            {/if}
            {#each group.extra as option (option.id)}
              {@const value = current(group, option)}
              {#if option.kind === "boolean"}
                {@const on = value === "true"}
                <div class="item-row" role="group" aria-label="{item.entry.name} {option.name}">
                  <span class="item name mode-name">{option.name}</span>
                  <button
                    class="item effort switch"
                    role="menuitemcheckbox"
                    aria-label={`${item.entry.name} ${option.name}`}
                    aria-checked={on}
                    disabled={c.choosing.has(session.id)}
                    onclick={() => pickAgent(group, [{ option, value: on ? "false" : "true" }])}
                  >{on ? "On" : "Off"}</button>
                  {#each Array.from({ length: modeCells - 1 }) as _, index (index)}<span class="effort" aria-hidden="true"></span>{/each}
                </div>
              {:else}
                {#each grouped(option.choices) as run, index (run.group ?? `run-${index}`)}
                  <div class="item-row" role="group" aria-label={`${item.entry.name} ${option.name}${run.group ? ` · ${run.group}` : ""}`}>
                    <span class="item name mode-name" class:sub={index > 0 || run.group !== null}>{index === 0 ? option.name : ""}{#if run.group}<span class="run">{run.group}</span>{/if}</span>
                    {@render cells(group, option, run.choices, value)}
                  </div>
                {/each}
              {/if}
              {#if option.description && option.category === "other"}<p class="note described">{option.description}</p>{/if}
            {/each}
          {/if}
        </div>
      {/each}

      {#each groups as { provider, directBackend, name, listing } (provider)}
        <div role="group" aria-label={name}>
          <p class="label">{name}</p>
          {#if listing.kind === "failed"}
            <p class="note failed">{listing.error}</p>
          {:else if listing.kind === "cliMissing"}
            <p class="note">{listing.reason}</p>
          {:else if listing.kind === "cliTooOld"}
            <p class="note failed">{listing.error}</p>
          {:else if listing.kind === "loading"}
            <p class="note">Reading models…</p>
          {:else if listing.kind === "models"}
            {#each listing.models as item (item.slug)}
              {@const selected =
                target?.engine === "direct" &&
                directBackendName(target.backend) === provider &&
                target.model === item.slug}
              <div class="item-row" class:selected role="presentation">
                <button
                  class="item name"
                  role="menuitemradio"
                  aria-checked={selected}
                  disabled={c.choosing.has(session.id)}
                  onclick={() => pickDirect(directBackend, item.slug, target?.engine === "direct" && item.efforts.includes(target.effort ?? "") ? (target.effort ?? null) : null)}
                >{item.displayName}</button>
                {#each efforts as effort (effort)}
                  {#if item.efforts.includes(effort)}
                    <button
                      class="item effort"
                      role="menuitemradio"
                      aria-label={`${item.displayName} · ${effort}`}
                      aria-checked={selected && target?.engine === "direct" && target.effort === effort}
                      disabled={c.choosing.has(session.id)}
                      onclick={() => pickDirect(directBackend, item.slug, effort)}
                    >{effort}</button>
                  {:else}
                    <span class="effort" aria-hidden="true"></span>
                  {/if}
                {/each}
              </div>
            {:else}
              <p class="note">No models listed.</p>
            {/each}
          {/if}
        </div>
      {/each}
      {#if query && agentGroups.length === 0 && groups.length === 0}<p class="note">No target matches.</p>{/if}

      <hr />
      <button
        class="item connect"
        role="menuitem"
        onclick={() => {
          c.picking = false;
          app.openSettings("agents");
        }}
      ><Icon name="settings" />Manage agents</button>
      {#if notSetUp.length}<p class="note setup">Not set up: {notSetUp.join(", ")}</p>{/if}
    </div>
  {/if}
</div>

<style>
  .picker { position: relative; min-width: 0; }
  .model {
    display: flex;
    align-items: center;
    gap: 4px;
    max-width: 100%;
    height: var(--control);
    padding: 0 8px;
    border: 1px solid var(--line-group);
    border-radius: var(--radius-control);
    background: none;
    color: var(--ink);
    font: inherit;
    font-size: var(--text-small);
    cursor: pointer;
  }
  .model-name, .name { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .model-name.empty { color: var(--ink-2); }
  .model:hover { background: var(--surface-group); }
  /* D-CHAT-7: the menu opens into the space above the selector. */
  .menu {
    position: absolute;
    inset: auto auto 100% 0;
    z-index: 30;
    box-sizing: border-box;
    width: min(max(280px, calc(180px + var(--effort-width))), var(--raised-width, calc(100vw - 32px)));
    max-height: var(--raised-height, 65vh);
    overflow: auto;
    overscroll-behavior: contain;
    padding: 4px;
    background: var(--glass-sheen), var(--surface-raised);
    -webkit-backdrop-filter: blur(var(--glass-blur)) saturate(1.3);
    backdrop-filter: blur(var(--glass-blur)) saturate(1.3);
    border: 1px solid var(--line-panel);
    border-radius: var(--radius-control);
    box-shadow: 0 2px 8px var(--scrim), inset 0 1px 0 var(--glass-highlight);
  }
  .filter {
    position: sticky;
    top: 0;
    z-index: 1;
    box-sizing: border-box;
    width: 100%;
    height: var(--control);
    padding: 0 8px;
    border: 1px solid var(--line-input);
    border-radius: var(--radius-control);
    background: var(--surface-input);
    color: var(--ink);
    font: inherit;
  }
  .filter::placeholder { color: var(--ink-2); }
  .label, .note { margin: 0; padding: 4px 8px; color: var(--ink-2); }
  .label { padding-top: 8px; font-size: var(--text-label); font-weight: 600; letter-spacing: 0.06em; text-transform: uppercase; }
  .note { font-size: var(--text-small); overflow-wrap: anywhere; }
  .setup { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .failed { color: var(--red); }
  .item-row { display: flex; border-radius: var(--radius-control); }
  .item-row.selected { background: var(--selection); }
  .item {
    min-height: var(--row);
    margin: 0;
    border: 0;
    background: none;
    color: var(--ink-2);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .item:focus-visible { outline-offset: -2px; }
  .name { flex: 1; min-width: 0; padding: 0 8px; }
  .selected .name { color: var(--ink); }
  .effort { flex: 0 1 52px; min-width: 0; overflow: hidden; text-overflow: ellipsis; padding: 0; text-align: center; font-size: var(--text-small); }
  .effort[aria-checked="true"] { color: var(--ink); box-shadow: inset 0 -2px 0 var(--current-mark); }
  .item:hover:not(.selected .name) { background: var(--surface-group); }
  /* An agent's option rows: the name as a model's is, its values in the effort cells; a
     grouped option's heading beside its run of values, an on/off option one switch. */
  .mode-name { display: flex; align-items: center; gap: 6px; cursor: default; }
  .mode-name:hover { background: none; }
  .run { overflow: hidden; text-overflow: ellipsis; color: var(--ink-2); font-size: var(--text-small); }
  .sub .run { margin-left: auto; }
  .sublabel { margin: 0; padding: 4px 8px 0; color: var(--ink-2); font-size: var(--text-small); }
  .described { padding-top: 0; }
  /* The mode the agent reports now, when it is not the one its next turn is given. */
  .effort.reported { text-decoration: underline dotted; text-underline-offset: 3px; }
  .connect { display: flex; align-items: center; gap: 8px; width: 100%; padding: 0 8px; }
  hr { margin: 4px 0; border: 0; border-top: 1px solid var(--line-group); }
</style>
