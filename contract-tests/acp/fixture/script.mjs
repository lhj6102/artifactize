import { createInterface } from 'node:readline';
import message from './message.mjs';

const send = (frame) => console.log(JSON.stringify({ jsonrpc: '2.0', ...frame }));
for await (const line of createInterface({ input: process.stdin })) {
  const { id, method } = JSON.parse(line);
  switch (method) {
    case 'initialize':
      send({ id, result: { protocolVersion: 1 } });
      break;
    case 'session/new':
      send({ id, result: { sessionId: 'script' } });
      break;
    case 'session/prompt':
      send({
        method: 'session/update',
        params: {
          sessionId: 'script',
          update: { sessionUpdate: 'agent_message_chunk', content: { type: 'text', text: message } },
        },
      });
      send({ id, result: { stopReason: 'end_turn' } });
      break;
  }
}
