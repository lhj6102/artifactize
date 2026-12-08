import { worker } from "../src/index.js";
import type { Env } from "../src/http.js";

// Test build only: pass a clock through the request so concurrent clients can share
// the emulated store without changing the production HTTP interface.
const fixture: ExportedHandler<Env> = {
  fetch(request, env, context) {
    const at = Number(request.headers.get("x-test-clock"));
    return worker(() => at).fetch!(request, env, context);
  },
  scheduled: worker().scheduled,
};

export default fixture;
