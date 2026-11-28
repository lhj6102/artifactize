// Human launch tool, independent of the headless WDIO service and its fixture state. The app
// uses the person's own artifactize state, but a Chat of its own: its Chat state, daemon and
// plugin configuration live in the build folder, so the person's Chat never names this build.
import { prepareApp, workspace } from "../ui/e2e/build.ts";
import { stopChatDaemons } from "../ui/e2e/platform.ts";
import { nativePath, removeTree, runVisible } from "../ui/e2e/portable.ts";

try {
  const { root, app } = await prepareApp();
  try {
    console.log(`Launching the desktop app on ${workspace} with your own artifactize state and a Chat of its own`);
    process.exitCode = await runVisible(app, ["--repo", workspace, "--chat-state-dir", nativePath(root, "chat")], process.env, workspace);
  } finally {
    // The daemon outlives the window by design; this build's own stops with it.
    await stopChatDaemons(root);
    removeTree(root);
    console.log(`App closed; stopped its Chat and removed ${root}`);
  }
} catch (error) {
  console.error(error instanceof Error ? error.message : error);
  process.exitCode = 1;
}
