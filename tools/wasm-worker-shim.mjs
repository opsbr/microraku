// web/worker.js under node's worker_threads (ADR 0017 D9): the few
// globals a dedicated Worker has that node's worker thread lacks.
//
// The MessageChannel the Worker ticks through is node's own when
// workerData.nativeChannel is set (`wasm-worker-check.mjs
// --native-channel`). Otherwise it is replaced by one built on
// setImmediate, which interleaves the ticks with the page's messages in
// posting order: node hands a port up to 1,000 queued messages per turn,
// which a browser's posted-message tasks are not known to do (UNVERIFIED
// in a browser), and worker.js's own fairness (a zero timer every few
// ticks) is what makes the native channel work too.
import { parentPort, workerData } from 'node:worker_threads';

globalThis.self = globalThis;
if (!workerData.nativeChannel) {
  globalThis.MessageChannel = class {
    constructor() {
      const port1 = (this.port1 = { onmessage: null });
      this.port2 = { postMessage: (data) => setImmediate(() => port1.onmessage && port1.onmessage({ data })) };
    }
  };
}
globalThis.postMessage = (msg, transfer) => parentPort.postMessage(msg, transfer);
const early = [];
parentPort.on('message', (data) => (globalThis.onmessage ? globalThis.onmessage({ data }) : early.push(data)));
await import(workerData.script);
for (const data of early.splice(0)) globalThis.onmessage({ data });
