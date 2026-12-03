# microraku on a Raspberry Pi Pico 2

How to put microraku on a Pico 2, talk to it from your computer, run
programs, and make one start at power-up. The design behind it is in
`docs/adr/0010-tethered-protocol-and-install.md`.

> **Status (2026-12-02).** The host tool, the protocol and the board
> runtime are done and tested on the host against a simulated board and
> in QEMU. The Pico 2 firmware (`ports/rp2350`) links the runtime and
> builds, but nothing below has been run on real hardware yet. Steps
> marked **(unverified)** depend on it or on tool flags we could not try
> without a board. Please report what differs (the checklist in
> "Test a board" below is the first thing to run).

The compiler runs on your computer, the VM on the board: `microraku
--board` compiles each program (or REPL line) to bytecode, checks it,
sends it over USB, and the board verifies and runs it, streaming the
output back. An installed program is stored in the board's flash and
runs at every power-up, also without a computer.

## What you need

| Item | Why |
| --- | --- |
| Raspberry Pi **Pico 2** (RP2350A) | the board; its LED is GPIO 25. (On a Pico 2 W the LED hangs off the wireless chip, so `Pin.new(25)` does not light it.) |
| A USB **data** cable (micro-USB) | power, flashing in BOOTSEL mode, and microraku's console |
| Optional: Raspberry Pi **Debug Probe** | flashing over SWD with `probe-rs` and recovering a stuck board without pressing BOOTSEL |
| Optional: an LED + 330 Ω resistor, a push button, a breadboard | `examples/button.raku` (button between GPIO 15 and GND) |

Wiring the Debug Probe (optional): its **D** port to the Pico 2's 3-pin
**SWD** header (SWCLK, GND, SWDIO) with the cable that comes with it. The
probe's **U** (UART) port is not used by microraku. Power the Pico 2 from
its own USB port: that is also microraku's console.

## Your computer: udev rules (NixOS)

The design keeps udev rules in the NixOS configuration. Add to
`configuration.nix` (or a module) and run `nixos-rebuild switch`. The
rules go in as a package so that they sort before systemd's
`73-seat-late.rules`, which turns the `uaccess` tag into an ACL for the
desktop user (`services.udev.extraRules` lands in `99-local.rules`, too
late for `uaccess`):

```nix
{ pkgs, ... }:
{
  services.udev.packages = [
    (pkgs.writeTextFile {
      name = "microraku-udev-rules";
      destination = "/etc/udev/rules.d/70-microraku.rules";
      text = ''
    # Raspberry Pi Debug Probe (CMSIS-DAP): probe-rs
    SUBSYSTEM=="usb", ATTRS{idVendor}=="2e8a", ATTRS{idProduct}=="000c", MODE="0660", GROUP="plugdev", TAG+="uaccess"
    # RP2350 in BOOTSEL mode: picotool
    SUBSYSTEM=="usb", ATTRS{idVendor}=="2e8a", ATTRS{idProduct}=="000f", MODE="0660", GROUP="plugdev", TAG+="uaccess"
    # microraku's console (USB CDC; pid.codes test ID 1209:0001)
    SUBSYSTEM=="tty", ATTRS{idVendor}=="1209", ATTRS{idProduct}=="0001", MODE="0660", GROUP="dialout", TAG+="uaccess"
    # Keep ModemManager from probing the console with AT commands
    ATTRS{idVendor}=="1209", ATTRS{idProduct}=="0001", ENV{ID_MM_DEVICE_IGNORE}="1"
    ATTRS{idVendor}=="2e8a", ATTRS{idProduct}=="000c", ENV{ID_MM_DEVICE_IGNORE}="1"
      '';
    })
  ];
  users.groups.plugdev = { };
  users.users.YOU.extraGroups = [ "dialout" "plugdev" ];
}
```

