#!/usr/bin/env node
// The browser playground's board (ports/wasm, ADR 0017) as a console under
// node: its console bytes on standard input and output, or on a Unix
// socket, stepped as the page's Worker steps it (D3; input reaches the
// board only between two `mr_step` calls, as in the page).
//
//   node tools/wasm-console.mjs [--virtual] [--install FILE]... [--socket PATH]
//
// Without --socket it is a terminal for the board (raw mode on a tty;
// Ctrl-] quits). With --socket PATH it listens there, one client at a
// time, like the host simulator's socket: `microraku --board unix:PATH
// --repl-transcripts t/repl/*.txt` drives the board transcripts through
// `tether::transcript::run_board` (`xtask test-wasm`). --install FILE
// installs a program from source before serving (`mr_install`), as the
// page's Install does (`# installed:` transcripts). --virtual: virtual
// time (default: real time, the page's).

import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { Board, Scheduler, compileModule, IDLE } from './wasm-board.mjs';

function usage(msg) {
  process.stderr.write(`wasm-console: ${msg}\nusage: node tools/wasm-console.mjs [--virtual] [--install FILE]... [--socket PATH]\n`);
  process.exit(2);
}

const args = process.argv.slice(2);
let socketPath = null;
let virtual = false;
const installs = [];
for (let i = 0; i < args.length; i++) {
  const a = args[i];
  if (a === '--socket') socketPath = args[++i] ?? usage('--socket needs a path');
  else if (a === '--install') installs.push(args[++i] ?? usage('--install needs a file'));
  else if (a === '--virtual') virtual = true;
  else usage(`unknown argument ${a}`);
}

// Until a client connects, a socket's board talks to nobody (its banner
// is lost, as on a board nobody has opened).
let sink = socketPath ? () => {} : (bytes) => process.stdout.write(bytes);
let module;
try {
  module = await compileModule();
} catch (e) {
  usage(e.message);
}
const board = await Board.create(module, (fd, bytes) => {
  if (fd === 1) sink(bytes);
  else process.stderr.write(bytes);
});
board.boot(null, true);
board.setClock(virtual ? 1 : 0);

// Installs at the first prompt, before anyone is connected.
if (installs.length) {
  const out = sink;
  sink = () => {};
  while (board.step(50) !== IDLE);
  for (const f of installs) {
    const r = board.install(path.basename(f), fs.readFileSync(f, 'utf8'));
    if (r !== 0) usage(`cannot install ${f} (${r})`);
    while (board.step(50) !== IDLE);
  }
  sink = out;
}

const sched = new Scheduler(board, {
  onReset: () => process.stderr.write('wasm-console: the board was reset\n'),
});

process.on('uncaughtException', (e) => {
  // A trap (a Rust panic): the hook has written the message on stderr; an
  // allocation that failed said so on fd 3 (board.refusal).
  const why = board.refusal ? `${e.message} (${board.refusal})` : e.message;
  process.stderr.write(`wasm-console: the board crashed: ${why}\n`);
  process.exit(3);
});

if (socketPath) {
  try {
    fs.unlinkSync(socketPath);
  } catch {}
  let client = null;
  sink = () => {}; // nobody connected: the output is lost, as on a board
  const server = net.createServer((c) => {
    if (client) {
      c.destroy();
      return;
    }
    client = c;
    sink = (bytes) => c.write(bytes);
    c.on('data', (d) => sched.input(new Uint8Array(d)));
    const gone = () => {
      if (client === c) {
        client = null;
        sink = () => {};
      }
    };
    c.on('close', gone);
    c.on('error', gone);
  });
  server.on('error', (e) => {
    // A setup error (a socket path that is too long, a directory that does
    // not exist), not a crash of the board.
    process.stderr.write(`wasm-console: cannot listen on ${socketPath}: ${e.message}\n`);
    process.exit(2);
  });
  server.listen(socketPath, () => process.stderr.write(`wasm-console: listening on ${socketPath}\n`));
  const quit = () => {
    sched.stop();
    server.close();
    try {
      fs.unlinkSync(socketPath);
    } catch {}
    process.exit(0);
  };
  process.on('SIGTERM', quit);
  process.on('SIGINT', quit);
} else {
  if (process.stdin.isTTY) process.stdin.setRawMode(true);
  process.stdin.on('data', (d) => {
    if (process.stdin.isTTY && d.includes(0x1d)) {
      process.stdout.write('\r\n');
      process.exit(0);
    }
    sched.input(new Uint8Array(d));
  });
  process.stdin.on('end', () => {
    // Let the board finish what it was given, then quit.
    setTimeout(() => process.exit(0), 200);
  });
}
sched.kick();
