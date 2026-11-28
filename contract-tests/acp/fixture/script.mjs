import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import message from './message.mjs';

const send = (frame) => console.log(JSON.stringify({ jsonrpc: '2.0', ...frame }));

function observe(operation, detail) {
  const { OBSERVATIONS } = process.env;
  if (!OBSERVATIONS) return;
  appendFileSync(OBSERVATIONS, JSON.stringify({ operation, cwd: process.cwd(), detail }) + '\n');
}

function observePrompt() {
  const { FIXTURE_TOOL, PATH } = process.env;
  if (!FIXTURE_TOOL) return;
  const nativeToolCwd = execFileSync(FIXTURE_TOOL, ['--native-tool'], { encoding: 'utf8' }).trim();
  observe('prompt', { nativeToolCwd, path: PATH });
}

for await (const line of createInterface({ input: process.stdin })) {
  const { jsonrpc, id, method, params } = JSON.parse(line);
  if (jsonrpc !== '2.0') throw new Error('expected JSON-RPC 2.0 on every ACP frame');
  switch (method) {
    case 'initialize':
      send({ id, result: { protocolVersion: 1 } });
      break;
    case 'session/new':
      observe('session/new', params.cwd);
      send({ id, result: { sessionId: message } });
      break;
    case 'session/prompt':
      observePrompt();
      send({
        method: 'session/update',
        params: {
          sessionId: message,
          update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: message } },
        },
      });
      send({ id, result: { stopReason: 'end_turn' } });
      break;
  }
}