Replace `YOU` with your user name and log in again. `uaccess` covers a
local desktop session; the groups also cover SSH sessions (they need the
new login). On other distributions put the same rules in
`/etc/udev/rules.d/60-microraku.rules` and run `sudo udevadm control
--reload && sudo udevadm trigger`. (Unverified with a board attached.)

Tools: the repository's Nix flake has `probe-rs` and the Rust toolchain
(`nix develop` or `direnv allow`). `stty` (coreutils) must be on `PATH`:
`microraku --board` opens the serial port and then runs `stty raw -echo
clocal min 0 time 1` on it (GNU and BSD `stty` alike). On macOS use the
callout device, `/dev/cu.usbmodem*` (unverified).

## Flash the firmware (unverified)

The firmware and the **prelude** (microraku's builtins written in Raku,
compiled to bytecode) go into flash together: the board refuses to start
its VM with a prelude from another build, and says so. The firmware build
compiles the prelude with the host `microraku` and links it into the same
ELF at its flash address (`0x10202000`), so every way below writes both.

First build the host tool; the firmware's build uses it. It is looked for
in `$CARGO_TARGET_DIR` (if you set one) and `<repo>/target`, newest of
`release`, `test-fast` and `debug`; `MICRORAKU_BIN=/path/to/microraku`
picks one explicitly (`ports/rp2350/build.rs`):

```sh
cargo build --release -p port-host     # target/release/microraku
```

With a Debug Probe:

```sh
cd ports/rp2350
cargo run --release        # builds, flashes over SWD, resets (probe-rs)
```

Without one (BOOTSEL and UF2):

```sh
(cd ports/rp2350 && cargo build --release)
cargo run -p xtask -- uf2 ports/rp2350/target/thumbv8m.main-none-eabihf/release/microraku-rp2350 \
    --out microraku-pico2.uf2
```

1. Hold the **BOOTSEL** button while plugging the Pico 2 in. It appears
   as a USB drive named `RP2350`.
2. Copy `microraku-pico2.uf2` to that drive; the board reboots into
   microraku when the copy finishes.

`xtask uf2` needs no other tool: it writes every loadable segment of the
ELF (firmware and prelude) as 256-byte blocks for the RP2350's Secure Arm
family (`0xe48bff59`); `cargo run -p xtask -- uf2 --info FILE.uf2` shows
what a UF2 file writes where. `picotool load -v -x FILE.uf2` (board in
BOOTSEL; `picotool` is in the dev shell) flashes, verifies and starts it
without mounting the drive; `picotool load -x ELF -t elf` works too.

Once microraku runs, later updates need no button: type `bootsel` on the
board's console (or send `bootsel\r` to the port) and it reboots into
the same BOOTSEL mode, ready for `picotool load` or a UF2 copy (checked on a Pico 2, RP2350 A4,
with picotool 2.3.1).

The flash layout (4 MiB, `port_common::layout::RP2350`): firmware
`0x000000` (1 MiB), program slots A and B at `0x100000` and `0x180000`
(512 KiB each), program headers at `0x200000`, prelude at `0x202000`
(128 KiB), littlefs from `0x222000`. Flashing new firmware does not touch
the program slots: an installed program survives a firmware update (if
its bytecode format still fits the new VM).

### What the firmware does with the chip

