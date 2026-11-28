import { execFileSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import message from './message.mjs';

const send = (frame) => console.log(JSON.stringify({ jsonrpc: '2.0', ...frame }));

function observePrompt() {
  const { OBSERVATIONS, FIXTURE_TOOL, PATH } = process.env;
  if (!OBSERVATIONS || !FIXTURE_TOOL) return;
  const nativeToolCwd = execFileSync(FIXTURE_TOOL, ['--native-tool'], { encoding: 'utf8' }).trim();
  appendFileSync(OBSERVATIONS, JSON.stringify({
    operation: 'prompt',
    cwd: process.cwd(),
    detail: { nativeToolCwd, path: PATH },
  }) + '\n');
}

for await (const line of createInterface({ input: process.stdin })) {
  const { id, method } = JSON.parse(line);
  switch (method) {
    case 'initialize':
      send({ id, result: { protocolVersion: 1 } });
      break;
    case 'session/new':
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
