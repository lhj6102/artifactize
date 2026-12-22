import type { BranchKey, Notice, ToolView, ViewerLaunch } from "../ipc/client";
import { GraphWorkspace } from "../monitor/graph-workspace.svelte";

/** What a browser page opens in place of the desktop's windows: a viewer in a tab of its own,
 * a branch's Current over the page. */
export class LocalTools {
  graph = $state.raw<{ branchKey: BranchKey; workspace: GraphWorkspace } | null>(null);
  blockedViewer = $state.raw<ViewerLaunch | null>(null);
  readonly showing = $derived(!!(this.graph || this.blockedViewer));

  /** Run `tool` through `work` and open what it leaves for the page. `workspace` is the
   * worktree it runs in: each viewer tool of a worktree's Artifact has one tab (J-VIEWER). */
  async run(tool: ToolView, workspace: string, work: () => Promise<Notice | undefined>): Promise<void> {
    // Reserve the tab in the click, before awaiting the runtime. Its name finds the one already
    // open, left as it is until viewer_window accepts the handoff. A blocked popup gets an
    // ordinary link.
    const tab = tool.kind === "viewer" && tool.error === null ? window.open("", JSON.stringify([workspace, tool.name])) : null;
    if (tab) tab.opener = null;
    const notice = await work();
    if (notice?.viewer && !notice.error) {
      if (tab && !tab.closed) tab.location.replace(new URL(`/?viewer=${notice.viewer.session}`, location.origin).href);
      else this.blockedViewer = notice.viewer;
      return;
    }
    // A viewer that did not open leaves no empty tab behind; one that was open stays.
    if (tab?.location.href === "about:blank") tab.close();
    if (notice?.graph && !notice.error) this.graph = { branchKey: notice.graph, workspace: new GraphWorkspace() };
  }
}
