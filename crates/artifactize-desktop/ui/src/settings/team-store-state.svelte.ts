// The Team store tab's facts (J-SET-REMOTE, J-SET-REMOTE-STATUS, J-SET-TEAM, J-SET-TEAM-TOKENS):
// the library's store status (the GitHub account or CI token, its teams and the team in use),
// a GitHub sign-in under way, the team in use's members and CI tokens, and what the last action
// said. Every change is a library command; the status and the team are read again after it. A
// new CI token stays here only until it is dismissed.
import {
  call,
  message,
  type Commands,
  type Pushed,
  type RemoteCiToken,
  type RemoteInvite,
  type RemoteIssuedToken,
  type RemoteLoginPrompt,
  type RemoteMember,
  type RemoteRole,
  type RemoteScope,
  type RemoteStatus,
  type RemoteTeam,
  type Share,
} from "../ipc/client";

/** The store's connection, when the store is on. */
const connectionOf = (status: RemoteStatus | null) => (status?.state === "configured" ? status.connection : null);

/** The signed-in principal's name, when the store named one. */
export const principalOf = (status: RemoteStatus | null) => {
  const connection = connectionOf(status);
  return connection?.state === "signedIn" ? connection.principal : null;
};

/** A removal or revocation waiting for its confirmation, with whether what it published goes too. */
export type Removal = { kind: "member" | "token"; name: string; purge: boolean };

export class TeamStoreState {
  /** The store's status as the library last read it; replaced whole. */
  status = $state.raw<RemoteStatus | null>(null);
  /** What the last read or action said went wrong; shown in red on the status line. */
  error = $state<string | null>(null);
  /** A push's or dry run's result, holding the status line until the status is read again. */
  notice = $state.raw<{ text: string; dryRun: boolean } | null>(null);
  /** Outstanding store reads or changes, for the section's accessible busy state. */
  pending = $state(0);
  /** A sign-in, sign-out, push or team change runs: the tab's buttons wait. */
  working = $state(false);
  /** The share level to sign in with. */
  share = $state<Share>("summary");
  /** The GitHub sign-in under way: the code to enter and the page to enter it on. */
  signingIn = $state.raw<RemoteLoginPrompt | null>(null);
  /** The team in use's members, read with it. */
  members = $state.raw<RemoteMember[] | null>(null);
  /** The team in use's CI tokens, read for an owner. */
  tokens = $state.raw<RemoteCiToken[] | null>(null);
  /** The last invite this tab created, shown until another team is used. */
  invite = $state.raw<RemoteInvite | null>(null);
  /** A new CI token, shown once until dismissed. */
  issued = $state.raw<RemoteIssuedToken | null>(null);
  /** Typed names and codes, each cleared once its action succeeds. */
  teamName = $state("");
  joinCode = $state("");
  tokenName = $state("");
  tokenPublish = $state(false);
  /** Delete team asks first. */
  confirmingDelete = $state(false);
  removal = $state.raw<Removal | null>(null);

  readonly #commands: Commands;
  /** Numbers the status reads: only the newest answer is shown, so a slow read never shows the
   * store signed in after a sign-out. */
  #reads = 0;
  /** Numbers team reads separately: a push refreshes status without reloading the team. */
  #teamReads = 0;

  constructor(commands: Commands) {
    this.#commands = commands;
  }

  get connection() {
    return connectionOf(this.status);
  }
  get signedIn() {
    const connection = this.connection;
    return connection?.state === "signedIn" ? connection : null;
  }
  /** The signed-in GitHub account and its teams; null for a CI token. */
  get user() {
    const identity = this.signedIn?.identity;
    return identity?.kind === "user" ? identity : null;
  }
  get teams(): RemoteTeam[] {
    return this.user?.teams ?? [];
  }
  /** The team in use, with this account's role in it. */
  get team(): RemoteTeam | null {
    const selected = this.signedIn?.selectedTeam;
    return selected ? (this.teams.find((team) => team.id === selected.id) ?? null) : null;
  }
  get owner() {
    return this.team?.role === "owner";
  }
  /** This account is its team's only owner: it can neither leave nor stop being one. */
  get lastOwner() {
    const me = this.user?.user.id;
    const owners = (this.members ?? []).filter((member) => member.role === "owner");
    return this.owner && owners.length === 1 && owners[0]?.id === me;
  }