| Part | Pico 2 |
| --- | --- |
| Pins | GPIO 0-29 by number (`Pin.new(25, :out)` is the LED; `:in` with `:pull-up` / `:pull-down`); `.rising`, `.falling` and `.edges` come from the GPIO interrupt, stamped with the time it was handled; no debouncing, so a mechanical switch gives several edges per press. Prefer `:pull-up` with the switch to GND: by erratum RP2350-E9 a `:pull-down` input may float at about 2 V after something drove it high (use an external pull-down of a few kΩ if you need one) |
| Timers | 16 HAL timers (`Supply.interval`, `Promise.in`) on the 1 MHz system timer, absolute schedule |
| `now` | microseconds since the program started (as on the host) |
| MMIO (`repr('MMIO')`, later) | an allow-list: SIO GPIO registers, `IO_BANK0` GPIO control and status, `PADS_BANK0` pads of GPIO 0-29, and the timer's raw count; anything else is an error, never a fault |
| RAM | 384 KiB GC heap, 88 KiB Rust heap, ~26 KiB stack, whose top is in the SRAM8/9 scratch banks (core 1 is not used); a program or REPL line sent to RAM may be at most 32 KiB |
| Interpreter | its dispatch loop runs from SRAM, programs and the prelude run in place from flash |
| USB | CDC-ACM serial, VID:PID `1209:0001` (pid.codes test ID: private use only) |

### Safe boot

An installed program cannot hang the board for good: the board serves
the host between short slices of every program, so Ctrl-C and
`--uninstall` always work. What *can* stop the board is a crash below
Raku (a firmware bug: a panic, a fault, or a hang the 8 s watchdog ends),
and with an installed program that crash would repeat at every power-up.
So the firmware counts crash resets (in a watchdog scratch register,
which a power cycle clears): after **three crash resets in a row**, each
within 30 s of boot, it starts **without** the installed program once;
the banner says `pico2 (safe boot: autorun skipped after 3 crash
resets ...)`. Connect and run `microraku --board auto --uninstall` (or
fix and `--install` again). A banner `pico2 (restarted after a panic)`
(or a fault, or a hang) tells you the previous boot crashed. With a Debug
Probe attached, a crash halts on a breakpoint instead of resetting, so
`probe-rs` shows where.

## Connect

Plug the board in. It shows up as
`/dev/serial/by-id/usb-microraku_microraku-pico2_<CHIP-ID>-if00`
(usually also `/dev/ttyACM0`). Then:

```console
$ microraku --board auto
Welcome to microraku on pico2 (compiled here, run on the board). Ctrl-D to exit, Ctrl-C stops a running line.
> my $n = 6
6
> say $n * 7
42
> sub twice($x) {
*     $x * 2
* }
&twice
> twice($n)
12
```

`PORT` can be:

