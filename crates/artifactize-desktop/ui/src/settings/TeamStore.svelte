<script lang="ts">
  // The Team store tab (J-SET-REMOTE, J-SET-REMOTE-STATUS, J-SET-TEAM, J-SET-TEAM-TOKENS, D-SET-6):
  // sections that show only what the store's state can use. Signed out, the share level and
  // Sign in with GitHub, then the code GitHub asks for while a sign-in waits; signed in, the
  // account, the team in use and the share level as facts with the status line, the pushes and
  // Sign out; then the account's teams, the team in use's members and, for its owner, its CI
  // tokens. A new token is shown once, until dismissed; removals and Delete team ask first.
  import { Dialog } from "bits-ui";
  import { getSettingsState } from "./settings-state.svelte";

  const t = getSettingsState().team;

  const pushedToday = $derived(t.status?.state === "configured" ? t.status.pushedToday : 0);
  const signedIn = $derived(t.signedIn);
  const busy = $derived(t.working || t.signingIn !== null);
  const scopesText = (scopes: string[]) => (scopes.includes("publish") ? "look up and publish" : "look up");
  const when = (at: number | null) => (at === null ? "never" : new Date(at).toLocaleString());
  const removing = $derived(t.removal);

  function submit(run: () => Promise<void>) {
    return (event: SubmitEvent) => {
      event.preventDefault();
      void run();
    };
  }
</script>

