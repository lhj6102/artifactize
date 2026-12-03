<script lang="ts">
  // The read-only Detail of a request that is not an open Human review, of an Artifact or of a
  // Run, in sections under header rows that fold by their names (Section). An eval's Summary is
  // its status line (with what running it took and spent, or what reuse saved), its
  // instruction and its Result, then Execution options, Execution metadata and Fingerprint and
  // Debug, folded; on a Current, what verify would do and why in place of the status, and the
  // result it would reuse. A request with a log switches between its Summary and its log: an
  // Agent's live transcript, or a runtime's saved output. An Artifact's Detail is its Path and
  // Debug; a Run's leads with its Outcome and what it Waits for, then What, Provenance and
  // Technical.
  import type { Attachment } from "svelte/attachments";
  import { call, useIpc, type DetailView, type Field, type RunPanel } from "../ipc/client";
  import Icon from "../shell/Icon.svelte";
  import Instruction from "../shell/Instruction.svelte";
  import Section from "../shell/Section.svelte";
  import { markIcon, statusIcon } from "../shell/icons";
  import { tone } from "../shell/tone";
  import ResultEntries from "./ResultEntries.svelte";
  import Transcript from "./Transcript.svelte";

  let {
    detail,
    run = null,
    path = true,
    debugFacts = [],
    opener = () => null,
    log = $bindable(),
  }: {
    detail: DetailView;
    run?: RunPanel | null;
    /** Facts the caller knows of this Artifact, shown first under Debug. */
    debugFacts?: [string, string][];
    /** An Artifact's Path is shown: a Current shows its Definition instead. */
    path?: boolean;
    /** What opening an Artifact its instruction names does here, or `null` when it cannot
     * open here (D-INS-13). */
    opener?: (name: string) => (() => void) | null;
    /** The log rather than the Summary; the caller owns it. */
    log: boolean;
  } = $props();

  const origin = $derived(run?.origin ?? null);
  const ORIGIN_LABELS = { cli: "CLI", mcp: "MCP client", unknown: "Unknown" };
  const agent = $derived(detail.profile === "agent" && detail.request !== null);
  /** The name of the request's log, if it has one. */
  class LogAvailability { request = $state<string | null>(null); }
  const logs = new LogAvailability();
  const ipc = useIpc();
  const probe: Attachment = () => {
    const id = agent ? detail.request : null;
    if (!id) return;
    // The resolver also handles reused transcripts and shares the same answer as the log.
    let alive = true;
    void call(ipc.transcriptOpen(id, null)).then((opened) => {
      if (opened.kind === "local") {
        void ipc.transcriptClose(opened.handle);
        if (alive) logs.request = id;
      } else if (alive) logs.request = null;
    }, () => { if (alive) logs.request = null; });
    return () => { alive = false; };
  };
  const logName = $derived(agent && logs.request === detail.request ? "Agent log" : detail.evidence ? "Runtime log" : null);
  const showLog = $derived(log && logName !== null);
  const card = $derived(detail.card);

  /** The Summary's own facts, each shown in its place rather than under Debug: its options,
   * how it ran (its times and usage), its fingerprint. */
  const OPTIONS = ["Profile", "Options"];
  const METADATA = ["Timing", "Usage", "Saved usage", "Work", "Budget"];
  const SHOWN = new Set(["Status", "Instruction", "Result", "Error", "Fingerprint", ...OPTIONS, ...METADATA]);
  /** An Artifact's evals are listed above its Detail already. */
  const ARTIFACT_SHOWN = new Set(["Status", "Path", "Target kind", "Address", "Evals"]);

  const fields = $derived(detail.sections.flatMap((section) => section.fields));
  const waits = $derived(detail.sections.flatMap((section) => section.waits));
  const pick = (keys: string[]): Field[] => fields.filter((field) => keys.includes(field.key));
  const debugFields = $derived(fields.filter((field) => !(detail.target === "artifact" ? ARTIFACT_SHOWN : SHOWN).has(field.key)));

  /** Tokens in thousands or millions: `48.2k`, `1.3M` (a lone `m` would read as minutes). */
  function count(tokens: number): string {
    if (tokens < 1000) return String(tokens);
    if (tokens < 1_000_000) return `${(tokens / 1000).toFixed(1).replace(/\.0$/, "")}k`;
    return `${(tokens / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
  }
  /** What running it took and spent, or what reuse saved. A Human eval has none. */
  const spent = $derived.by(() => {
    if (!card || detail.profile === "human") return [];
    const saved = card.reused ? "saved " : "";
    return [card.took && `${saved}${card.took}`, card.tokens !== null && `${saved}${count(card.tokens)} tokens`].filter(
      (part): part is string => Boolean(part),
    );
  });
  /** Beside the status, in secondary ink: what it took and spent, its model, how it ended. */
  const cost = $derived(
    [...spent, ...(card?.model && detail.profile !== "human" ? [card.model] : []), ...(card?.exitCode != null ? [`exit ${card.exitCode}`] : [])].join(" · "),
  );
  const hasResult = $derived(card !== null && (card.result !== null || card.error !== null));
  const options = $derived(pick(OPTIONS));
  const metadata = $derived(pick(METADATA));
  const fingerprint = $derived(pick(["Fingerprint"]));
  /** A Run's sections after its outcome and what it waits for. */
  const runSections = $derived.by(() => {
    const sections = detail.sections.filter((section) => section.name !== "outcome" && section.name !== "waits" && section.fields.length > 0);
    if (origin && !sections.some((section) => section.name === "provenance")) {
      const technical = sections.findIndex((section) => section.name === "technical");
      sections.splice(technical < 0 ? sections.length : technical, 0, { name: "provenance", title: "Provenance", fields: [], waits: [] });
    }
    return sections;
  });
  /** A Run's other outcome facts (its errors, what waits or runs), each said once. */
  const outcomeFields = $derived(detail.sections.find((section) => section.name === "outcome")?.fields ?? []);
  const words = (status: string) => status.replaceAll("_", " ");
</script>

{#snippet facts(list: Field[] | [string, string][], provenance = false)}
  <dl>
    {#if provenance && origin}
      <dt>Started by</dt>
      <dd>
        {#if origin.kind === "chat"}
          Chat · {origin.title}
        {:else}
          {ORIGIN_LABELS[origin.kind]}
        {/if}
      </dd>
    {/if}
    <!-- A Detail can repeat a key: key by position. -->
    {#each list as fact, at (at)}
      {@const [key, value] = Array.isArray(fact) ? fact : [fact.key, fact.value]}
      <dt>{key}</dt>
      <dd>{value}</dd>
    {/each}
  </dl>
{/snippet}

{#snippet debug()}
  {#if debugFacts.length > 0 || debugFields.length > 0 || waits.length > 0 || card?.raw}
    <Section name="Debug">
      <!-- What it waits for first, then the rest of its record. -->
      <dl class="debug">
        {#if waits.length > 0}
          <dt>Waits for</dt>
          <dd>{waits.map((line) => line.text).join("\n")}</dd>
        {/if}
        {#each debugFacts as [key, value], at (at)}
          <dt>{key}</dt>
          <dd>{value}</dd>
        {/each}
        {#each debugFields as field, at (at)}
          <dt>{field.key}</dt>
          <dd>{field.value}</dd>
        {/each}
      </dl>
      <!-- The result whole, as it is saved. -->
      {#if card?.raw}<pre class="raw" aria-label="Raw result">{card.raw}</pre>{/if}
    </Section>
  {/if}
{/snippet}

<!-- Focusable so the arrows and PgUp/PgDn scroll the Summary. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div class="full" {@attach probe} tabindex="0" role="document">
  {#if logName}
    <div class="views" role="tablist" aria-label="Views">
      <button class="view" role="tab" aria-selected={!showLog} onclick={() => (log = false)}>Summary</button>
      <span class="bar" aria-hidden="true">|</span>
      <button class="view" role="tab" aria-selected={showLog} onclick={() => (log = true)}>{logName}</button>
    </div>
  {/if}
  {#if showLog && agent && detail.request}
    <!-- A log replaces everything below the switch. -->
    <div class="shown">
      {#key detail.request}
        <Transcript id={detail.request} />
      {/key}
    </div>
  {:else if showLog && detail.evidence}
    <div class="shown evidence">
      <pre aria-label={detail.evidence.title}>{detail.evidence.text}</pre>
    </div>
  {:else if detail.target === "run" && detail.outcome}
    {@const outcome = detail.outcome}
    <div class="shown sections">
      <Section name="Outcome">
        <dl>
          {#if detail.mark}
            <dt>Status</dt>
            <dd class="status {tone(detail.mark.status)}"><Icon name={statusIcon(detail.mark.status)} /> {words(detail.mark.status)}</dd>
          {/if}
          {#if outcome.failed.length > 0}
            <dt>Failed</dt>
            <dd class="marks">
              {#each outcome.failed as failed, at (at)}
                <span><span class={tone(failed.mark.status)}><Icon name={statusIcon(failed.mark.status)} label={words(failed.mark.status)} /></span>{failed.text}</span>
              {/each}
            </dd>
          {/if}
          {#if outcome.tally.length > 0}
            <dt>Tally</dt>
            <dd class="marks">
              {#each outcome.tally as counted, at (at)}
                <span><span class={tone(counted.mark.status)}><Icon name={statusIcon(counted.mark.status)} /></span>{counted.count} {words(counted.mark.status)}</span>
              {/each}
            </dd>
          {/if}
          <dt>{outcome.finished ? "Took" : "Running for"}</dt>
          <dd>{outcome.took}</dd>
          {#if outcome.comment}
            <dt>Comment</dt>
            <dd>{outcome.comment}</dd>
          {/if}
          {#each outcomeFields as field, at (at)}
            <dt>{field.key}</dt>
            <dd>{field.value}</dd>
          {/each}
        </dl>
      </Section>
      {#if waits.length > 0}
        <Section name="Waits for">
          <ul class="waits">
            {#each waits as line, at (at)}
              <li class:pending={line.pending}>{line.text}</li>
            {/each}
          </ul>
        </Section>
      {/if}
      {#each runSections as section (section.name)}
        <Section name={section.title}>
          {@render facts(section.fields, section.name === "provenance")}
        </Section>
      {/each}
    </div>
  {:else if detail.target === "artifact"}
    <div class="shown sections">
      {#each path ? pick(["Path"]) : [] as field (field.key)}
        <!-- Read-only facts: what the PATH names, and where a Live Artifact is observed. -->
        <Section name="Path">
          <dl class="path">
            <dt>Target</dt>
            <dd class="mono">{field.value}</dd>
            {#each pick(["Address"]) as address (address.key)}
              <dt>Address</dt>
              <dd class="mono">{address.value}</dd>
            {/each}
          </dl>
        </Section>
      {/each}
      {@render debug()}
    </div>
  {:else if card}
    <div class="shown">
      {#if detail.plan}
        <!-- A Current: what verify would do, and why, in place of a status. -->
        <p class="summary">
          <span class="status {tone(detail.plan.tone)}">{#if markIcon(detail.plan.glyph, detail.plan.tone)}<Icon name={markIcon(detail.plan.glyph, detail.plan.tone)!} />{/if} {detail.plan.text}</span>
          <span class="cost">{detail.plan.reason}</span>
        </p>
      {:else if detail.mark}
        <p class="summary">
          <span class="status {tone(detail.mark.status)}"><Icon name={statusIcon(detail.mark.status)} /> {words(detail.mark.status)}{card.reused ? " · REUSED" : ""}</span>
          {#if cost}<span class="cost">{cost}</span>{/if}
        </p>
      {/if}
      {#if card.instruction.length > 0}<p class="instruction"><Instruction parts={card.instruction} {opener} /></p>{/if}
      <div class="sections">
        {#if hasResult}
          <Section name="Result">
            <div class="result">
              {#if card.error}<p class="error">{card.error}</p>{/if}
              <ResultEntries entries={card.result ?? []} />
            </div>
          </Section>
        {/if}
        {#if options.length > 0}
          <Section name="Execution options">{@render facts(options)}</Section>
        {/if}
        <!-- On a Current too, each when its facts are present (D-INS-8); what the status line says
             (its time, tokens and exit) is not said again. -->
        {#if metadata.length > 0}
          <Section name="Execution metadata">{@render facts(metadata)}</Section>
        {/if}
        {#if fingerprint.length > 0}
          <Section name="Fingerprint">{@render facts(fingerprint)}</Section>
        {/if}
        {@render debug()}
      </div>
    </div>
  {:else}
    <div class="shown">
      {#if detail.summary}<p class="summary {tone(detail.mark?.status)}">{detail.summary}</p>{/if}
      <div class="sections">
        {#each detail.sections as section (section.name)}
          {#if section.fields.length > 0}
            <Section name={section.title}>{@render facts(section.fields, section.name === "provenance")}</Section>
          {/if}
        {/each}
      </div>
    </div>
  {/if}
</div>

<style>
  /* A plain text switch: the chosen view is brighter and carries the current underline. */
  .views {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 8px;
    padding: 0 var(--pad) 8px;
  }
  .view {
    margin: 0 -4px;
    padding: 0 4px 2px;
    border: 0;
    background: none;
    font: inherit;
    color: var(--ink-2);
    cursor: pointer;
  }
  .view:not([aria-selected="true"]):hover {
    color: var(--ink);
    background: var(--surface-group);
  }
  .view[aria-selected="true"] {
    color: var(--ink);
    box-shadow: inset 0 -2px 0 var(--current-mark);
  }
  .view:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: 2px;
  }
  .bar {
    color: var(--ink-3);
  }
  /* Sizes flow from the Detail down: every column is at most the width it is given. */
  .full {
    height: 100%;
    display: grid;
    grid-template-rows: auto minmax(0, 1fr);
    grid-template-columns: minmax(0, 1fr);
    min-height: 0;
  }
  .full:focus-visible {
    outline: 2px solid var(--focus);
    outline-offset: -2px;
  }
  .shown {
    grid-row: 2;
    overflow: auto;
    min-width: 0;
    min-height: 0;
    overflow-wrap: anywhere;
  }
  /* The status line: the verdict's icon and word in its colour, the rest in secondary ink. */
  .summary {
    margin: 0 0 8px;
    padding: 0 var(--pad);
    overflow-wrap: anywhere;
  }
  .status {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    margin-right: 10px;
  }
  dd.status {
    display: flex;
    margin-right: 0;
  }
  .cost {
    color: var(--ink-2);
    font-size: var(--text-small);
    font-weight: 400;
    font-variant-numeric: tabular-nums;
  }
  .instruction {
    margin: 0;
    padding: 0 var(--pad) 10px;
    white-space: pre-wrap;
  }
  .sections p {
    margin: 0 0 4px;
    white-space: pre-wrap;
  }
  .muted {
    color: var(--ink-2);
  }
  /* Debug's values are selectable and in --mono; the raw result has its own scrolling box. */
  .debug dd {
    font-family: var(--mono);
    user-select: text;
  }
  .raw {
    margin: 8px 0 0;
    max-height: 320px;
    overflow: auto;
    padding: 6px 8px;
    font: var(--text-small) var(--mono);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    background: var(--surface-input);
    border: 1px solid var(--line-input);
    border-radius: var(--radius-control);
    user-select: text;
  }
  .error {
    color: var(--red);
  }
  /* Header → label → value: keys right-aligned in secondary ink, values in tabular figures. */
  dl {
    display: grid;
    grid-template-columns: fit-content(40%) minmax(0, 1fr);
    gap: 4px 16px;
    margin: 0;
  }
  dt {
    color: var(--ink-2);
    text-align: right;
    overflow-wrap: anywhere;
  }
  dd {
    margin: 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-variant-numeric: tabular-nums;
  }
  /* A Run's Path: its facts in --ink-2, the paths and addresses in --mono. */
  .path dd {
    color: var(--ink-2);
    user-select: text;
  }
  .mono {
    font-family: var(--mono);
  }
  .marks {
    display: flex;
    flex-wrap: wrap;
    gap: 2px 12px;
    white-space: normal;
  }
  .marks > span {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .marks > span > span {
    display: inline-flex;
  }
  .waits {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .pending {
    padding-left: 18px;
    color: var(--ink-2);
  }
  .evidence {
    padding: 0 var(--pad) 12px;
  }
  /* Saved output: one step below the panel, outlined by the faintest line. */
  pre {
    margin: 0;
    font: var(--text-small) / 1.5 var(--mono);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    background: var(--surface-input);
    border: 1px solid var(--line-input);
    border-radius: var(--radius-control);
    padding: 6px 8px;
  }
</style>
