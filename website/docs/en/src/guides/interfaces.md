# Desktop App

If you only need Verify and Review, you can [open them in your browser](../agent-plugin/plugin.md#browser) without installing the app. The desktop app adds Chat, desktop windows and the review overlay.

The desktop app (`artifactize-desktop`) uses the same Verify and Review state as `artifactize` and its MCP server. Runs, review changes, and worktrees update without a reload. The bottom bar stays in place: the brand opens the command palette, **Chat**, **Verify**, and **Review** switch workspaces, and **Settings** opens settings. Switching modes preserves each workspace's selection, scroll position, open panes, and text. The number beside **Review** shows how many Human reviews are pending, regardless of the current filter. The number beside **Chat** shows how many sessions need you: a turn that waits for your answer to a permission or a question, or a turn that ended since you last opened its session. The session you have open in Chat is not counted. A mode you leave keeps up with changes, so Chat shows a turn that ended while you were in Review as soon as you return.

## Opening the app {#open-the-app}

```sh
artifactize-desktop                                       # open Verify with all projects listed
artifactize-desktop --repo PATH                           # open Verify on PATH’s Git branch or project folder (also `monitor --repo PATH`)
artifactize-desktop review [REQUEST_ID] [--reviewer NAME] # open Review on the newest waiting Human review or the given request
artifactize-desktop graph --repo PATH                     # open PATH's Current in Chat's Graph view
artifactize monitor [PATH | --repo PATH | --all]          # CLI shortcut for Verify
artifactize review [REQUEST_ID] [--repo PATH | --all] [--reviewer NAME]  # CLI shortcut for Review
```

`artifactize-desktop` also accepts `--state-dir PATH`, `--all`, `--repo PATH` (mutually exclusive with `--all`), and `--reviewer NAME`.

`graph --repo PATH` opens Chat on the newest session of PATH's branch that can still be worked on, in its **Graph** view. If none can, it opens the newest saved session, which says why. If the branch has no session yet, it opens **New chat** on that branch.

Click the brand or press `Ctrl+K` to open the command palette. Use **Show or hide the Pane** (`Ctrl+B`) to toggle the Pane, or **Open a request by ID** to jump directly to a request. **Keyboard shortcuts** lists the available keys. The palette offers Verify commands only while Verify is open. You can drag the divider to resize a Pane and drag the left edge of **Detail** to adjust its width. If you quit while still holding claims this app took, choose **Stay** or **Release and quit**. The app releases only those claims. If you release a claim and take it again from the CLI, quitting the app leaves the new claim in place. Releasing a claim doesn't discard your draft.

## Chat: work with an agent {#chat}

A Chat session works in its branch's worktree. If you check out a different branch there, switch back or use **Move** to continue from a different checkout. An agent runs over ACP with its own tools; an API provider's model uses Chat's file and command tools. To work with Verify in Chat, use the [Artifactize MCP plugin](#connect-chat-to-verify).

1. Click **New chat** and choose a live branch. Chat suggests the branch's last available target or chooses an available model or agent. You can click **Create** without a target and use **Graph** to view Current. Choose a target in the composer before sending a message. The Pane lists sessions by project, keeping pinned sessions first and ordering each group newest first. Each row shows its branch. The first message gives a session its title, unless its agent names the session itself.
2. Open the selector below the message box to choose a model for the next turn: each ready agent and each API provider set up lists its models, in the order **Settings → Agents** lists them. An agent also lists its mode and its other options, each with the agent's description: values the agent groups appear under the group's name, and an on/off option is a switch. **Manage agents** opens **Settings → Agents**.
3. Write a message and click **Send** or press Enter; Shift+Enter starts a new line. For an agent, you can attach things to the message: **Attach** (the paperclip) picks images (PNG, JPEG, GIF or WebP) and text files when the agent says it reads them, pasting an image attaches it, and **Attach a link** adds a web link. Each attachment waits above your text until you send or remove it. A file is sent with its name and text only, and any saved secret in its text is hidden as it is in your message; a message with an image that contains a saved secret is not sent. An API provider's model takes text only. If **Trust workspace** opens for an ACP agent, check the agent, scope and executable before choosing **Trust and continue**. Replies appear as the agent sends them, even if it sends one only at the end. The conversation shows any images, files or links the agent's message includes. Links never open by themselves. A turn can finish with tool work and no written reply. If the agent refuses or reaches a limit, the conversation says why. Click a tool's line to see what the agent reported about it: a command's output as it runs and its exit code, each diff of an edit, and any images or links. A permission request shows the tool call it is about, such as an edit's diffs; answer it in the conversation. Only an option the agent keeps for later, such as **Always allow**, says that it may be saved in the agent's own settings. Once answered, the card folds to one line with the choice; click it to see the request again. If the agent offers commands, type `/` to list them and choose one to put it in the message box; a command reaches the agent exactly as you typed it. For Claude Code, Codex and pi, the list holds the CLI's commands that Artifactize's built-in support can run, such as `/compact`. For commands that cannot take attachments, send the command and the attachments in separate messages. Type `@` to name a file or folder of the checkout, an Artifact of its Current or one of its recent Runs: the list narrows as you type, and the one you choose waits above your text with the attachments. A file or folder goes to the agent as a link to it. An Artifact or a Run goes as text saying where the Artifact is defined, its status now or the Run's verdict, the evals that fail or wait for a person, and for a Run how many evals reused a result and who signed off, with the Run's `artifactize:run/` link that the MCP plugin reads. When the agent reports how much of its context the session uses, a gauge beside **Send** shows the share, and the session's cost if the agent reports it. Click the gauge to see what this session, today and this project cost, as the agents reported it. **Stop** or Esc in the composer cancels open permission requests and agent questions, and keeps the conversation, including final updates the agent sends while stopping. A Run that Verify already accepted keeps running.
4. Switch the session to **Graph** to see its branch's Current: the worktree's current declarations and what would happen on the next verify, much like `artifactize status`. It starts unchecked: select an Artifact to check its scope, or click **Check all** for the whole worktree (**Cancel check** stops it). **Refresh** rereads the declarations without checking, and Current is where you [read definitions](#read-definitions-in-current). The composer floats over the graph, so you can write to the agent while you look at it.
5. With the MCP plugin connected, ask the agent to verify its work. Each Run the agent starts, reads or cancels shows in the conversation with its ID and status, also in a conversation opened from an agent's own sessions; **Open in Verify** opens that Run in **Verify**. Give pending sign-offs to a person in **Review**.

In the project's Chat Pane, use **Find {agent} chats** to find recent conversations in that worktree and **Refresh agent chats** to check again. Open a conversation to see its saved history, including the images its messages carried, and continue with the same agent. Chat tells you if only part of the history could be shown.

### Review what a turn changed {#review-changes}

When an agent's turn ends after it reported editing files, the turn ends with one line such as **Changed 2 files +3 −1**. Click it to open **Changes** in a floating panel on the right of the conversation. **This turn** and **This session** switch between that turn's edits and every edit in the session, each file with the lines added and removed. Changes shows only the edits the agent reported; a file a command changed is not listed. At the top, **Would run** checks the branch's Current, as **Check all** does, and lists the evals the next verify would run again, so a change a command made shows there too. **Check again** checks once more. Click a line of an edit to comment on it: **Add to message** puts your comment, with the file and the line, into the message box, and you send it as any message.

### Commit with evidence {#commit-with-evidence}

In an agent's session, choose **Commit with evidence…** from **Chat actions** (the more icon on the session's row or among the tools at the top). The dialog shows the branch's latest Run as the commit will cite it: its ID and verdict, how many evals reused a result, each Human sign-off with who gave it, and each sign-off still waiting. If that Run is not GREEN, or the branch has no Run yet, the dialog says so, and its buttons read **Commit anyway** and **Open pull request anyway**; you can still go ahead. **Commit** sends the agent a message that asks it to commit the checkout's changes without pushing, and to end the commit message with the Run's evidence as Git trailers, such as `Artifactize-Run: run-4FT2KQ (GREEN)` and `Artifactize-Signed-off: release/signoff by bob (GREEN)`. The message carries the Run as an `@` mention does. **Open pull request** appears only when the checkout has a Git remote; it asks the agent to commit, push the branch and open a pull request with the same evidence. Artifactize runs no Git itself: the agent runs each Git command with its own tools, and its permission cards ask you as its settings say.

### Ask in a side chat {#side-chat}

To ask the agent something without adding it to the conversation, click **Side chat** (the speech-bubble icon) at the top right of the conversation, also while a turn is running. The side chat opens in the same floating panel as **Changes**. It is a separate session with the same agent on the same checkout, and its first message carries a summary of the conversation so far, the same summary Chat hands over when you switch agents. The side chat's answers stay in the side chat. **Quote in chat** under an answer puts it, quoted, into the conversation's message box, and you send it as any message. On a Run reference, **Ask about this Run** opens a new side chat with that Run attached, ready for your question. Opening Side chat again shows the newest side chat; **New side chat** starts another, and an empty one lists the earlier ones. Side chats are not listed in the Pane, and removing a chat removes its side chats. A side chat needs an agent: it is not available for an API provider's model.

### Codex permission modes {#codex-permission-modes}

Choose a mode under Codex in the selector below the message box. The choice applies to later turns.

- **Read-only** asks before editing files or accessing the network.
- **Workspace access** can edit workspace files, but asks before writing outside the workspace or accessing the network.
- **Auto review** has the same sandbox as **Workspace access**, but Codex reviews eligible approval requests automatically, including MCP tool approvals. Chat does not ask you to approve an MCP tool on the reviewer’s behalf: if Codex sends a user-only approval instead, Chat cancels that request.
- **Full access** has unrestricted file and network access and does not ask for approval.

[Codex permission profiles](https://github.com/agentclientprotocol/codex-acp/blob/dc65c0e2fb02d43ab98cb34dbb15c6cbff255c56/docs/permission-profiles.md) that Codex allows in the workspace appear by name once the session opens. By default, the session starts in Codex’s active custom profile if that profile is offered, or in **Auto review** otherwise. Workspace Trust is still required in every mode.

If Codex asks you to approve an MCP tool in a mode with a user reviewer, use the **Permission** card in Chat to allow or deny it. If Codex and Chat both provide an MCP server with the same name, Chat reports the name; rename or remove one of the two servers before trying again.

### Answer an agent’s question

When Codex or Claude asks for input, choose options or type in the **Agent question** card, then select **Answer**. This is separate from a permission request and can happen in Auto review too. Use **Cancel question** to dismiss the question without stopping the turn, or **Stop** to cancel the question and stop the turn.

### Read definitions in Current {#read-definitions-in-current}

Current draws the project as its [`.artf` code](../reference/declarations.md) declares it, laid out automatically. It reads the code and never changes it: change Artifacts, parts and inputs by editing the files, in Chat or anywhere else, and **Refresh** to see the result.

In an Artifact's Detail, **Definition** shows where it is bound (its file and line) and, for an Artifact a macro made, the macro it calls; its **Path** (a missing target is said in red beside it); its **Parts**, each opening that part's Detail; and its **Tools**, the toolsets it composes. Unfold **Source** to read the code that binds it, with its line numbers. For an Artifact a macro made, **Authored** shows the call as written and **Expanded** the declaration it expands to, every parameter filled in, as `artifactize config expand` prints it.

## Chat from the terminal

Use `artifactize-chat`, not `artifactize`, for workspace conversations. For a local source install, install both Chat programs from the repository root:

```sh
cargo install --path crates/artifactize-chat --locked
cargo install --path crates/artifactize-chat-cli --locked
```

Chat starts automatically when needed. Its conversations are separate from Verify state. For direct models, [set up an API provider](../getting-started/install.md#2-connect-ai-backends-optional). To use an agent, install its CLI, sign in with `artifactize-chat login AGENT` (or in the CLI itself), and choose it with `--agent`. For Claude Code, Codex and pi, ACP support is built into Artifactize. Chat needs no separate adapter or Node.js installation for that support. `artifactize-chat doctor` shows the Chat agent catalog and Workspace Trust records; it does not launch an agent.

```sh
artifactize-chat run . "Summarize this project" --detach
artifactize-chat ls
artifactize-chat attach SESSION
artifactize-chat send SESSION "What should I look at next?"
artifactize-chat logs SESSION
```

Replace `SESSION` with the ID printed by `run` or `ls`. Omit `--detach` to follow the first reply. `attach` shows the saved conversation and then follows new activity; `logs` reads without following. While attached, use another terminal to send a follow-up once the current turn ends. Ctrl+C detaches without stopping the turn, even if no clients remain. Use `artifactize-chat stop SESSION` to stop the turn explicitly.

To use Chat on another machine, put `artifactize-chat-daemon` on the remote account's `PATH` and use your normal SSH login:

```sh
artifactize-chat --host ssh://developer@build.example ls
```

Pass the same `--host` to other Chat commands. Workspace paths are on that machine; use absolute paths. Its account supplies the agents, plugins and conversations. See the [Chat CLI reference](../reference/cli-and-mcp.md#chat-cli) for all commands.

### Use Antigravity in Chat

Install Google's Antigravity CLI (`agy` 1.5.1 or newer) on the Chat host and put it on `PATH`. If you already signed in with Google, Chat uses that sign-in. Otherwise, run `artifactize-chat login antigravity`, open the Google link and paste the code back in the terminal. Antigravity keeps its own sign-in. Use `artifactize-chat models antigravity` to see its models, `--agent antigravity` to select it, and `artifactize-chat logout antigravity` to sign out. With `agy` 1.6.2 or newer, Agent evals can use the same sign-in: see [Antigravity (experimental)](../concepts/evals.md#antigravity).

### Workspace Trust

Chat asks you to trust an ACP agent's executable for the project before it can run there, and asks again if the executable changes. At the terminal, run `artifactize-chat chat-agent trust check AGENT WORKSPACE`. If it replies with `kind: "trustRequired"`, review the agent, scope and executable, and save the `data` object as `trust.json`. Only if you trust what it shows, run `artifactize-chat chat-agent trust grant WORKSPACE trust.json`, then send the message.

### Connect Chat to Verify

The desktop app configures the [Artifactize MCP server](../reference/cli-and-mcp.md#mcp-stdio-server) for Chat. Use [**Settings → MCP**](#settings) to choose the servers passed to ACP agents, including whether to pass the Artifactize server for each project. Models connected directly to an API provider use tools through Chat rather than an ACP session. To configure the Artifactize server as a Chat plugin at the terminal, add this entry to a JSON array in `chat-plugins.json`, replacing the example path with the absolute path to `artifactize` on the Chat host:

```json
[
  {
    "name": "artifactize",
    "command": "/absolute/path/to/artifactize",
    "args": ["mcp"]
  }
]
```

Apply it with `artifactize-chat plugins --configure chat-plugins.json`. This replaces the Chat account's whole plugin list; keep the entries you still want in the array. `artifactize-chat plugins` shows the saved list. This does not change plugins in Claude Code or Codex.

For Pi, use an up-to-date release with its built-in MCP extension enabled. Chat reports if it can't make the plugins available and doesn't change Pi's configuration.

Ask the agent to verify your work. An MCP host that supports Tasks gets a Task; other hosts get an ordinary result. A completed Task does not mean the Run passed. Keep the Run ID and use Verify or `artifactize run show RUN_ID` to inspect the result where the Run was submitted. Ending the conversation or cancelling an MCP Task does not cancel the Run. If the Run reaches `YELLOW`, complete the pending sign-offs in **Review**, not in Chat.

## Verify: branches and timelines {#pane}

- **Search**: text matches projects and branches. Use `repo:` or `branch:` to match just one of those fields, and `sort:recent` (the default) or `sort:name` to order the list. The field suggests keys and values as you type.
- **Branches**: Verify lists live branches and non-Git folders for projects with saved Runs, plus the project you open with `--repo`. Click a branch to expand it and show its newest Run. Its chevron expands or folds the timeline without opening a Run. The timeline lists Runs only: the active Run first, followed by saved Runs newest first; **Older runs** loads more. A branch without Runs says so and offers **Open in Chat**, which opens the branch's newest Chat session that can be worked on in **Graph** view to show Current (if none can, the newest saved session, which says why), or **New chat** on that branch if it has no session yet (create a session and switch to **Graph** to see Current). Star a branch to pin it above unstarred branches.

## Verify: Run and Detail {#current}

- **Run**: see the selected Run's graph of its Artifacts and their verdicts. **Run details** shows the outcome and which evals failed or are waiting. Under **Provenance**, see what started the Run: the CLI, an MCP client, or a Chat session. If Chat started the Run, click **Chat · {session title}** in Verify's header to go to that Run's reference in the session. The separate **Open in Chat** button opens the branch's newest Chat session that can be worked on in **Graph** view to show Current (if none can, the newest saved session, which says why), or **New chat** on that branch if it has no session yet.
- **Graph and Detail**: use **Find** to jump to an Artifact, eval, or starred favorite. Drag the background to pan, scroll to zoom, and use **Fit View** to bring the graph into view. The **Navigator** appears when part of the graph is off-screen. A call of a [shared evaluation graph](shared-graphs.md) is a box that shows its inputs and outputs; **Expand** shows the rest. Click a node to open **Detail** in a floating panel over the right side of the graph. Click an eval to see its summary and any Agent transcript or Runtime log. The Artifact's own tab shows its evals, neighbors, and Human tools. You can run those tools in the current worktree without claiming a review.
- **Code**: switch a Run from **Graph** to **Code** to read the `.artf` files it read, as they were when it ran, even after they change. Pick a file in the explorer on the left; each folder and file shows the worst verdict and the tally of the evals declared in it. Above every `artf` and `eval` line is that Run's verdict for it. Click a line to open the same **Detail** its node opens. **Find** works here too, and what you open stays open when you switch back to **Graph**.
- **Human review links**: from a Run's Artifact Detail, use **Claim to review** or **Release claim** for its waiting Human eval, or **Open in Review** for the full review. It's the same claim and draft in both places.

## Review: find and complete a Human review {#review}

Start with the default `type:human waiting` filter in **Review** to find pending Human reviews. Edit the query to find other requests. All terms must match: use `type:human` or `type:agent` to filter by eval kind, `repo:` or `branch:` to search just the project or branch name, or free text to search evals, projects, and branches. The filter suggests keys and values as you type. Reviews are grouped by project, newest first, with one line per request.

A reference opens the exact request without changing the filter, even if your filter doesn't list it. For example, **Open in Review** can open a review from another project without clearing a `repo:` filter. When you open a review from Verify via **Open in Review**, the review header starts with **Verify · {Run} › {Artifact}** to return to that Run and eval. Reviews opened from the list, launch, or by ID don't show that back link, though every review header has **Open in Verify** to jump to its Run and eval. If the request shares another request's sign-off, both its ID and its Verify link stay the same when you claim or reload it.

1. Click **Claim to review**. Read the instruction, then use the **Tools** directly under it to inspect the Artifacts. Each tool execution appears as its own row below the request; click a row to expand or collapse that execution's output. Viewer tools open an [Artifact Viewer](viewer-plugins.md) window, where **Point** adds a place to the review's **Points**.
2. Write each thing the Artifact must change as an issue: type it in the issues box at the bottom and press Enter (Shift+Enter starts a new line) or click **Add issue**; **Insert** on a point inserts its text into the issue field at the caret. Added issues appear above the box, where you can edit or remove them. In the decision bar below the box, choose **GREEN** or **RED**: **GREEN** approves the Artifact as it stands and takes no issues, and **RED** requires at least one. Click **Submit** (any text still typed in the issues box must be added first); Submit says why it waits. If the submission is rejected, correct the draft and try again; the draft stays open. Click **Release claim** to give up the claim without submitting.

A review is one column: the instruction, its **Tools**, and a folded **Debug**, followed by tool runs, **Points**, and your added issues, with the issues box and decision bar anchored below. The draft belongs to the review and reviewer. It keeps your points, added issues and chosen verdict. No verdict is selected until you choose one. Reopen a claimed review to see your saved draft, even after restarting the app. Releasing the claim keeps the draft. Submitting saves the chosen verdict with its issues, then clears the draft, points included.

### Review while using a viewer {#review-while-using-a-viewer}

While you hold the active review, a small pet overlay appears at the bottom right when another mode is shown or the main window loses focus. The overlay shares the same draft: it shows **Points** (with **Insert**), your added issues, a compact issue field with **Add** and **Point**, the **GREEN** / **RED** choice, and **Submit**. Click its header link to reopen that review in the main window. The overlay hides when you return to the evaluation space, release the claim, or submit.

Use [**Point**](viewer-plugins.md#point-into-the-active-review) in a supported viewer to add a location to the active review's **Points**, with where and when you pointed. Review and the pet overlay show the same points; remove one in Review if you no longer need it. The overlay's **Point** is available when a viewer that supports it is open for the review's Artifact. Point never submits.

## Settings {#settings}

- **Agents** lists the agents (Claude, Codex, Antigravity and the other built-in ones, Registry installs and custom agents) and the API providers (OpenAI, Anthropic, Gemini API and custom providers), each with whether it is connected and whether it serves Chat and Review. For a built-in agent, signing in to its CLI is all the setup you need. **Sign in** and **Sign out** use the CLI's own commands, and **Check again** reads its status. The setup shows how Chat and Review run (Review with Antigravity is [experimental](../concepts/evals.md#antigravity)) and where you've trusted Chat to use the agent; you can **Revoke** each trust. If you add an agent from the ACP Registry, you still review and approve the pinned installation before anything is installed. A Registry or custom agent that needs a sign-in and can sign itself in over ACP shows **Sign in**: the agent opens its own sign-in and keeps its own login. An API provider takes a key; a key in its environment variable is used first. **List models** lists what each one offers, and for which of Chat and Review. When the app starts with nothing set up, Settings opens here.
- **MCP** lists the MCP servers Chat gives an ACP agent when a session starts. The built-in **Artifactize** server comes first: you can only turn it on or off, for every project or for one project (**Use the default** gives a project the default back). With it off, new Chat sessions there have no Run references, so the agent cannot verify through Artifactize. **Add server** adds your own: a name, its transport (stdio with a command and its arguments, or an HTTP or SSE URL), its environment variables or headers, and the projects it is for. Values of variables and headers are write-only: once saved, only their names are shown, and you can replace or remove them. **Agent** shows which transports an agent says it takes (**Ask again** asks it); one it does not take is unavailable. Each server has a checkbox to turn it on or off, **Edit** and **Remove…**, which asks first. Changes apply from the next session: ACP cannot change the MCP servers of a session that has started. A session that started without the Artifactize server, or without a server its agent does not take, says so at the top of its conversation.
- **Usage** shows, for the last 30 days, what Chat cost by agent, project and day, apart from the tokens Agent evals spent. A Chat cost is only what an agent reported; one that reports no cost shows **—**. Artifactize never estimates a cost, and it shows no plan quotas or rate limits.
- **Review** sets the sign-off idle grace for future Runs.
- **Notifications** turns on system notifications (off by default). While the app is in the background, you are notified when an agent finishes a turn or waits for your answer, with the session's title, and when a scheduled verify ends `RED` or `ERROR`, with its Run ID and branch.
- **Schedules** verifies a branch at the times you choose, for example every weekday at 09:00. **New schedule** asks for the branch (one that Verify lists), the days, the time of day in your system's time zone, and whether to ask an agent to fix a Run that ends `RED` or `ERROR`. Each schedule runs `verify --all` on the branch's checkout as it is then; the Run's comment reads `Scheduled · {rule}`, so you can find it in the branch's timeline in Verify. Each schedule shows when it runs next and its recent history: each Run with its status (click its ID to open it in Verify), times that were missed, and why a Run could not start. **Run now** runs it once at once, and the checkbox turns it on or off. Schedules run only while the app is open: a time that passes while the app is closed, or while the computer sleeps well past it, is shown as **Missed** and does not run later. If you ask an agent to fix a failed Run, the app opens a new Chat session on that branch with the target **New chat** would choose there. It attaches the Run and asks the agent to fix it and verify again. You still approve the agent's permission requests, and Human sign-offs stay with people in **Review**. If the agent is not trusted in that workspace yet, the history says so and no session is left behind.
- **Team store** connects you to the [team review store](team-and-ci.md). Choose a share level, then select **Sign in with GitHub** and enter the displayed code on GitHub. Create or join a team, or choose which team to use. **Check status** refreshes the connection and team details. You can preview which local results would be uploaded or push them to the selected team. Owners can issue invites, manage members and CI tokens, and delete the team here.

The Settings header shows your reviewer name and, except on Microsoft Store installations (which update through the Store), a notice when a newer stable release is available that opens update instructions. Artifactize doesn't download or install updates for you.
