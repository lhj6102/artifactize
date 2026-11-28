import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import message from './message.mjs';

const send = (frame) => console.log(JSON.stringify({ jsonrpc: '2.0', ...frame }));
for await (const line of createInterface({ input: process.stdin })) {
  const { id, method, params } = JSON.parse(line);
  switch (method) {
    case 'initialize':
      send({ id, result: { protocolVersion: 1 } });
      break;
    case 'session/new':
      send({ id, result: { sessionId: message } });
      break;
    case 'session/prompt': {
      const mode = params.prompt[0].text;
      const answer = mode === 'show lazy module path'
        ? fileURLToPath(new URL('./lazy.mjs', import.meta.url))
        : mode === 'load lazy module' ? (await import('./lazy.mjs')).default : message;
      send({
        method: 'session/update',
        params: {
          sessionId: message,
          update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: answer } },
        },
      });
      send({ id, result: { stopReason: 'end_turn' } });
      break;
    }
  }
}
