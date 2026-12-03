# shellcheck shell=bash disable=SC2154,SC2034
# (SC2154/SC2034: variables are shared with the caller and runner.bash.)
#
# Helpers for the QEMU tether board (ports/qemu, binary
# microraku-qemu-tether): build it, give it a flash, boot it with UART0 on a
# TCP port, power it off. Used by tools/test-qemu-tether and tools/qemu-board.
# Source tools/lib/runner.bash first (runner_name, runner_tier=qemu).
#
# The board (docs/adr/0006-ports-and-runners.md, "Tier 1: the tether
# board"):
#   - firmware: the shared board runtime on the emulated Cortex-M33;
#   - host link: CMSDK UART0 on `-serial tcp:127.0.0.1:PORT,server=on,wait=off`,
#     so `microraku --board tcp:127.0.0.1:PORT` connects as to a Pico 2;
#   - flash: QEMU's 16 MiB PSRAM backed by a host file (FLASH_FILE), shared
#     with QEMU through mmap: every store is in the file at once, contents
#     survive a restart, and killing QEMU is a power cut;
#   - prelude: the prelude ELF (ports/qemu/prelude) loaded into the
#     flash's prelude region at every boot, as flashing it with the
#     firmware would;
#   - debug channel: semihosting on QEMU's stdout (the log): boot lines,
#     pin and flash traces; settings on the semihosting command line.
#
# Real time: no -icount by default. The host talks to the board in real
# time, and with `sleep=off` virtual time would race through every timeout
# the runtime keeps for its host. A caller that measures instructions sets
# tether_qemu_extra="-icount shift=0": one virtual nanosecond per
# instruction, and with the default `sleep=on` an idle board still follows
# real time, so the host's timeouts hold.

tether_port_dir="$root/ports/qemu"
# The lane (MICRORAKU_QEMU_TARGET, tools/lib/runner.bash qemu_target): on
# thumbv6m-none-eabi the firmware runs ARMv6-M code with the Pico's RAM
# split and board settings (ADR 0014 D8).
tether_triple="$(qemu_target)"
tether_lane="$(qemu_lane "$tether_triple")"
# QEMU's AN505 needs exactly its 16 MiB of PSRAM as the machine's RAM.
tether_flash_bytes=16777216

# tether_build MR PROFILE STAGE: compiles the prelude blob with the host
# microraku MR into STAGE/prelude.mrpl (replaced only when its bytes
# change, so cargo rebuilds nothing when nothing changed), then builds the
# tether firmware and the prelude ELF. Sets tether_elf and prelude_elf.
tether_build() {
    local mr="$1" profile="$2" stage="$3"
    mkdir -p "$stage"
    if ! "$mr" --compile-prelude --blob -o "$stage/prelude.mrpl.new" 2>"$stage/prelude.err"; then
        die "microraku --compile-prelude --blob failed" "$(cat "$stage/prelude.err")"
    fi
    if cmp -s "$stage/prelude.mrpl.new" "$stage/prelude.mrpl"; then
        rm -f "$stage/prelude.mrpl.new"
    else
        mv "$stage/prelude.mrpl.new" "$stage/prelude.mrpl"
    fi
    MICRORAKU_QEMU_PRELUDE="$stage/prelude.mrpl" \
        build_port "$tether_port_dir" microraku-qemu-tether "$tether_triple" "$profile" \
        --workspace --bin microraku-qemu-tether --bin microraku-qemu-prelude
    tether_elf="$elf"
    prelude_elf="$(dirname "$elf")/microraku-qemu-prelude"
}

# flash_erase FILE: a new flash image, every byte erased (0xFF), as a new
# chip comes. (A file QEMU creates itself would be zeros: programmed.)
flash_erase() {
    head -c "$tether_flash_bytes" /dev/zero | LC_ALL=C tr '\0' '\377' >"$1"
}

# port_free PORT: true when nothing listens on 127.0.0.1:PORT.
port_free() {
    ! (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null
}

# qemu_boot FLASH LOG [ARG...]: boots the tether firmware (tether_elf) with
# FLASH as its flash and, unless tether_no_prelude=1, the prelude ELF;
# UART0 listens on a free TCP port; ARGs go on the firmware's semihosting
# command line (trace-pins, trace-flash, safe-boot, cut=N[:K],
# flash-timing=typ|max). tether_qemu_extra holds further QEMU options,
# split at blanks (`-icount shift=0`). QEMU's stdout and stderr go to LOG. Returns once
# the firmware printed its `up` line (the runtime booted, the installed
# program started), or fails with the log's tail. Sets qemu_pid, qemu_port
# and board ("tcp:127.0.0.1:PORT").
qemu_boot() {
    local flash="$1" log="$2" try i a
    shift 2
    require qemu-system-arm
    local -a semi=(enable=on target=native arg=microraku)
    for a in "$@"; do
        semi+=("arg=$a")
    done
    local semi_cfg
    semi_cfg="$(IFS=,; echo "${semi[*]}")"
    for try in 1 2 3 4 5 6 7 8; do
        qemu_port=$((20000 + RANDOM % 40000))
        port_free "$qemu_port" || continue
        local -a q=(
            -object "memory-backend-file,id=qflash,size=$tether_flash_bytes,mem-path=$flash,share=on"
            -M "mps2-an505,memory-backend=qflash"
            -nographic -monitor none
            -serial "tcp:127.0.0.1:$qemu_port,server=on,wait=off,nodelay=on"
            -semihosting-config "$semi_cfg"
            -kernel "$tether_elf"
        )
        [[ ${tether_no_prelude:-0} == 1 ]] || q+=(-device "loader,file=$prelude_elf")
        local -a extra=()
        read -ra extra <<<"${tether_qemu_extra:-}"
        q+=("${extra[@]}")
        qemu-system-arm "${q[@]}" </dev/null >"$log" 2>&1 &
        qemu_pid=$!
        for ((i = 0; i < 400; i++)); do
            if grep -q '^# microraku-qemu-tether: up' "$log" 2>/dev/null; then
                board="tcp:127.0.0.1:$qemu_port"
                return 0
            fi
            if ! kill -0 "$qemu_pid" 2>/dev/null; then
                wait "$qemu_pid" 2>/dev/null
                # Another process took the port first: try another.
                grep -qi 'address already in use' "$log" && continue 2
                echo "#   QEMU exited during boot:" >&2
                sed 's/^/#     /' "$log" | tail -20 >&2
                return 1
            fi
            sleep 0.05
        done
        echo "#   the board did not come up within 20 s:" >&2
        sed 's/^/#     /' "$log" | tail -20 >&2
        qemu_kill
        return 1
    done
    echo "#   no free TCP port for QEMU's UART" >&2
    return 1
}

# qemu_kill: cuts the board's power (SIGKILL: QEMU stops at once; the flash
# file keeps every store made so far).
qemu_kill() {
    if [[ -n ${qemu_pid:-} ]]; then
        kill -KILL "$qemu_pid" 2>/dev/null
        wait "$qemu_pid" 2>/dev/null
        qemu_pid=""
    fi
    return 0
}

# qemu_wait_exit SECONDS: waits for QEMU to exit by itself (a power cut the
# firmware injected); 0 when it did, else kills it and fails.
qemu_wait_exit() {
    local i
    for ((i = 0; i < $1 * 20; i++)); do
        if ! kill -0 "$qemu_pid" 2>/dev/null; then
            wait "$qemu_pid" 2>/dev/null
            qemu_pid=""
            return 0
        fi
        sleep 0.05
    done
    qemu_kill
    return 1
}