| `PORT` | Meaning |
| --- | --- |
| `auto` | the only `/dev/serial/by-id/` entry naming `microraku` or `Pico` |
| `/dev/ttyACM0`, `/dev/serial/by-id/...` | that serial device |
| `tcp:HOST:PORT` | a TCP socket (QEMU's `-serial tcp::PORT,server`) |
| `unix:PATH` | a Unix socket |

The REPL works like the host's `microraku` REPL: multi-line input,
variables and subs persist across lines, errors do not end the session,
and a line's value is printed when the line printed nothing. Ctrl-C stops
the running line on the board; at the prompt it quits (exit status 130), as
does Ctrl-D (0). Either way the board is told the session ended, so its
plain console is back at once.

If the board and your microraku come from different checkouts, the
handshake says so and what to do ("the board runs bytecode 1.0, this
compiler writes 1.1: flash the firmware built from this checkout"),
instead of failing later.

## Run blink

```sh
microraku --board auto examples/blink.raku
```

The LED toggles every half second, five times, then the program prints
`blinked 5 times; the LED is off` and `microraku` exits with the
program's exit status (like `microraku FILE` on your computer). Ctrl-C
stops it.

Other things to try: `microraku --board auto -e 'say "hi from the board"'`,
`examples/button.raku` (needs the button on GPIO 15).

## Install a program so it runs at power-up

```sh
microraku --board auto --install examples/blink.raku
microraku --board auto --info       # installed: blink.raku, sizes, heap
```

`--install` writes the program into the spare flash slot, verifies it,
and only then switches to it, so pulling the plug at any moment leaves
either the old program or the new one, never a broken one. It also starts
the program right away. From now on the board runs it whenever it powers
up, with or without a computer. Programs installed this way run from
flash in place, so they can be much larger than the 32 KiB a program sent
to RAM may have (a 190 KB program has been run this way on the QEMU
board). What limits them is the RAM for the tables that loading a
program builds (about one byte per 32 bytes of program, plus 12 bytes
per method-call site). Before switching to the new program, `--install`
loads it into a fresh VM, as the board does at power-up, and refuses it
(`the program is too large for this board`, keeping the old one) when
that does not leave enough RAM to run it.

The board without a host tool is a plain serial console. With any
terminal program (`picocom /dev/ttyACM0`, `tio /dev/ttyACM0`, `screen
/dev/ttyACM0`) you see a banner, the running program's output, and a
prompt:

```text
microraku 0.1.0 on pico2 (bytecode 1.1, tether protocol 1)
installed: blink.raku (812 bytes), running (Ctrl-C stops it)
The compiler runs on the host: connect with `microraku --board PORT`. Type `help`.
> help
...
> info
...
> run
```

`run` starts the installed program again, `info` prints board
statistics, `reset` reboots. Raku code itself cannot be typed here yet
(the compiler is not on the board); use `microraku --board`.

## Recover

From mild to drastic:

1. **Ctrl-C**: stops a running program (REPL, `microraku --board FILE`,
   or a terminal on the plain console). The board goes back to its
   prompt.
2. **`microraku --board auto --uninstall`**: removes the installed
   program; the next power-up starts with the console only.
3. **`microraku --board auto --reset`**, or unplug and plug in again.
4. A program that crashes the firmware at power-up: after three crash
   resets the board boots once without it (see "Safe boot"); then
   `--uninstall` it.
5. A program that keeps the board too busy to answer: the board serves
   the host between short slices of the program, so Ctrl-C and
   `--uninstall` still work. If they do not (a firmware bug), reflash the
   firmware with the Debug Probe or through **BOOTSEL** (hold the button
   while plugging in, copy the UF2). Reflashing keeps the installed
   program; to remove it too, erase the two header sectors
   (`0x10200000`-`0x10201fff`), for example with
   `probe-rs erase --chip RP235x` (erases the whole flash: flash the
   firmware again afterwards) **(unverified)**.

## Test a board (`tools/run-hw`)

`just test-hw` (= `tools/run-hw`) builds the host tool and the firmware,
checks the firmware's size report and RAM placement, flashes the board
(picotool by default: a board already running microraku is sent the
console command `bootsel`, so no button is needed, otherwise hold BOOTSEL
while plugging it in; `MICRORAKU_HW_RUNNER=probe-rs` with a Debug Probe;
`MICRORAKU_HW_RUNNER=none` for a board you flashed yourself),
waits for its console, and then runs every tier-1 program that needs no
event script on the board with `microraku --board`, comparing stdout and
exit status with the host, plus a REPL exchange. It prints TAP and exits
0 (pass), 1 (failures) or 2 (no board, with the reason). Board selection
and per-board locks are in `runners.toml [hw]`.

First run on a new board, in order (each step narrows down what broke):

1. `cargo build --release -p port-host`, flash (above), plug in. The
   by-id name `usb-microraku_microraku-pico2_<ID>-if00` appears within a
   few seconds (`ls /dev/serial/by-id/`). If not: `probe-rs attach --chip
   RP235x ports/rp2350/target/thumbv8m.main-none-eabihf/release/microraku-rp2350`
   with a `--features defmt` build shows where it stopped.
2. `picocom /dev/ttyACM0` (or `tio`): the banner, `info` (prelude `ok`,
   heap sizes), `help`. Close the terminal and open it again: the banner
   comes back (DTR handling).
3. `microraku --board auto --info`, then `-e 'say 1 + 1'`.
4. `microraku --board auto examples/blink.raku`: the LED blinks five
   times in 4.5 s (timers, pins, sleeping in WFI), then the program's
   line and exit status 0. Ctrl-C during it stops it (exit 130).
5. `microraku --board auto --install examples/blink.raku`, unplug, plug
   in: it blinks with no computer attached. `--info` shows it installed;
   `--uninstall` removes it.
6. Button on GPIO 15 to GND: `microraku --board auto -e 'use Board; my $b = Pin.new(15, :in, :pull-up); react { whenever $b.falling { say "pressed" }; whenever Promise.in(10) { done } }'`
   prints one or more lines per press. Edges come through the GPIO
   interrupt and the firmware does not debounce, so contact bounce
   (1-10 ms) usually shows as extra lines: expected, not a bug. Debounce
   in Raku (ignore edges within 20 ms of the last) or with an RC filter.
7. `MICRORAKU_HW_RUNNER=none tools/run-hw`: the whole suite.
8. RAM: `--info` after step 7 shows `rust-heap-peak` well below
   `rust-heap-bytes` (90112); `--install` of a 3000-line program
   (`for i in $(seq 3000); do echo "say \"line $i\";"; done`) succeeds
   and runs at power-up (the program runs in place from flash).
9. Safe boot (needs a Debug Probe): simulate a hang below Raku by
   setting the running watchdog's countdown to 1 µs from the probe,
   without halting the core: `probe-rs write --chip RP235x b32 0x400d8004
   1` (`WATCHDOG.LOAD`). The board resets and the banner says
   `pico2 (restarted after a hang: watchdog)`. Three such resets, each within
   30 s of boot, give `safe boot: autorun skipped`; the next reset
   autoruns again. (Halting the core does not work: the watchdog pauses
   while the core is halted.)

`tools/run-hw` itself runs without hardware against a simulated board:
`MICRORAKU_HW_RUNNER=none MICRORAKU_HW_PORT=tcp:127.0.0.1:PORT` points
it at any `--board` port (the simulator in `board-runtime`'s `sim`
feature, or the QEMU tether board described below).

## Without a board

Everything above runs against a simulated board in the test suite
(`cargo test -p tether`, `cargo test -p port-host --test board`): the
same runtime code with a simulated HAL (a virtual clock: `sleep` takes no
real time) and simulated flash, reachable over TCP or a Unix socket.
The QEMU tether board runs the same board runtime on an emulated
Cortex-M33 with emulated NOR flash kept in a file, so installs survive
restarts; `just test-qemu` drives it through the whole workflow, power
cuts included. To try it by hand:

```sh
tools/qemu-board --port 4555 trace-pins   # prints the LED's pin writes
# in another terminal:
microraku --board tcp:127.0.0.1:4555 examples/blink.raku
microraku --board tcp:127.0.0.1:4555 --install examples/blink.raku
MICRORAKU_HW_RUNNER=none MICRORAKU_HW_PORT=tcp:127.0.0.1:4555 tools/run-hw
```

## Troubleshooting

| Message | Meaning |
| --- | --- |
| `cannot open /dev/ttyACM0: permission denied` | the udev rule or group is missing (see above) |
| `no answer from ...: is it a microraku board?` | the device is not running microraku firmware, or is another serial device |
| `the board's firmware has different builtins` | firmware and `microraku` come from different checkouts: reflash |
| `the prelude in flash is unusable` / `no prelude in flash` | reflash firmware and prelude from one build |
| `warning: the prelude on the board differs from this host's` | you changed the prelude without reflashing; programs using the changes may fail to load |
| `the image is N bytes; the board accepts at most 32768` / `not enough RAM for a N-byte image` | the program does not fit in RAM: `--install` it (it then runs from flash) |
| `the program is too large for this board` | even installed, loading it needs more RAM than the board has: split it, or use fewer method-call sites |
| `cannot put PORT in raw mode (is it a serial device?)` | `PORT` is not a serial device: `stty` refused it |
| `this REPL session has used all of its image memory` | each REPL line stays in RAM for the session: restart `microraku --board` |