  async #read(run: () => Promise<RemoteStatus>, withTeam = false) {
    const mine = ++this.#reads;
    this.pending += 1;
    this.error = null;
    try {
      const status = await run();
      if (mine !== this.#reads) return;
      this.status = status;
      if (withTeam) await this.#loadTeam();
    } catch (failure) {
      if (mine === this.#reads) this.error = message(failure);
    } finally {
      this.pending -= 1;
    }
  }

  /** Read the status again, then the team in use; a push's result gives way to it. */
  async load() {
    this.notice = null;
    await this.#read(() => call(this.#commands.remoteStatus()), true);
  }

  /** The team in use's members and, for an owner, its CI tokens. */
  async #loadTeam() {
    const read = ++this.#teamReads;
    const team = this.team;
    if (!team) {
      this.members = null;
      this.tokens = null;
      return;
    }
    const current = () => read === this.#teamReads && this.team?.id === team.id;
    this.pending += 1;
    try {
      const [members, tokens] = await Promise.all([
        call(this.#commands.remoteTeamMembers()),
        team.role === "owner" ? call(this.#commands.remoteTokenList()) : Promise.resolve(null),
      ]);
      if (!current()) return;
      this.members = members;
      this.tokens = tokens;
    } catch (failure) {
      if (current()) this.error = message(failure);
    } finally {
      this.pending -= 1;
    }
  }

  /** Run one change with the buttons waiting; true when it succeeded. */
  async #change(run: () => Promise<unknown>): Promise<boolean> {
    this.notice = null;
    this.error = null;
    this.working = true;
    this.pending += 1;
    try {
      await run();
      return true;
    } catch (failure) {
      this.error = message(failure);
      return false;
    } finally {
      this.pending -= 1;
      this.working = false;
    }
  }

  /** Start a GitHub sign-in: show the code, open GitHub's device page, and wait for GitHub. */
  async signIn() {
    this.notice = null;
    this.error = null;
    this.working = true;
    let prompt: RemoteLoginPrompt;
    try {
      prompt = await call(this.#commands.remoteLoginStart(this.share));
    } catch (failure) {
      this.error = message(failure);
      this.working = false;
      return;
    }
    this.signingIn = prompt;
    const current = () => this.signingIn?.signIn === prompt.signIn;
    // The page failing to open leaves the code and its link usable by hand.
    void call(this.#commands.remoteLoginOpen(prompt.signIn)).catch((failure: unknown) => {
      if (current()) this.error = message(failure);
    });
    try {
      for (;;) {
        const answer = await call(this.#commands.remoteLoginPoll(prompt.signIn));
        if (!current()) return;
        if (answer.kind === "signedIn") {
          this.#reads += 1;
          this.status = answer.status;
          this.error = null;
          break;
        }
      }
    } catch (failure) {
      if (current()) this.error = message(failure);
    } finally {
      if (current()) {
        this.signingIn = null;
        this.working = false;
      }
    }
    await this.#loadTeam();
  }

  /** Open GitHub's device page again; the code stays usable if it does not open. */
  async reopen() {
    const prompt = this.signingIn;
    if (!prompt) return;
    try {
      await call(this.#commands.remoteLoginOpen(prompt.signIn));
    } catch (failure) {
      if (this.signingIn?.signIn === prompt.signIn) this.error = message(failure);
    }
  }

  async cancelSignIn() {
    const prompt = this.signingIn;
    if (!prompt) return;
    this.signingIn = null;
    this.working = false;
    await this.#commands.remoteLoginCancel(prompt.signIn);
  }

  async signOut() {
    this.notice = null;
    this.working = true;
    // A read for the old session may fail while the library revokes it.
    this.#teamReads += 1;
    await this.#read(() => call(this.#commands.remoteLogout()));
    this.members = null;
    this.tokens = null;
    this.invite = null;
    this.issued = null;
    this.working = false;
  }

  async push(dryRun: boolean) {
    this.error = null;
    this.working = true;
    try {
      const report: Pushed = await call(this.#commands.remotePush(dryRun));
      this.notice = { dryRun, text: `${dryRun ? "Would push" : "Pushed"} ${report.pushed}, already in the store ${report.existing}, skipped ${report.skipped}.` };
      // What was pushed today counts this push from now on; its result stays the status line.
      if (!dryRun) await this.#read(() => call(this.#commands.remoteStatus()));
    } catch (failure) {
      this.error = message(failure);
    } finally {
      this.working = false;
    }
  }

  /** After a change of the teams: the status (teams and the team in use), then that team. */
  async #teamChanged() {
    this.invite = null;
    this.removal = null;
    this.confirmingDelete = false;
    await this.#read(() => call(this.#commands.remoteStatus()), true);
  }

  async useTeam(id: string) {
    if (await this.#change(() => call(this.#commands.remoteTeamUse(id)))) await this.#teamChanged();
  }

  async createTeam() {
    const name = this.teamName.trim();
    if (await this.#change(() => call(this.#commands.remoteTeamCreate(name)))) {
      this.teamName = "";
      await this.#teamChanged();
    }
  }

  async joinTeam() {
    const code = this.joinCode.trim();
    if (await this.#change(() => call(this.#commands.remoteTeamJoin(code)))) {
      this.joinCode = "";
      await this.#teamChanged();
    }
  }

  async deleteTeam() {
    const team = this.team;
    if (!team) return;
    if (await this.#change(() => call(this.#commands.remoteTeamDelete(team.id)))) await this.#teamChanged();
  }

  async createInvite() {
    await this.#change(async () => {
      this.invite = await call(this.#commands.remoteTeamInvite());
    });
  }

  async setRole(login: string, role: RemoteRole) {
    if (await this.#change(() => call(this.#commands.remoteTeamRole(login, role)))) await this.#teamChanged();
  }

  async leave() {
    if (await this.#change(() => call(this.#commands.remoteTeamLeave()))) await this.#teamChanged();
  }

  /** Remove the member or revoke the token waiting for confirmation. */
  async confirmRemoval() {
    const removal = this.removal;
    if (!removal) return;
    const done = await this.#change(() =>
      call(removal.kind === "member" ? this.#commands.remoteTeamRemove(removal.name, removal.purge) : this.#commands.remoteTokenRevoke(removal.name, removal.purge)),
    );
    if (done) {
      this.removal = null;
      await this.#loadTeam();
    }
  }

  async addToken() {
    const name = this.tokenName.trim();
    const scopes: RemoteScope[] = this.tokenPublish ? ["read", "publish"] : ["read"];
    const done = await this.#change(async () => {
      this.issued = await call(this.#commands.remoteTokenAdd(name, scopes));
    });
    if (done) {
      this.tokenName = "";
      this.tokenPublish = false;
      await this.#loadTeam();
    }
  }

  dismissIssued() {
    this.issued = null;
  }
}
