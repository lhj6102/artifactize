<script lang="ts">
  import type { ChatBlock } from "../ipc/client";
  import { getAppState } from "../shell/app.svelte";

  let { question, sessionId }: {
    question: Extract<ChatBlock, { kind: "question" }>;
    sessionId: string;
  } = $props();

  const { chat } = getAppState();
  const draft = $derived(chat.questionDraft(question.questionId));
  const answers = $derived(question.fields.map((_, index) => draft?.answers[index] ?? { choices: [], text: "" }));
  const complete = $derived(answers.every((answer) => answer.choices.length > 0 || answer.text.trim() !== ""));
</script>

<div class="question" role="region" aria-label="Agent question">
  <div class="heading">
    <strong>Agent question</strong>
    <span role="status" class:waiting={question.status === "pending"}>
      {question.status === "pending" ? "Waiting for your answer" : question.status === "answered" ? "Answered" : "Cancelled"}
    </span>
  </div>
  {#if question.status === "pending"}
    <form onsubmit={(event) => { event.preventDefault(); if (complete) void chat.respondQuestion(sessionId, question.questionId, answers); }}>
      {#each question.fields as field, index (index)}
        <fieldset disabled={draft?.busy}>
          <legend>{field.question}</legend>
          {#if field.header && field.header !== field.question}<p class="hint">{field.header}</p>{/if}
          {#each field.options as option, choice (choice)}
            <label class="choice">
              <input
                type={field.multiple ? "checkbox" : "radio"}
                name={`${question.questionId}-${index}`}
                checked={draft?.answers[index]?.choices.includes(choice) ?? false}
                onchange={(event) => chat.chooseQuestion(question.questionId, index, choice, event.currentTarget.checked, field.multiple)}
              />
              <span>{option.label}{#if option.description}<small>{option.description}</small>{/if}</span>
            </label>
          {/each}
          {#if field.allowsText}
            <label class="free-text">
              <span>{field.options.length ? "Other answer or note" : "Your answer"}</span>
              <input
                type={field.secret ? "password" : "text"} autocomplete="off" maxlength="4096"
                value={draft?.answers[index]?.text ?? ""}
                oninput={(event) => chat.typeQuestion(question.questionId, index, event.currentTarget.value)}
              />
            </label>
          {/if}
        </fieldset>
      {/each}
      {#if draft?.error}<p class="notice" role="alert">{draft?.error}</p>{/if}
      <div class="actions">
        <button class="button small" type="button" disabled={draft?.busy} onclick={() => void chat.respondQuestion(sessionId, question.questionId, null)}>Cancel question</button>
        <button class="button primary small" type="submit" disabled={draft?.busy || !complete}>Answer</button>
      </div>
    </form>
  {:else}
    {#each question.fields as field, index (index)}
      <p>{field.question}</p>
    {/each}
  {/if}
</div>

<style>
  .question {
    display: grid;
    gap: 6px;
    overflow-wrap: anywhere;
    padding: 8px 10px;
    border: 1px solid var(--line-panel);
    border-radius: var(--radius-control);
    background: var(--surface-panel);
    font-size: var(--text-small);
  }
  .heading, .actions { display: flex; flex-wrap: wrap; justify-content: space-between; gap: 6px; }
  .heading span, .hint, small { color: var(--ink-2); }
  .heading .waiting { color: var(--yellow); }
  form, fieldset, .free-text { display: grid; gap: 6px; }
  fieldset { border: 0; margin: 0; padding: 2px 0 6px; min-width: 0; }
  legend { padding: 0; font-weight: 600; }
  p { margin: 0; }
  .choice { display: flex; align-items: flex-start; gap: 6px; }
  small { display: block; }
  .free-text input { width: 100%; min-width: 0; }
  .actions { justify-content: flex-end; }
  .notice { color: var(--red); }
</style>
