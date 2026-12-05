// A fixture implementation of the Pi extension host API. Import and run the
// staged extension as JavaScript; don't interpret text or reach into its bindings.
import { pathToFileURL } from 'node:url';

const [, , extension, mcp] = process.argv;
const servers = new Map();
const handlers = new Map();
const notifications = [];
const available = mcp === 'available';
const pi = {
  on(event, callback) {
    const callbacks = handlers.get(event) ?? [];
    callbacks.push(callback);
    handlers.set(event, callbacks);
  },
  getCommands() {
    return available ? [{ name: 'mcp', sourceInfo: { path: 'builtin:mcp' } }] : [];
  },
};
if (available) {
  pi.registerMcpServer = (name, config) => {
    if (servers.has(name)) throw new Error('duplicate MCP server registration');
    servers.set(name, config);
  };
}
const module = await import(pathToFileURL(extension).href);
await module.default(pi);
for (const callback of handlers.get('session_start') ?? []) {
  await callback({ type: 'session_start' }, { ui: { notify: (message) => notifications.push(message) } });
}
console.log(JSON.stringify({ servers: [...servers], notifications }));
