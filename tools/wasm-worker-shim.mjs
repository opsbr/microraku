// web/worker.js under node's worker_threads (ADR 0017 D9): the few
// globals a dedicated Worker has that node's worker thread lacks.
import { parentPort, workerData } from 'node:worker_threads';

globalThis.self = globalThis;
// Node hands a port up to 1,000 queued messages per turn, so the Worker's
// MessageChannel tick, which posts the next one, would starve parentPort;
// a browser runs both in posting order. setImmediate does that here.
globalThis.MessageChannel = class {
  constructor() {
    const port1 = (this.port1 = { onmessage: null });
    this.port2 = { postMessage: (data) => setImmediate(() => port1.onmessage && port1.onmessage({ data })) };
  }
};
globalThis.postMessage = (msg, transfer) => parentPort.postMessage(msg, transfer);
const early = [];
parentPort.on('message', (data) => (globalThis.onmessage ? globalThis.onmessage({ data }) : early.push(data)));
await import(workerData.script);
for (const data of early.splice(0)) globalThis.onmessage({ data });
