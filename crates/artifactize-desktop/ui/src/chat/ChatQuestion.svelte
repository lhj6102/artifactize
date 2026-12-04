<script lang="ts">
  import { message, type ChatBlock, type ChatQuestionAnswer } from "../ipc/client";

  let { question, respond }: {
    question: Extract<ChatBlock, { kind: "question" }>;
    respond: (answers: ChatQuestionAnswer[] | null) => Promise<boolean>;
  } = $props();

  class Draft {
    answers = $state<Record<number, ChatQuestionAnswer>>({});
    busy = $state(false);
    error = $state<string | null>(null);

    choices(index: number, choice: number, checked: boolean, multiple: boolean): void {
      const previous = this.answers[index] ?? { choices: [], text: "" };
      const choices = multiple
        ? checked ? [...previous.choices, choice] : previous.choices.filter((value) => value !== choice)
        : [choice];
      this.answers[index] = { ...previous, choices };
    }

    text(index: number, value: string): void {
      this.answers[index] = { choices: this.answers[index]?.choices ?? [], text: value };
    }

    async send(answers: ChatQuestionAnswer[] | null): Promise<void> {
      if (this.busy) return;
      this.busy = true;
      this.error = null;
      try {
        if (await respond(answers)) this.answers = {};
      } catch (failure) {
        this.error = message(failure);
      } finally {
        this.busy = false;
      }
    }
  }

  const draft = new Draft();
  const answers = $derived(question.fields.map((_, index) => draft.answers[index] ?? { choices: [], text: "" }));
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
    <form onsubmit={(event) => { event.preventDefault(); if (complete) void draft.send(answers); }}>
      {#each question.fields as field, index (index)}
        <fieldset disabled={draft.busy}>
          <legend>{field.question}</legend>
          {#if field.header && field.header !== field.question}<p class="hint">{field.header}</p>{/if}
          {#each field.options as option, choice (choice)}
            <label class="choice">
              <input
                type={field.multiple ? "checkbox" : "radio"}
                name={`${question.questionId}-${index}`}
                checked={draft.answers[index]?.choices.includes(choice) ?? false}
                onchange={(event) => draft.choices(index, choice, event.currentTarget.checked, field.multiple)}
              />
              <span>{option.label}{#if option.description}<small>{option.description}</small>{/if}</span>
            </label>
          {/each}
          {#if field.allowsText}
            <label class="free-text">
              <span>{field.options.length ? "Other answer or note" : "Your answer"}</span>
              <input
                type={field.secret ? "password" : "text"} autocomplete="off" maxlength="4096"
                value={draft.answers[index]?.text ?? ""}
                oninput={(event) => draft.text(index, event.currentTarget.value)}
              />
            </label>
          {/if}
        </fieldset>
      {/each}
      {#if draft.error}<p class="notice" role="alert">{draft.error}</p>{/if}
      <div class="actions">
        <button class="button small" type="button" disabled={draft.busy} onclick={() => void draft.send(null)}>Cancel question</button>
        <button class="button primary small" type="submit" disabled={draft.busy || !complete}>Answer</button>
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
