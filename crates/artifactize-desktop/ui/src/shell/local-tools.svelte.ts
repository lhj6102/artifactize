import type { BranchKey, ToolView, ViewerLaunch } from "../ipc/client";
import type { Review } from "../review/review.svelte";
import { GraphWorkspace } from "../monitor/graph-workspace.svelte";

/** A launch in a browser always goes through the same preview, including a viewer opened by
 * an Artifact reference. Only an explicit click in this preview reaches the shared review job. */
export class LocalTools {
  preview = $state.raw<{ review: Review; tool: ToolView } | null>(null);
  graph = $state.raw<{ branchKey: BranchKey; workspace: GraphWorkspace } | null>(null);
  blockedViewer = $state.raw<ViewerLaunch | null>(null);
  readonly showing = $derived(!!(this.preview || this.graph || this.blockedViewer));

  /** A refresh can replace the tools during confirmation. Never run a different operation. */
  readonly index = $derived.by(() => {
    if (!this.preview) return -1;
    const { review, tool } = this.preview;
    if (!review.owned || review.busy || tool.error !== null) return -1;
    return review.view?.tools.findIndex((current) => current.name === tool.name && current.kind === tool.kind
      && current.action === tool.action && current.error === null) ?? -1;
  });

  async confirm() {
    const index = this.index;
    if (!this.preview || index < 0) return;
    const { review, tool } = this.preview;
    this.preview = null;
    // Reserve a tab in the click, before awaiting the runtime. Do not navigate it to the
    // session until viewer_window accepts the handoff. A blocked popup gets an ordinary link.
    const tab = tool.kind === "viewer" ? window.open("about:blank", "_blank") : null;
    if (tab) tab.opener = null;
    const notice = await review.run(index);
    if (notice?.viewer && !notice.error) {
      if (tab && !tab.closed) tab.location.replace(new URL(`/?viewer=${notice.viewer.session}`, location.origin).href);
      else this.blockedViewer = notice.viewer;
    } else {
      tab?.close();
      if (notice?.graph && !notice.error) this.graph = { branchKey: notice.graph, workspace: new GraphWorkspace() };
    }
  }
}
