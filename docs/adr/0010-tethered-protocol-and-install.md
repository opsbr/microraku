# ADR 0010: Tethered protocol, program install and the shared board runtime

Status: accepted (2026-12-02); amended by ADR 0012 (2026-12-03): the plain
console becomes a standalone REPL (the compiler runs on the board);
framing, commands and versioning are unchanged; amended by ADR 0016 D8
(M7, 2026-12-04): tethered compiles evaluate `constant` and a used
`BEGIN` on the computer; amended by ADR 0018 D5 (M9 step 8, 2026-12-04): the host side gains
`--hard-reset` (an ESP board's modem-line reset), modem lines set only
together by a hand-declared `ioctl`, `--board auto` probing ESP boards
with `HELLO` on Linux, and an exclusive lock on the tty; `HELLO`'s chip
gains `esp32c6` and `esp32c3`

(Planned as ADR 0009; that number went to the supplies ADR.)

## Context

M2 ("Blink on the board", `docs/milestones.md`) needs a Raku program to
run on a Pico 2 from the program partition and a tethered REPL over USB
CDC. `docs/design.md` leaves three open questions this ADR answers:

* the tethered REPL protocol over USB CDC (framing, retransmission on
  errors);
* bytecode format versioning, so a host compiler and a board VM of
  different versions fail cleanly;
* (partly) the program partition: where the installed program and the
  prelude live, and how an install survives power loss.

Constraints: images are ours, verified before they run wherever they come
from, and run in place (XIP); ISRs never allocate or run Raku; Rust never
calls Raku directly; core crates stay `no_std` and target-neutral; no new
dependency crates without an ADR (this ADR adds none). No board is
attached to the development machine, so everything that is not about the
chip must be testable on the host, and the two firmware ports (QEMU tier
1, Pico 2 tier 2) should only plug in a transport, a flash and a HAL.

## Decision

### Where the code lives

| Piece | Crate | Notes |
| --- | --- | --- |
| Wire format: COBS, CRC-32, frames, commands, payloads | `port-common` (`proto`, `cobs`, `crc32`) | shared by board and host; no dependencies |
| Flash plans | `port-common::layout` | `FlashPlan::new` is `const`; `RP2350` and `SIM` plans |
| NOR flash trait, simulator with power cuts | `port-common::flash` | simulator behind the `sim` feature |
| Program store (slots, headers, install) | `port-common::store` | verifier passed in by the caller |
| Prelude blob format | `port-common::prelude` | |
| Board runtime: VM life cycle, console, tether server, jobs | `board-runtime` (`ports/common/runtime`, member of the `ports/common` workspace) | `no_std` + `alloc`; depends on the core crates by path |
| Host-side board simulator | `board-runtime::sim` (feature `sim`) | std; `hal-fake`, loopback/TCP/Unix transports |
| Host client: transports, link, commands, front end, REPL | `tether` (`crates/tether`, root workspace) | std |
| CLI | `port-host` (`microraku --board ...`) | |

`port-common` stays dependency-free (the qemu suite's build script uses
it); the runtime is a separate crate so that firmware ports opt into the
VM explicitly. `port-common`'s dev-dependencies (`bytecode`, `compiler`)
are host-test only.

### Framing

A frame is `kind:u8 seq:u8 payload crc32:u32le`, COBS-encoded and
terminated by `0x00`; the payload is at most 512 bytes (an encoded frame
is at most 522 bytes). COBS rather than SLIP: its overhead is bounded
(1 byte per 254), the decoder is a few lines with a fixed buffer, and
`0x00` never occurs in typed text, which the mode switch below relies on.
CRC-32 (the bytecode image checksum's algorithm, 16-entry table) rather
than CRC-16: frames reach 522 bytes, the code is already in the firmware,
and every single-bit error and every burst up to 32 bits is caught.

### Exchanges: stop-and-wait, host-driven

* The host is the only initiator. It sends `0x00` + a request frame
  (`kind` = command, `seq` = its sequence number) and waits for the reply
  frame (`kind` 0x80) with the same `seq`, whose payload starts with a
  status byte (`OK`, `ERROR` + message, `BUSY`, `UNKNOWN`, `BAD_REQUEST`).
* On a timeout (1 s by default), a NAK (the board saw a corrupted frame)
  or a corrupted reply, the host sends the **same** request with the
  **same** `seq` again (8 retries by default). The board caches its last
  reply: a request whose `seq` equals the last one is answered from the
  cache, never executed twice. Late replies with an old `seq` are
  dropped by the host. `HELLO` is never answered from the cache and
  resets it, and the host starts each session at a clock-derived `seq`,
  so a cache left by an earlier session cannot match by accident.
* `BUSY` (the board is inside a program's output call, below) makes the
  host retry with a **new** `seq` after 10 ms.
* Program output is fetched with `POLL` (polled every 1-20 ms while a
  job runs, faster while output flows). We rejected board-initiated
  output frames: they would need a board-side retransmission timer,
  buffers for unacknowledged frames and a second sequence space, all for
  a link the host drives anyway. Polling costs one small round trip per
  poll; USB full speed does that in ~1-2 ms.
* Large images go in `LOAD_DATA` chunks of 256 bytes (one flash page, so
  an install programs each chunk directly) at sequential offsets; a chunk
  that repeats bytes already received is acknowledged and ignored.
  `LOAD_BEGIN` announces size and CRC-32; `LOAD_END` checks both.

Throughput is about one chunk per round trip (~100 KB/s over USB full
speed, less while the board erases a sector before the chunk); images
are kilobytes, so this is not worth a sliding window.

### Plain text and framed mode

Without a host tool the console is plain text: a banner on connect (board,
firmware, bytecode and protocol versions, the installed program, prelude
problems), program output with CRLF line ends, and a line console (`help`,
`info`, `run` (the installed program), `reset`; anything else says the
compiler is not on the board yet and to connect with
`microraku --board PORT`). Ctrl-C stops a running program. Since M4 the
line console is the standalone REPL (ADR 0012: the board compiles Raku
itself, commands are `:help`, `:info`, `:run`, `:new`, `:reset`,
`:bootsel`); framing, commands and versioning below are unchanged.


The magic sequence that switches to framed mode is a `0x00` followed by
any CRC-valid frame (the host sends `0x00` + `HELLO`). A typed line never
contains `0x00`, and a frame must pass its CRC, so typing cannot switch
modes. After a `0x00` the board captures bytes as a frame candidate;
noise ends the candidate at the next `0x00` and capturing continues, and
250 ms without a valid frame returns to line editing. In framed mode the
board sends nothing but replies and NAKs, and program output is queued for
`POLL`. Framed mode ends on `BYE`, when the host closes the port (USB CDC
DTR drops; `Transport::connected`) or after 10 s without a valid frame (a
host tool that died); a later frame switches back transparently. Leaving
on silence does not lose output silently: queued output and what the job
writes in plain mode until the next frame are counted, and the next
`POLL` reports `[N bytes of output dropped]` before `DONE`. A transport
that really senses a closed port (`Transport::senses_disconnect`: USB
CDC, whose DTR drops when the host's tty closes, also when the host tool
dies) keeps framed mode through silence while a job runs or its output
waits; only DTR ends it then. `HELLO` (a new host session), `BYE` and a
disconnect abandon a transfer the previous host left (its RAM buffer is
freed; an install is abandoned, which is safe because flash changes state
only at the commit).

### Commands

| Code | Command | Request | Reply |
| --- | --- | --- | --- |
| 0x01 | `HELLO` | `"MRKH" proto:u16` | see versioning |
| 0x02 | `BYE` | — | back to plain text |
| 0x03 | `POLL` | — | `job:u16 state:u8 outcome:u8 exit:u8`, then output records `stream:u8 len:u8 bytes` |
| 0x04 | `INTERRUPT` | — | the job stops at the next slice (`Interrupted` on stderr, exit 130) |
| 0x05 | `INFO` | — | key/value pairs (`str` key, `u32` or `str` value): heap, GC, Rust heap, RAM images, prelude, installed program, uptime |
| 0x06 | `RESET` | — | reply first, then reboot |
| 0x10 | `LOAD_BEGIN` | `target:u8 size:u32 crc:u32 name:str` | stops a running job; targets: program (fresh VM), REPL line, install |
| 0x11 | `LOAD_DATA` | `offset:u32 bytes` | |
| 0x12 | `LOAD_END` | — | program/REPL: verified, loaded, started: `job:u16`; install: committed: `seq:u32 len:u32 crc:u32` |
| 0x13 | `REPL_RESET` | — | a fresh VM (prelude loaded) for a new REPL session |
| 0x20 | `UNINSTALL` | — | power-loss safe |
| 0x21 | `RUN_INSTALLED` | — | `job:u16` |

`POLL` reports a job `DONE` only once all of its output has been fetched,
so the host prints everything before it exits with the job's status.

### Versioning: fail cleanly, with an actionable message

`HELLO`'s reply starts with `"MRKB"` and the board's protocol version, a
prefix that will never change; then the bytecode image format the VM runs
(`major << 16 | minor`), the **VM build id**, the prelude state and CRC,
heap and slot sizes, the largest payload, board name, firmware version and
a prelude diagnostic. The host refuses, with what to do:

* another protocol version ("flash the firmware built from this
  checkout"); the host sends `BYE` so a terminal works again;
* a bytecode format the board cannot run (major differs, or the host's
  minor is newer: ADR 0007's rule);
* a different **build id**: CRC-32 over the sorted names of the globals a
  bare VM provides (natives, builtin types). The host compiles against
  exactly these names, so differing builtins would otherwise surface as
  "image needs '&foo'" on some later line;
* a missing or unusable prelude (the board's own message).

A prelude that is fine on the board but differs from the host's (CRC) is
a warning: programs using only what both have still work.

### Jobs on the board

* **Program** (`EXEC`): a fresh VM (the GC region zeroed, builtins, the
  prelude run from flash), the image loaded from RAM (verified by
  `Vm::load_image`), run in budgeted slices (`Config::slice`, 20,000
  steps; the transport is served between slices). Uncaught exceptions are
  printed with `microraku`'s message and backtrace format (a user
  `message` method is called, bounded), `END` phasers run, and the exit
  status follows `microraku`: `exit(n)`, else one from an `END` phaser,
  else 0 / 1. A deadlock (only a virtual-time HAL can tell) prints
  `microraku`'s message. Then the board returns to its console; it never
  hangs or resets silently.
* **REPL line**: loaded into the session's VM, whose globals persist
  (the host compiles each line against the same environment: ADR 0007's
  REPL exports); a line's value is shown when it printed nothing; errors
  reset the scheduler only. Line images are kept in the Rust heap for the
  VM's life; a session may use `Config::repl_budget` bytes (16 KiB by
  default) and then must start over (a clear message).
* **Installed program**: the image runs in place from its flash slot,
  at boot (`Config::autorun`, which a port clears for a safe boot) or on
  `RUN_INSTALLED` / the console's `run`.
* `BEGIN` and non-foldable `constant` are not evaluated on the host for
  a board: without an evaluator the compiler leaves them to run time, in
  program order, on the board. *Amended by ADR 0016 D8 (M7): tethered
  compiles get an evaluator on the computer for constants and a `BEGIN`
  whose value is used; a `BEGIN` in statement position, code that
  defines a global, and RAM images over `max_ram_image` still run on the
  board.*
* Output: plain mode writes text (output nobody reads is dropped, so an
  installed program never blocks on a missing host); framed mode queues
  output records (4 KiB). When the queue is full, the output call serves
  `POLL`/`INTERRUPT`/`HELLO`/`BYE` itself (anything else gets `BUSY`) until
  there is room; a host that has not polled for 2 s loses the oldest
  output instead (counted and reported), so the program keeps running.

### Program partition and power-loss-safe install

`FlashPlan` (shared, `const`-constructible, checked at compile time) lays
out firmware, slot A, slot B, two header sectors, the prelude region and
littlefs. The Pico 2 plan (`layout::RP2350`) is ADR 0006's plan with a
128 KiB prelude region after the headers: slots at `0x100000` and
`0x180000` (512 KiB each), headers at `0x200000`/`0x201000`, prelude at
`0x202000`, littlefs from `0x222000` (1912 KiB instead of 2040 KiB). Ports
derive scaled-down plans (`layout::SIM`: 1 MiB, 128 KiB slots).

The header (`store::Header`, 64 bytes, our format; ADR 0006 had
assigned it to the `bytecode` crate, but it is about flash, not images):
magic `MRPH`, format, sequence number, state (nothing installed / a
program), slot, length, CRC-32 of the image, name (28 bytes), CRC-32 of
the header.

* Boot reads both copies, drops those failing their CRC, and tries the
  newest first: "nothing installed" selects nothing; a program is selected
  only if its slot matches length and CRC **and** passes the bytecode
  verifier; otherwise the next older copy is tried.
* Install writes the slot the selected program does not use, erasing each
  sector just before its first chunk; `LOAD_END` reads the slot back,
  checks the CRC, runs the verifier, and then writes the new header
  (sequence + 1) into the copy that does **not** hold the selected
  header: erase that sector, program 64 bytes. That page program is the
  commit point. A torn header fails its CRC; an interrupted slot write is
  never named by a valid header. Uninstall writes a "nothing installed"
  header the same way.
* Before installing or uninstalling the runtime drops its VM, because the
  VM may be running the other slot in place.
* Before the commit, `LOAD_END` also loads the new program into a freshly
  booted VM, exactly as at power-up, and requires `Config::install_headroom`
  (16 KiB) of Rust heap to remain: a program that is valid but too large
  for this board's RAM is refused there, with the old program kept,
  instead of failing at every boot. Loading never aborts on an allocation
  failure: the verifier's tables are bitmaps reserved with `try_reserve`
  (one bit per data word, per cache slot and per instruction word of the
  largest code object; `bytecode::verify::scratch_bytes`) and the
  loader's link and inline-cache tables are reserved the same way, so a
  load that does not fit is `not enough RAM to load the image`.
* `store` tests cut the power at **every** flash operation of an install
  and an uninstall (several tear points inside erases and page programs,
  every byte of the header program), reboot, and require the old or the
  new state, never anything else, plus a successful install afterwards;
  the simulator also checks that no byte is ever programmed without being
  erased. A test checks that every prefix and every partly-erased copy of
  an image fails the verifier. The simulator can also tear operations in
  no order at all (`SimFlash::set_scattered_tears`: a torn erase sets
  random bits all over its range, a torn program clears a random subset
  of its bits), as real NOR may; tests cut every operation of an install
  that way with several seeds, then cut again at every operation of the
  recovery install (a double fault), with the same old-or-new rule.

### The prelude

The prelude lives in the prelude region as a **blob** (`port-common::
prelude`): a 32-byte header (magic `MRPL`, blob format, bytecode format of
the images, the VM build id they were compiled against, image count,
payload length and CRC, header CRC) and the images, 16-byte aligned, which
run in place. `microraku --compile-prelude --blob -o prelude.mrpl` writes
it (the same images as `--compile-prelude`). It is written together with
the firmware (the port's build bakes it into the region, or the runner
writes it next to the firmware), because it must match the firmware's
builtins. At boot the runtime checks magic, CRCs, format version, image
version and build id, loads every image through the verifier and runs it;
if anything is wrong the VM is never started, the banner says why and
what to do, and `HELLO` reports it so the host refuses with the same
message.

### What a port implements

`board_runtime::Platform`: the HAL type (`hal::Hal`; its console is not
used), a `Transport` (non-blocking `read`/`write`, `connected`), a
`Flash`, the RAM-placed `run_slice` that instantiates
`vm_core::run_loop::<RtHal<Self>>`, `wait(deadline, wake_on_rx)` (race-free
WFI as in ADR 0005, also woken by transport input), `idle`, `now_us`,
`reset`, `info`, optional `rust_heap`, `pause_clock`, `program_start`
(re-base the clock: tier 1 does, so `now` counts from the program's
start) and `quiesce` (stop pin interrupts a finished program left; the
runtime cancels every timer slot itself). Then:

```rust
let mut rt = Runtime::new(Parts { platform, hal, transport, flash, gc_region, plan, config });
rt.run() // never returns
```

Notes for the Pico 2 port (embassy-rp 0.10, not yet run on hardware):

* `Runtime::run` blocks, so Embassy's USB tasks must run in an
  `InterruptExecutor` (a software interrupt) at a priority above thread
  mode; they move bytes between `CdcAcmClass` (split with
  `split_with_control` to read DTR via `ControlChanged::dtr`) and two
  static byte rings guarded by `critical-section`; `Transport` reads and
  writes those rings. They never allocate.
* `Flash` maps to `embassy_rp::flash::Flash::new_blocking`:
  `blocking_read`, `blocking_erase(from, to)` (4 KiB sectors) and
  `blocking_write` (pads to 256-byte pages with `0xFF`, copies a flash
  source through RAM, flushes the XIP cache); offsets are from the start
  of flash and `mapped` is `0x1000_0000 + offset`. These run with
  interrupts disabled (USB NAKs meanwhile) and core 1 paused.
* The time driver's alarm feeds HAL timers into the `EventRing` (as on
  tier 1), GPIO interrupts feed pin edges; `wait` checks the ring and the
  transport rings and executes WFI in one critical section.
* A safe boot (skip autorun) is the port's choice: a pin held low at
  reset, or a watchdog scratch register marking a crash on the previous
  boot.

### Host side

`microraku --board PORT` (REPL), `--board PORT FILE.raku` / `-e CODE`
(exit status = the program's), `--install FILE.raku` (installs, then
starts it detached), `--uninstall`, `--info`, `--reset`. `PORT` is a
serial device (opened, then configured with `stty raw -echo clocal min 0
time 1` run by name with the open device as its standard input, which GNU
and BSD `stty` both accept: std has no termios; configuring the open
descriptor keeps the settings while it is open, which macOS needs, and
raises DTR once), `tcp:HOST:PORT` (QEMU's `-serial
tcp`), `unix:PATH`, or `auto` (the single `/dev/serial/by-id/*` name
containing `microraku` or `Pico`). Programs are compiled before the board
is opened, so a typo needs no board. Ctrl-C while a program runs sends
`INTERRUPT` (a SIGINT handler installed during jobs and for the whole
REPL, through libc's `signal` and `siginterrupt`, which std already links;
a flag store is async-signal-safe); at the REPL prompt Ctrl-C interrupts
the terminal read, and the tool says `BYE` and exits with status 130, so
the board's plain console is back at once also on links without DTR.

## Consequences

* The board needs no compiler; images are compiled on the host against an
  environment checked by build id. The on-board compiler (M4) can reuse
  the plain console as its REPL.
* The host simulator runs the same runtime code as the boards: every
  `t/qemu`, `t/spec` and `examples` program that needs no event script
  prints the same through `microraku --board` (TCP to a simulated board)
  as on the host; the tethered REPL prints what the host REPL prints; a
  fuzzed link (bit flips, dropped bytes, duplicated frames, garbage in both
  directions) gives exactly the clean results.
* Not covered yet: the tethered REPL does not run `END` phasers when it
  ends; program arguments (`@*ARGS`) and event scripts cannot be passed to
  a board; a REPL session's line images are freed only with its VM;
  updating the prelude means reflashing the firmware; one VM at a time
  (installing or running a program stops the installed one); the
  protocol has no authentication (anyone who can open the port can
  install code), which is acceptable for a USB-attached development board.
* `budgets.toml` has no flash metric for the runtime yet; the ports
  report it once they link it.