<section class="store" aria-labelledby="remote-title" aria-busy={t.pending > 0 || t.working}>
  <h2 id="remote-title">Team store</h2>
  {#if t.status?.state === "unconfigured"}
    <p class="muted" role="status" aria-label="Team store">The team store is turned off on this machine.</p>
  {:else if signedIn}
    {@const user = t.user}
    {@const identity = signedIn.identity}
    <dl class="facts" aria-label="Team store">
      {#if identity.kind === "user"}
        <dt>GitHub account</dt>
        <dd>{identity.user.login}</dd>
      {:else}
        <dt>CI token</dt>
        <dd>{identity.name} ({scopesText(identity.scopes)})</dd>
      {/if}
      <dt>Team</dt>
      <dd data-testid="remote-team">{signedIn.selectedTeam?.name ?? "None"}</dd>
      <dt>Share level</dt>
      <dd>{t.status?.state === "configured" ? t.status.share : ""}</dd>
      <dt>Status</dt>
      <!-- One line in its tone: signed in, or what a push or a check said. -->
      {#if t.error}
        <dd class="status-line error" role="alert">{t.error}</dd>
      {:else if t.notice}
        <dd class="status-line notice" role="status">{t.notice.text}{#if !t.notice.dryRun} · <span data-testid="remote-pushed">{pushedToday} pushed today</span>{/if}</dd>
      {:else}
        <dd class="status-line notice">Signed in · <span data-testid="remote-principal">{user ? user.user.login : signedIn.principal}</span> · {signedIn.selectedTeam?.name ?? "no team in use"} · <span data-testid="remote-pushed">{pushedToday} pushed today</span></dd>
      {/if}
    </dl>
    <div class="row">
      <button class="button" disabled={busy} onclick={() => void t.load()}>Check status</button>
      <button class="button" disabled={busy || !signedIn.selectedTeam} onclick={() => void t.push(true)}>Push (dry run)</button>
      <button class="button" disabled={busy || !signedIn.selectedTeam} onclick={() => void t.push(false)}>Push results</button>
      <span class="spacer"></span>
      <button class="button" disabled={busy} onclick={() => void t.signOut()}>Sign out</button>
    </div>
  {:else if t.signingIn}
    {@const prompt = t.signingIn}
    <dl class="facts" aria-label="GitHub sign-in">
      <dt>Code</dt>
      <dd><code class="code" data-testid="remote-code">{prompt.userCode}</code></dd>
      <dt>Enter it at</dt>
      <dd class="link" data-testid="remote-link">{prompt.verificationUri}</dd>
      <dt>Status</dt>
      {#if t.error}
        <dd class="status-line error" role="alert">{t.error}</dd>
      {:else}
        <dd class="status-line muted" role="status">Waiting for GitHub…</dd>
      {/if}
    </dl>
    <div class="row">
      <button class="button" onclick={() => void t.reopen()}>Open the page again</button>
      <button class="button" onclick={() => void t.cancelSignIn()}>Cancel sign-in</button>
    </div>
  {:else}
    {@const connection = t.connection}
    <div class="login">
      <span class="label">Share level</span>
      <div class="row" role="radiogroup" aria-label="Share level">
        <label><input type="radio" name="share" value="summary" bind:group={t.share} /> summary</label>
        <label><input type="radio" name="share" value="full" bind:group={t.share} /> full</label>
      </div>
    </div>
    <div class="row">
      <button class="button primary" disabled={busy} onclick={() => void t.signIn()}>Sign in with GitHub</button>
      <button class="button" disabled={busy} onclick={() => void t.load()}>Check status</button>
    </div>
    {#if t.error}
      <p class="status-line error" role="alert" aria-label="Team store">{t.error}</p>
    {:else if t.status?.state === "configured" && (connection?.state === "refused" || connection?.state === "unreachable")}
      <p class="status-line error" aria-label="Team store"><span data-testid="remote-status">{t.status.url}</span> · {connection.state === "unreachable" ? "unreachable" : "not signed in"}: {connection.error}</p>
    {:else}
      <p class="muted" role="status" aria-label="Team store">Signed out</p>
    {/if}
  {/if}
</section>

{#if t.user}
  <section class="store" aria-labelledby="teams-title" aria-busy={t.working}>
    <h2 id="teams-title">Teams</h2>
    {#if t.teams.length === 0}
      <p class="muted">No teams yet: create one, or join one with an invite code.</p>
    {:else}
      <ul class="rows" aria-label="Teams">
        {#each t.teams as team (team.id)}
          {@const inUse = signedIn?.selectedTeam?.id === team.id}
          <li data-team={team.name}>
            <span class="name">{team.name}</span>
            <span class="muted">{team.role}</span>
            {#if inUse}
              <span class="in-use">In use</span>
            {:else}
              <button class="button" type="button" disabled={busy} onclick={() => void t.useTeam(team.id)}>Use</button>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
    <form class="inline" onsubmit={submit(() => t.createTeam())} aria-label="Create team">
      <label for="team-name">Team name</label>
      <input id="team-name" class="input" bind:value={t.teamName} autocomplete="off" spellcheck="false" />
      <button class="button" type="submit" disabled={busy || !t.teamName.trim()}>Create team</button>
    </form>
    <form class="inline" onsubmit={submit(() => t.joinTeam())} aria-label="Join team">
      <label for="team-code">Invite code</label>
      <input id="team-code" class="input" bind:value={t.joinCode} autocomplete="off" spellcheck="false" />
      <button class="button" type="submit" disabled={busy || !t.joinCode.trim()}>Join team</button>
    </form>
  </section>
{/if}

{#if t.user && t.team}
  {@const team = t.team}
  {@const me = t.user.user.id}
  <section class="store" aria-labelledby="members-title" aria-busy={t.working}>
    <h2 id="members-title">Members of {team.name}</h2>
    <ul class="rows" aria-label="Members">
      {#each t.members ?? [] as member (member.id)}
        <li data-member={member.login}>
          <span class="name">{member.login}{#if member.id === me}<span class="muted"> (you)</span>{/if}</span>
          <span class="muted">{member.role}</span>
          {#if t.owner}
            {#if member.role === "owner"}
              <button class="button" type="button" disabled={busy || (member.id === me && t.lastOwner)} onclick={() => void t.setRole(member.login, "member")}>Make member</button>
            {:else}
              <button class="button" type="button" disabled={busy} onclick={() => void t.setRole(member.login, "owner")}>Make owner</button>
            {/if}
            {#if member.id !== me}
              <button class="button" type="button" disabled={busy} onclick={() => (t.removal = { kind: "member", name: member.login, purge: false })}>Remove…</button>
            {/if}
          {/if}
        </li>
      {/each}
    </ul>
    {#if t.lastOwner}
      <p class="muted" data-testid="last-owner">You are this team's only owner: make another member an owner before you leave or stop being one.</p>
    {/if}
    {#if t.invite}
      <dl class="facts" aria-label="Invite">
        <dt>Invite code</dt>
        <dd><code class="code" data-testid="invite-code">{t.invite.code}</code></dd>
        <dt>Usable</dt>
        <dd>once, until {when(t.invite.expiresAt)}</dd>
      </dl>
    {/if}
    <div class="row">
      {#if t.owner}
        <button class="button" type="button" disabled={busy} onclick={() => void t.createInvite()}>Invite</button>
      {/if}
      <button class="button" type="button" disabled={busy || t.lastOwner} onclick={() => void t.leave()}>Leave</button>
      <span class="spacer"></span>
      {#if t.owner}
        <button class="button" type="button" disabled={busy} onclick={() => (t.confirmingDelete = true)}>Delete team…</button>
      {/if}
    </div>
  </section>

  {#if t.owner}
    <section class="store" aria-labelledby="tokens-title" aria-busy={t.working}>
      <h2 id="tokens-title">CI tokens</h2>
      {#if (t.tokens ?? []).length === 0}
        <p class="muted">No CI tokens.</p>
      {:else}
        <ul class="rows" aria-label="CI tokens">
          {#each t.tokens ?? [] as token (token.name)}
            <li data-token={token.name}>
              <span class="name">{token.name}</span>
              <span class="muted">{scopesText(token.scopes)}</span>
              <span class="muted">created {when(token.createdAt)} · last used {when(token.lastUsedAt)}</span>
              <button class="button" type="button" disabled={busy} onclick={() => (t.removal = { kind: "token", name: token.name, purge: false })}>Revoke…</button>
            </li>
          {/each}
        </ul>
      {/if}
      {#if t.issued}
        <dl class="facts" aria-label="New CI token">
          <dt>{t.issued.name}</dt>
          <dd><code class="code" data-testid="issued-token">{t.issued.token}</code></dd>
          <dt>Shown once</dt>
          <dd>Copy it into your CI as <code>ARTIFACTIZE_REMOTE_TOKEN</code> now; it is not shown again.</dd>
        </dl>
        <div class="row"><button class="button" type="button" onclick={() => t.dismissIssued()}>Dismiss</button></div>
      {/if}
      <form class="inline" onsubmit={submit(() => t.addToken())} aria-label="Add token">
        <label for="token-name">Token name</label>
        <input id="token-name" class="input" bind:value={t.tokenName} autocomplete="off" spellcheck="false" />
        <label class="check"><input type="checkbox" bind:checked={t.tokenPublish} /> may publish</label>
        <button class="button" type="submit" disabled={busy || !t.tokenName.trim()}>Add token</button>
      </form>
      <p class="muted">A CI token never publishes a Human sign-off.</p>
    </section>
  {/if}
{/if}

<!-- Delete team: a deletion that cannot be undone, said once (J-SET-TEAM). -->
<Dialog.Root
  open={t.confirmingDelete}
  onOpenChange={(open) => {
    if (!open && !t.working) t.confirmingDelete = false;
  }}
>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog">
      <Dialog.Title class="dialog-title">Delete team</Dialog.Title>
      <form class="dialog-layout" onsubmit={submit(() => t.deleteTeam())}>
        <div class="dialog-body">
          <p class="removed-name">{t.team?.name}</p>
          <p>Its members, invites, CI tokens and every result in its store are deleted.</p>
        </div>
        <div class="dialog-actions">
          <Dialog.Close class="button" disabled={t.working} aria-keyshortcuts="Escape">Cancel</Dialog.Close>
          <button class="button primary" type="submit" aria-keyshortcuts="Enter" disabled={t.working}>Delete team</button>
        </div>
      </form>
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<!-- Remove a member or revoke a CI token, choosing whether what it published goes too. -->
<Dialog.Root
  open={removing !== null}
  onOpenChange={(open) => {
    if (!open && !t.working) t.removal = null;
  }}
>
  <Dialog.Portal>
    <Dialog.Overlay class="overlay" />
    <Dialog.Content class="dialog">
      <Dialog.Title class="dialog-title">{removing?.kind === "token" ? "Revoke CI token" : "Remove member"}</Dialog.Title>
      {#if removing}
        <form class="dialog-layout" onsubmit={submit(() => t.confirmRemoval())}>
          <div class="dialog-body">
            <p class="removed-name">{removing.name}</p>
            <label class="check">
              <input
                type="checkbox"
                checked={removing.purge}
                onchange={(event) => (t.removal = { ...removing, purge: event.currentTarget.checked })}
              />
              Also delete the results {removing.kind === "token" ? "it" : "they"} published
            </label>
          </div>
          <div class="dialog-actions">
            <Dialog.Close class="button" disabled={t.working} aria-keyshortcuts="Escape">Cancel</Dialog.Close>
            <button class="button primary" type="submit" aria-keyshortcuts="Enter" disabled={t.working}>{removing.kind === "token" ? "Revoke" : "Remove"}</button>
          </div>
        </form>
      {/if}
    </Dialog.Content>
  </Dialog.Portal>
</Dialog.Root>

<style>
  /* Sections of at most 640px that show only what their state can use (D-SET-6). */
  .store {
    max-width: 640px;
  }
  .status-line {
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .spacer {
    flex: 1;
  }
  .label {
    color: var(--label);
  }
  /* A code or token to copy: selectable text in the mono face. */
  .code {
    font-family: var(--mono);
    user-select: text;
  }
  .link {
    user-select: text;
    overflow-wrap: anywhere;
  }
  .rows {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  /* One --row row per team, member or token: its name, its role or scopes, then its actions. */
  .rows li {
    display: grid;
    grid-template-columns: minmax(0, 1fr) max-content max-content max-content;
    align-items: center;
    gap: 8px;
    min-height: var(--row);
  }
  .name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .in-use {
    color: var(--ink-2);
  }
  .inline {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 8px;
  }
  .inline .input {
    flex: 1;
    min-width: 0;
  }
  .check {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
</style>
