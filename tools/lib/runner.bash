# shellcheck shell=bash disable=SC2154,SC2034
# (SC2154/SC2034: runner_name, runner_tier, runner, elf, target_dir and
# board_dir are shared with the caller.)
#
# Shared helpers for the tier runners (tools/run-qemu, tools/run-hw).
# Source it; it defines functions and a few variables and runs nothing.
#
# Callers set before sourcing:
#   runner_name   prefix for messages, e.g. "run-qemu"
#   runner_tier   table in runners.toml, e.g. "qemu" or "hw"
# Provides:
#   root, config  repo root and runners.toml path
#
# Environment overrides, per tier first (TIER = QEMU or HW):
#   MICRORAKU_<TIER>_RUNNER, then MICRORAKU_RUNNER if it names a runner of
#     this tier (see pick_runner), then runners.toml
#   MICRORAKU_<TIER>_TIMEOUT, then MICRORAKU_TIMEOUT, then runners.toml
#   MICRORAKU_<TIER>_PROFILE, then MICRORAKU_PROFILE, then runners.toml

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
config="$root/runners.toml"

# die MESSAGE [DETAIL...]: TAP consumers see the bail-out on stdout; humans
# get the detail lines on stderr. Exit status 2 = could not run at all.
die() {
    echo "Bail out! $runner_name: $1"
    [[ $# -gt 1 ]] && printf '%s\n' "${@:2}" >&2
    exit 2
}

# local_runners_file: the machine's runners.local.toml: MICRORAKU_RUNNERS_LOCAL,
# else this checkout's, else the main worktree's (a git worktree has no copy
# of the untracked file, and its run must name the same boards, and so take
# the same board locks, as the main checkout's).
local_runners_file() {
    if [[ -n ${MICRORAKU_RUNNERS_LOCAL:-} ]]; then
        echo "$MICRORAKU_RUNNERS_LOCAL"
    elif [[ -f $root/runners.local.toml ]]; then
        echo "$root/runners.local.toml"
    else
        local common
        common="$(git -C "$root" rev-parse --path-format=absolute --git-common-dir 2>/dev/null || true)"
        if [[ -n $common && -f ${common%/.git}/runners.local.toml ]]; then
            echo "${common%/.git}/runners.local.toml"
        else
            echo "$root/runners.local.toml"
        fi
    fi
}

# config_files: the files toml_get and toml_subtables read, one per line:
# for runners.toml, the machine's untracked runners.local.toml first
# (local_runners_file), so its values win; for any other $config, that
# file alone.
config_files() {
    local local_file
    local_file="$(local_runners_file)"
    if [[ $config == "$root/runners.toml" && -f $local_file ]]; then
        echo "$local_file"
    fi
    if [[ -f $config ]]; then echo "$config"; fi
    return 0
}

# toml_get TABLE KEY: prints the value of KEY in [TABLE] (quotes stripped),
# from the first of config_files that has it; fails when none has. Understands
# the flat TOML subset documented at the top of runners.toml.
toml_get() {
    local f
    while read -r f; do
        toml_get_in "$f" "$1" "$2" && return 0
    done < <(config_files)
    return 1
}

# toml_get_in FILE TABLE KEY: toml_get for one file.
toml_get_in() {
    awk -v table="$2" -v key="$3" '
        /^[[:space:]]*\[/ {
            t = $0
            sub(/^[[:space:]]*\[[[:space:]]*/, "", t)
            sub(/[[:space:]]*\].*$/, "", t)
            current = t
            next
        }
        current == table {
            line = $0
            sub(/^[[:space:]]+/, "", line)
            k = line
            sub(/[[:space:]]*=.*$/, "", k)
            if (k != key || line !~ /=/) next
            v = line
            sub(/^[^=]*=[[:space:]]*/, "", v)
            if (v ~ /^"/) { sub(/^"/, "", v); sub(/".*$/, "", v) }
            else          { sub(/[[:space:]]*(#.*)?$/, "", v) }
            print v
            found = 1
            exit
        }
        END { exit !found }' "$1"
}

# budget_of BOARD TABLE.KEY: its value in boards/BOARD/budgets.toml, else in
# the root budgets.toml ("" if absent; ADR 0024 D2); TABLE may be dotted
# (`hw.pico2.KEY`: KEY in [hw.pico2]).
budget_of() {
    local f
    for f in "$root/boards/$1/budgets.toml" "$root/budgets.toml"; do
        [[ -f $f ]] && toml_get_in "$f" "${2%.*}" "${2##*.}" && return 0
    done
    return 0
}

# toml_subtables PREFIX: prints NAME for every [PREFIX.NAME] table of
# config_files, once each, in order (runners.toml's after the local file's).
toml_subtables() {
    local -a files
    mapfile -t files < <(config_files)
    [[ ${#files[@]} -gt 0 ]] || return 0
    awk -v prefix="$1." '
        /^[[:space:]]*\[/ {
            t = $0
            sub(/^[[:space:]]*\[[[:space:]]*/, "", t)
            sub(/[[:space:]]*\].*$/, "", t)
            if (index(t, prefix) == 1 && !seen[t]++) print substr(t, length(prefix) + 1)
        }' "${files[@]}"
}

# setting KEY DEFAULT: the value in this tier's table, or DEFAULT when absent.
setting() {
    toml_get "$runner_tier" "$1" || echo "$2"
}

# tier_env KEY: prints the environment override for this tier's KEY:
# MICRORAKU_<TIER>_<KEY> (e.g. MICRORAKU_QEMU_TIMEOUT), else the shared
# MICRORAKU_<KEY>. Fails when neither is set. Not used for RUNNER, whose
# shared variable is only honoured when it names a runner of this tier
# (see pick_runner).
tier_env() {
    local tier_var="MICRORAKU_${runner_tier^^}_$1" shared_var="MICRORAKU_$1"
    if [[ -n ${!tier_var:-} ]]; then
        echo "${!tier_var}"
    elif [[ -n ${!shared_var:-} ]]; then
        echo "${!shared_var}"
    else
        return 1
    fi
}

# pick_runner DEFAULT KNOWN...: sets `runner` for this tier. Precedence:
#   1. MICRORAKU_<TIER>_RUNNER (must be one of KNOWN, else die);
#   2. MICRORAKU_RUNNER, when it is one of KNOWN; a runner of another tier
#      (MICRORAKU_RUNNER=picotool exported for tier 2) is ignored with a
#      warning on stderr, so one exported variable cannot break every tier;
#   3. `runner` in this tier's runners.toml table, else DEFAULT.
pick_runner() {
    local default="$1" tier_var="MICRORAKU_${runner_tier^^}_RUNNER"
    shift
    local known=" $* "
    if [[ -n ${!tier_var:-} ]]; then
        runner="${!tier_var}"
        [[ $known == *" $runner "* ]] ||
            die "unknown $runner_tier runner '$runner' in $tier_var" "known $runner_tier runners: $*"
        return
    fi
    if [[ -n ${MICRORAKU_RUNNER:-} ]]; then
        if [[ $known == *" $MICRORAKU_RUNNER "* ]]; then
            runner="$MICRORAKU_RUNNER"
            return
        fi
        echo "$runner_name: ignoring MICRORAKU_RUNNER=$MICRORAKU_RUNNER (not a $runner_tier runner: $*; set $tier_var to override this tier)" >&2
    fi
    runner="$(setting runner "$default")"
    [[ $known == *" $runner "* ]] ||
        die "unknown $runner_tier runner '$runner' in runners.toml [$runner_tier]" "known $runner_tier runners: $*"
}

# require TOOL...: dies unless every TOOL is on PATH.
require() {
    local tool
    for tool in "$@"; do
        command -v "$tool" >/dev/null ||
            die "$tool not found on PATH" "enter the dev shell (nix develop, or direnv allow) or install $tool"
    done
}

# port_target_dir PORT_DIR: the cargo target directory a port build uses:
# $CARGO_TARGET_DIR (made absolute) or the port's own `target/`.
port_target_dir() {
    local dir="${CARGO_TARGET_DIR:-$1/target}"
    [[ $dir == /* ]] || dir="$PWD/$dir"
    echo "$dir"
}

# build_port PORT_DIR BIN TARGET PROFILE [CARGO_ARG...]: cargo-builds a port
# workspace (extra arguments go to `cargo build`, e.g. `--workspace`) and
# sets `elf` to the built binary and `target_dir` to its target directory.
build_port() {
    local port_dir="$1" bin="$2" target="$3" profile="$4"
    shift 4
    target_dir="$(port_target_dir "$port_dir")"
    local profile_dir="$profile"
    [[ $profile == dev ]] && profile_dir=debug
    require cargo
    # The root justfile exports RUSTFLAGS for mold on the host; it would
    # replace the port's target flags, so port builds never inherit it.
    # The target is always passed: ports/rp2 has no default target (one
    # workspace, two chips: ADR 0014).
    if ! (cd "$port_dir" && unlock_children && env -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS \
        CARGO_TARGET_DIR="$target_dir" cargo build --quiet --profile "$profile" --target "$target" "$@" >&2); then
        die "cargo build failed in ${port_dir#"$root"/}"
    fi
    elf="$target_dir/$target/$profile_dir/$bin"
}

# board_target_dir PORT_DIR BOARD CHIP [TOOLCHAIN]: sets `board_dir` to the
# cargo target directory of one board's firmware builds (ADR 0024 D4), by
# MICRORAKU_TARGET_SPLIT (anything else dies, so it is not called in a
# command substitution):
#   board (the default)  <port target>/board/BOARD: boards build in parallel
#   chip                 <port target>/chip/CHIP: the boards of a chip share
#                        one directory (and its lock)
#   port                 <port target> as before ADR 0024; the esp
#                        toolchain's builds (TOOLCHAIN esp) in its `xtensa`
# where <port target> is port_target_dir's. The S3 is a chip of its own, so
# the esp toolchain's artifacts never share a directory with the stable
# compiler's in any split.
board_target_dir() {
    local port_dir="$1" board="$2" chip="$3" toolchain="${4:-stable}" base
    base="$(port_target_dir "$port_dir")"
    case ${MICRORAKU_TARGET_SPLIT:-board} in
        board) board_dir="$base/board/$board" ;;
        chip) board_dir="$base/chip/$chip" ;;
        port)
            board_dir="$base"
            [[ $toolchain != esp ]] || board_dir="$base/xtensa"
            ;;
        *) die "MICRORAKU_TARGET_SPLIT must be board, chip or port, got '${MICRORAKU_TARGET_SPLIT}'" ;;
    esac
}

# unlock_children: in a subshell that runs cargo, closes the build lock's
# file descriptor (build_lock), so no daemon cargo starts (an sccache
# server) inherits it and holds the lock after the build; the shell that
# took the lock still holds it.
unlock_children() {
    [[ -z ${build_lock_fd:-} ]] || exec {build_lock_fd}>&-
}

# build_lock_file DIR: the build lock of the target directory DIR.
build_lock_file() {
    echo "$1/.microraku-build.lock"
}

# build_lock DIR: waits for the build lock of the target directory DIR
# (build_lock_file, flock) and holds it until this shell exits:
# the build, the copy of cargo's one binary name to the board's, and the
# checks and images made from that copy run under it, so two builds that
# share DIR (two runs of one board, or two boards of a chip under
# MICRORAKU_TARGET_SPLIT=chip) never copy each other's ELF. Taking the lock
# of the directory already held is a no-op.
build_lock() {
    local dir="$1"
    [[ ${build_lock_dir:-} == "$dir" ]] && return 0
    [[ -z ${build_lock_dir:-} ]] || die "build_lock: already holding $build_lock_dir"
    require flock
    mkdir -p "$dir"
    exec {build_lock_fd}>>"$(build_lock_file "$dir")"
    flock "$build_lock_fd" || die "flock $(build_lock_file "$dir") failed"
    build_lock_dir="$dir"
}

# build_board PORT_DIR TARGET_DIR BIN COPY TARGET PROFILE [CARGO_ARG...]:
# build_port into TARGET_DIR (board_target_dir's) under its build lock, then
# copies cargo's BIN to COPY next to it (the board's file name, which `xtask
# budgets` measures); sets `elf` to the copy and `target_dir`. The lock
# stays held until the shell exits (build_lock).
build_board() {
    local port_dir="$1" dir="$2" bin="$3" copy="$4"
    shift 4
    build_lock "$dir"
    CARGO_TARGET_DIR="$dir" build_port "$port_dir" "$bin" "$@"
    cp "$elf" "$(dirname "$elf")/$copy"
    elf="$(dirname "$elf")/$copy"
}

# sysroot_llvm_tool NAME: prints the path of the Rust toolchain's llvm-NAME
# (llvm-tools component), which rustup and the Nix toolchain ship in the
# sysroot without putting it on PATH. Fails when there is none.
sysroot_llvm_tool() {
    local sysroot host t
    command -v rustc >/dev/null || return 1
    sysroot="$(rustc --print sysroot 2>/dev/null)" || return 1
    host="$(rustc -vV 2>/dev/null | sed -n 's/^host: //p')"
    t="$sysroot/lib/rustlib/$host/bin/llvm-$1"
    [[ -n $sysroot && -x $t ]] || return 1
    echo "$t"
}

# find_readelf: sets the array `readelf_cmd` to a command that prints GNU
# readelf-style tables (binutils readelf reads any ELF machine), or fails.
find_readelf() {
    local t
    for t in readelf llvm-readelf; do
        command -v "$t" >/dev/null && { readelf_cmd=("$t"); return 0; }
    done
    t="$(sysroot_llvm_tool readobj)" || return 1
    readelf_cmd=("$t" --elf-output-style=GNU)
}

# elf_report ELF: prints the firmware's size and RAM-placed-code metrics as
# TAP comments. Classifies by ELF program headers and symbols, never by
# section flags: a `.data` holding only RAM-placed code is flagged AX, and
# Berkeley `size` would count it as text.
#
# - flash-bytes: FileSiz summed over PT_LOAD segments (everything that is
#   programmed, including the load image of `.data`).
# - ram-static-bytes: MemSiz of the PT_LOAD segments that live in RAM: those
#   copied there at reset (VirtAddr != PhysAddr: `.data`) and those with no
#   file image (`.bss`, `.uninit`, so the static heap too).
# - ram-code-bytes: size of the functions between cortex-m-rt's `__sdata`
#   and `__edata`, i.e. code copied to SRAM (`vm::run_slice`, whatever is
#   inlined into it, and linker thunks). Part of ram-static-bytes.
# - ram-func-flash-calls: functions in flash that RAM-placed code calls
#   directly. Flash is out of `bl` range from SRAM, so the linker routes each
#   such target through one long-branch thunk placed next to the caller (lld:
#   `__*LongThunk_<target>`; GNU ld: `<target>_veneer`). Every one is a flash
#   (XIP cache) access on the interpreter's hot path; the targets follow as
#   `# ram-func-flash-call: <symbol>` lines (mangled here; report_firmware
#   demangles them). Indirect calls are not counted. RISC-V has no thunks:
#   a call from RAM to flash is an `auipc`/`jalr` pair to the function
#   itself, so report_firmware finds those by disassembly
#   (riscv_ram_targets) and passes them as TARGETS, a file of mangled
#   names, one per line.
# - ram-data-bss-bytes: `.data` + `.bss`, the statics without the static
#   heaps in `.uninit` (budgets.toml [ram] <board>_static_bytes).
# - ram-thread-stack-bytes: the stack thread mode runs on (the runtime,
#   the VM, the compiler): `__microraku_thread_stack_bottom` .. `_top` where
#   the firmware has split stacks (the RP2040), else cortex-m-rt's
#   `_stack_end` .. `_stack_start` (budgets.toml [ram]
#   <board>_thread_stack_min). Absent when the ELF has neither pair.
# - sections: NAME=BYTES for every allocated, non-empty section.
elf_report() {
    "${readelf_cmd[@]}" --section-headers --program-headers --symbols --wide "$1" 2>/dev/null |
        awk -v targets_file="${2:-}" '
        function hex(s,   i, n) {
            sub(/^0[xX]/, "", s)
            n = 0
            for (i = 1; i <= length(s); i++)
                n = n * 16 + index("0123456789abcdef", tolower(substr(s, i, 1))) - 1
            return n
        }
        # readelf prints symbol sizes in decimal, or in hex when they are large.
        function num(s) { return s ~ /^0[xX]/ ? hex(s) : s + 0 }
        /^[[:space:]]*Section Headers:/   { mode = "sec"; next }
        /^[[:space:]]*Program Headers:/   { mode = "ph"; next }
        /^[[:space:]]*Symbol table /      { mode = "sym"; next }
        /^[[:space:]]*Section to Segment/ { mode = ""; next }
        mode == "ph" && $1 == "LOAD" {
            # Type Offset VirtAddr PhysAddr FileSiz MemSiz Flg Align
            vaddr = hex($3); paddr = hex($4); filesz = hex($5); memsz = hex($6)
            loads++
            flash += filesz
            if (vaddr != paddr || filesz == 0) ram += memsz
            else if (memsz > filesz) ram += memsz - filesz
        }
        mode == "sec" && /^[[:space:]]*\[[[:space:]]*[0-9]+\]/ {
            sub(/^[[:space:]]*\[[[:space:]]*[0-9]+\][[:space:]]*/, "")
            # Name Type Addr Off Size ES Flg Lk Inf Al (Flg may be empty)
            if (NF >= 10 && $7 ~ /A/ && hex($5) > 0)
                sections = sections " " $1 "=" hex($5)
            if ($1 == ".data" || $1 == ".bss") data_bss += hex($5)
        }
        mode == "sym" && /^[[:space:]]*[0-9]+:/ {
            # Num Value Size Type Bind Vis Ndx Name
            if ($8 == "__sdata") sdata = hex($2)
            else if ($8 == "__edata") edata = hex($2)
            else if ($8 == "_rwtext_start") rwstart = hex($2) + 1
            else if ($8 == "_rwtext_end") rwend = hex($2) + 1
            else if ($8 == "_stack_start") stack_start = hex($2) + 1
            else if ($8 == "_stack_end") stack_end = hex($2) + 1
            else if ($8 == "__microraku_thread_stack_bottom") thread_bottom = hex($2) + 1
            else if ($8 == "__microraku_thread_stack_top") thread_top = hex($2) + 1
            else if ($4 == "FUNC") {
                nf++
                faddr[nf] = hex($2); fsize[nf] = num($3); fname[nf] = $8
            }
        }
        END {
            if (!loads) exit 1
            # esp-hal (ADR 0018): RAM code is `.rwtext` (its __sdata and
            # __edata are absolute zeros).
            if (rwstart && rwend) { sdata = rwstart - 1; edata = rwend - 1 }
            for (i = 1; i <= nf; i++) {
                a = faddr[i] - faddr[i] % 2   # clear the Thumb bit
                if (a < sdata || a >= edata) continue
                code += fsize[i]
                t = fname[i]
                if (t ~ /LongThunk_/)    sub(/^.*LongThunk_/, "", t)
                else if (t ~ /_veneer$/) sub(/_veneer$/, "", t)
                else continue
                calls++
                targets = targets "# ram-func-flash-call: " t "\n"
            }
            if (targets_file != "") {
                while ((getline t < targets_file) > 0) {
                    calls++
                    targets = targets "# ram-func-flash-call: " t "\n"
                }
            }
            print "# flash-bytes: " flash
            print "# ram-static-bytes: " ram
            print "# ram-code-bytes: " code + 0
            print "# ram-func-flash-calls: " calls + 0
            printf "%s", targets
            print "# ram-data-bss-bytes: " data_bss + 0
            # (Symbol values are stored + 1, so 0 means absent.)
            if (thread_bottom && thread_top)
                print "# ram-thread-stack-bytes: " thread_top - thread_bottom
            else if (stack_end && stack_start)
                print "# ram-thread-stack-bytes: " stack_start - stack_end
            print "# sections:" sections
        }'
}

# demangle_report: copies stdin to stdout, rewriting the symbol of every
# `# ram-func-flash-call: SYM` line to its Rust path without the hash and the
# LTO clone suffix (`_ZN7vm_core2vm2Vm5alloc17h…E.12` becomes
# `vm_core::vm::Vm::alloc`), so names are stable from build to build and can
# be allow-listed. It decodes Rust's legacy symbol mangling (rustc's default:
# `_ZN` + length-prefixed path components + `E`, with `$LT$`-style escapes)
# itself, in awk, so the check needs no c++filt; its output equals
# `c++filt` + hash stripping (checked on every function symbol of the
# firmware by tools/test-run-qemu). Rust 1.95's prebuilt `core` and `alloc`
# use v0 mangling (`_R…`), which it decodes too, as c++filt prints it
# without the crate disambiguators (`_RNvNtCs…_4core9panicking18panic_bounds_check`
# becomes `core::panicking::panic_bounds_check`, an inherent impl
# `<alloc::vec::Vec<_, _>>::remove::assert_failed`): paths, impls, generic
# arguments, backrefs and the common types, but not lifetimes, consts,
# closures, `dyn` or `fn` types (also checked against c++filt there). A
# symbol it cannot decode passes unchanged, and tools/run-qemu fails on any
# such name left.
# With the argument `all`, every input line is a symbol to demangle.
demangle_report() {
    awk '
        function hexval(s,   i, n) {
            n = 0
            for (i = 1; i <= length(s); i++)
                n = n * 16 + index("0123456789abcdef", tolower(substr(s, i, 1))) - 1
            return n
        }
        # One path component: `$XX$` escapes, `..` for `::`, and the `_`
        # rustc puts before a component that starts with `$`. "" when
        # malformed.
        function unescape(s,   out, i, c, j, code) {
            if (substr(s, 1, 2) == "_$") s = substr(s, 2)
            out = ""
            i = 1
            while (i <= length(s)) {
                c = substr(s, i, 1)
                if (c == "$") {
                    j = index(substr(s, i + 1), "$")
                    if (j == 0) return ""
                    code = substr(s, i + 1, j - 1)
                    if (code in esc) out = out esc[code]
                    else if (code ~ /^u[0-9a-f]+$/) out = out sprintf("%c", hexval(substr(code, 2)))
                    else return ""
                    i += j + 1
                } else if (c == "." && substr(s, i + 1, 1) == ".") {
                    out = out "::"
                    i += 2
                } else {
                    out = out c
                    i++
                }
            }
            return out
        }
        # Rust v0 mangling (`_R…`; the prebuilt core and alloc of Rust 1.95 use
        # it, and the esp toolchain, a nightly, mangles everything so: the S3
        # firmware), read at V[P] with P advancing. Each v0_* function
        # returns "" for what it does not decode (lifetimes, consts other
        # than integers, special namespaces other than closures, `dyn`, `fn`
        # types, punycode identifiers).
        # A base-62 number ending in `_` ("_" is 0, else the value of the digits
        # + 1); -1 when malformed.
        function v0_b62(   c, n, d) {
            if (substr(V, P, 1) == "_") { P++; return 0 }
            n = 0
            while ((c = substr(V, P, 1)) != "_") {
                d = index(B62, c) - 1
                if (c == "" || d < 0) return -1
                n = n * 62 + d
                P++
            }
            P++
            return n + 1
        }
        # An optional disambiguator (`s` + base-62), which the output omits.
        function v0_dis() {
            if (substr(V, P, 1) != "s") return 1
            P++
            return v0_b62() >= 0
        }
        # An identifier: disambiguator, decimal length, the `_` rustc writes
        # when the bytes start with `_` or a digit, the bytes.
        function v0_ident(   len, id) {
            if (!v0_dis()) return ""
            if (!match(substr(V, P), /^[0-9]+/)) return ""
            len = substr(V, P, RLENGTH) + 0
            P += RLENGTH
            if (substr(V, P, 1) == "_") P++
            if (len == 0 || P + len - 1 > length(V)) return ""
            id = substr(V, P, len)
            P += len
            return id
        }
        # `B` + base-62: the path or type encoded at that earlier offset.
        function v0_backref(want_type, in_value,   n, save, out) {
            P++
            n = v0_b62()
            if (n < 0 || n + 1 >= P - 1) return ""
            save = P
            P = n + 1
            out = want_type ? v0_type() : v0_path(in_value)
            P = save
            return out
        }
        # A path. In value position (the symbol itself) generic arguments
        # print as `::<…>`, in a type as `<…>`.
        function v0_path(in_value,   c, inner, id, t, tr, args, a, n) {
            c = substr(V, P, 1)
            if (c == "C") { P++; return v0_ident() }
            # A closure, as c++filt prints it: `{closure#N}`, N the
            # disambiguator (0 without one).
            if (c == "N" && substr(V, P + 1, 1) == "C") {
                P += 2
                if ((inner = v0_path(in_value)) == "") return ""
                n = 0
                if (substr(V, P, 1) == "s") {
                    P++
                    if ((n = v0_b62()) < 0) return ""
                    n++
                }
                if (substr(V, P, 1) != "0") return ""
                P++
                return inner "::{closure#" n "}"
            }
            if (c == "N") {
                if (substr(V, P + 1, 1) !~ /^[a-z]$/) return ""
                P += 2
                if ((inner = v0_path(in_value)) == "") return ""
                if ((id = v0_ident()) == "") return ""
                return inner "::" id
            }
            # Inherent impl `<T>`, trait impl `<T as Trait>` (the impl path
            # is skipped), `<T as Trait>` without an impl.
            if (c == "M" || c == "X") {
                P++
                if (!v0_dis() || v0_path(0) == "") return ""
            } else if (c == "Y") {
                P++
            }
            if (c == "M" || c == "X" || c == "Y") {
                if ((t = v0_type()) == "") return ""
                if (c == "M") return "<" t ">"
                if ((tr = v0_path(0)) == "") return ""
                return "<" t " as " tr ">"
            }
            if (c == "I") {
                P++
                if ((inner = v0_path(in_value)) == "") return ""
                args = ""
                while (substr(V, P, 1) != "E") {
                    if (substr(V, P, 1) ~ /^L?$/) return ""
                    if (substr(V, P, 1) == "K") {
                        P++
                        if ((a = v0_const()) == "") return ""
                    } else if ((a = v0_type()) == "") return ""
                    args = args (args == "" ? "" : ", ") a
                }
                P++
                return inner (in_value ? "::" : "") "<" args ">"
            }
            if (c == "B") return v0_backref(0, in_value)
            return ""
        }
        # A const generic argument: an integer as c++filt prints it
        # (`2: usize`); "" for any other.
        function v0_const(   c, neg, hx) {
            c = substr(V, P, 1)
            if (index("ahtmyojslxni", c) == 0 || c == "") return ""
            P++
            neg = ""
            if (substr(V, P, 1) == "n") { neg = "-"; P++ }
            if (!match(substr(V, P), /^[0-9a-f]*_/)) return ""
            hx = substr(V, P, RLENGTH - 1)
            P += RLENGTH
            return neg hexval(hx) ": " V0BASIC[c]
        }
        function v0_type(   c, t, n, out) {
            c = substr(V, P, 1)
            if (c in V0BASIC) { P++; return V0BASIC[c] }
            if (c == "R" || c == "Q" || c == "P" || c == "O" || c == "S") {
                P++
                if (substr(V, P, 1) == "L" || (t = v0_type()) == "") return ""
                if (c == "S") return "[" t "]"
                return (c == "R" ? "&" : c == "Q" ? "&mut " : c == "P" ? "*const " : "*mut ") t
            }
            if (c == "T") {
                P++
                out = ""
                n = 0
                while (substr(V, P, 1) != "E") {
                    if (substr(V, P, 1) == "" || (t = v0_type()) == "") return ""
                    out = out (n++ ? ", " : "") t
                }
                P++
                return "(" out (n == 1 ? "," : "") ")"
            }
            if (c == "B") return v0_backref(1, 0)
            return v0_path(0)
        }
        # A v0-mangled symbol as c++filt prints it, without the crate
        # disambiguators (`core[7228c75251ed0bdb]`); anything it cannot
        # decode unchanged.
        function demangle_v0(sym,   name) {
            V = substr(sym, 3)
            P = 1
            if (substr(V, 1, 1) ~ /[0-9]/ || (name = v0_path(1)) == "") return sym
            # An optional instantiating crate, then an optional LLVM suffix.
            if (substr(V, P, 1) ~ /^[CNMXYIB]$/ && v0_path(0) == "") return sym
            if (substr(V, P) !~ /^(\.[0-9A-Za-z_.$]+)?$/) return sym
            return name
        }
        # A legacy-mangled symbol as a path without its hash; a v0 one
        # (demangle_v0); anything else unchanged.
        function demangle(sym,   rest, n, len, comp, parts, k, d, name) {
            if (substr(sym, 1, 2) == "_R") return demangle_v0(sym)
            if (substr(sym, 1, 3) != "_ZN") return sym
            rest = substr(sym, 4)
            n = 0
            while (match(rest, /^[0-9]+/)) {
                len = substr(rest, 1, RLENGTH) + 0
                comp = substr(rest, RLENGTH + 1, len)
                if (length(comp) != len) return sym
                parts[++n] = comp
                rest = substr(rest, RLENGTH + 1 + len)
            }
            # `E`, then an optional LTO/clone suffix such as `.12`.
            if (n == 0 || rest !~ /^E(\.[0-9A-Za-z_.$]+)?$/) return sym
            if (n > 1 && parts[n] ~ /^h[0-9a-f]+$/ && length(parts[n]) == 17) n--
            name = ""
            for (k = 1; k <= n; k++) {
                d = unescape(parts[k])
                if (d == "") return sym
                name = name (k > 1 ? "::" : "") d
            }
            return name
        }
        BEGIN {
            esc["SP"] = "@"; esc["BP"] = "*"; esc["RF"] = "&"; esc["LT"] = "<"
            esc["GT"] = ">"; esc["LP"] = "("; esc["RP"] = ")"; esc["C"] = ","
            B62 = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"
            split("a i8 b bool c char d f64 e str f f32 h u8 i isize j usize l i32 m u32 n i128 o u128 s i16 t u16 u () x i64 y u64 z ! p _", bt, " ")
            for (k = 1; k < 44; k += 2) V0BASIC[bt[k]] = bt[k + 1]
            prefix = "# ram-func-flash-call: "
        }
        index($0, prefix) == 1 {
            print prefix demangle(substr($0, length(prefix) + 1))
            next
        }
        # `demangle_report all`: every line is a symbol (tools/test-run-qemu).
        mode == "all" { print demangle($0); next }
        { print }' mode="${1:-report}"
}

# report_firmware ELF: TAP comments naming the artifact, then elf_report's
# size metrics (flash-bytes, ram-static-bytes, ram-code-bytes,
# ram-func-flash-calls, sections), which budgets and humans read.
report_firmware() {
    local -a readelf_cmd
    local targets=""
    echo "# firmware: ${1#"$root"/}"
    if ! find_readelf; then
        echo "# size: unknown (no readelf, llvm-readelf or Rust llvm-tools found)"
        return 0
    fi
    if elf_is_riscv "$1"; then
        targets="$(mktemp "${TMPDIR:-/tmp}/ram-targets.XXXXXX")"
        if ! riscv_ram_targets "$1" >"$targets"; then
            echo "# ram-func-flash-call: (no llvm-objdump: the RISC-V RAM-placement check cannot run)"
        fi
    elif elf_is_xtensa "$1"; then
        targets="$(mktemp "${TMPDIR:-/tmp}/ram-targets.XXXXXX")"
        if ! xtensa_ram_scan "$1" calls >"$targets"; then
            echo "# ram-func-flash-call: (no .rwtext, or a RAM function did not decode: the Xtensa RAM-placement check cannot run)"
        fi
    fi
    if ! (set -o pipefail; elf_report "$1" "$targets" | demangle_report); then
        echo "# size: unknown (could not read the ELF program headers)"
    fi
    [[ -z $targets ]] || rm -f "$targets"
}

# elf_is_riscv ELF: true for a RISC-V ELF (readelf_cmd set).
elf_is_riscv() {
    "${readelf_cmd[@]}" --file-header "$1" 2>/dev/null | grep -Eq '^[[:space:]]*Machine:[[:space:]]+RISC-V'
}

# riscv_ram_syms ELF: writes to stdout the symbol facts the RISC-V RAM
# checks use (readelf_cmd set): `func ADDR NAME SIZE` per function, then
# `sdata`/`edata` lines bounding the RAM code: `__sdata`..`__edata`, or
# esp-hal's `_rwtext_start`..`_rwtext_end` when the ELF has them (the ESP
# firmware's `.rwtext`, ADR 0018 D12).
riscv_ram_syms() {
    "${readelf_cmd[@]}" --symbols --wide "$1" 2>/dev/null | awk '
        function hex(s,   i, n) {
            sub(/^0[xX]/, "", s)
            n = 0
            for (i = 1; i <= length(s); i++)
                n = n * 16 + index("0123456789abcdef", tolower(substr(s, i, 1))) - 1
            return n
        }
        # readelf prints symbol sizes in decimal, or in hex when they are large.
        function num(s) { return s ~ /^0[xX]/ ? hex(s) : s + 0 }
        /^[[:space:]]*[0-9]+:/ {
            if ($8 == "__sdata") sdata = hex($2)
            else if ($8 == "__edata") edata = hex($2)
            else if ($8 == "_rwtext_start") rwstart = hex($2) + 1
            else if ($8 == "_rwtext_end") rwend = hex($2) + 1
            else if ($4 == "FUNC") print "func", hex($2), $8, num($3)
        }
        END {
            if (rwstart && rwend) { sdata = rwstart - 1; edata = rwend - 1 }
            print "sdata", sdata + 0
            print "edata", edata + 0
        }'
}

# riscv_ram_disasm ELF SYMS [NAME_ERE]: the RAM functions of a RISC-V ELF
# (those riscv_ram_syms's SYMS file places in RAM; with NAME_ERE, only
# those whose mangled name matches it) disassembled with llvm-objdump, one
# function at a time by its address range (a symbol inside one, such as
# the linker's `__global_pointer$` 2 KiB into `.data`, must not end its
# disassembly, as `--disassemble-symbols` would), each after a line
# `== NAME`. Fails without llvm-objdump.
riscv_ram_disasm() {
    local objdump lo hi name
    objdump="$(command -v llvm-objdump || sysroot_llvm_tool objdump)" || return 1
    while read -r lo hi name; do
        echo "== $name"
        "$objdump" -d --no-show-raw-insn --start-address="$lo" --stop-address="$hi" "$1" 2>/dev/null
    done < <(awk -v re="${3:-.}" '
        $1 == "sdata" { s = $2 } $1 == "edata" { e = $2 }
        $1 == "func" { a[++n] = $2; m[n] = $3; z[n] = $4 }
        END {
            for (i = 1; i <= n; i++)
                if (a[i] >= s && a[i] < e && m[i] ~ re) printf "0x%x 0x%x %s\n", a[i], a[i] + z[i], m[i]
        }' "$2")
}

# riscv_ram_targets ELF [NAME_ERE]: the functions outside RAM that the
# RAM-placed functions of a RISC-V ELF (with NAME_ERE, only those whose
# mangled name matches it) call or jump to (mangled, once each): every
# `jal`/`jalr`/`j`/`jr` in riscv_ram_disasm's output whose target
# llvm-objdump names (`<symbol>` or `<symbol+0x…>`; an `auipc`/`jalr` pair
# is resolved to its target), kept when that symbol's address is outside
# the RAM range (ADR 0018 D12). Indirect calls through a register are not
# named, so not counted, as on Arm. Fails without llvm-objdump
# (readelf_cmd set).
riscv_ram_targets() {
    local syms
    command -v llvm-objdump >/dev/null || sysroot_llvm_tool objdump >/dev/null || return 1
    syms="$(mktemp "${TMPDIR:-/tmp}/ram-syms.XXXXXX")"
    riscv_ram_syms "$1" >"$syms"
    riscv_ram_disasm "$1" "$syms" "${2:-}" |
        awk '
            FILENAME == ARGV[1] {
                if ($1 == "sdata") s = $2
                else if ($1 == "edata") e = $2
                else if ($1 == "func") a[$3] = $2
                next
            }
            $2 ~ /^(jal|jalr|j|jr|c\.j|c\.jal)$/ && match($0, /<[^>]+>$/) {
                t = substr($0, RSTART + 1, RLENGTH - 2)
                sub(/\+0x[0-9a-f]+$/, "", t)
                if ((t in a) && (a[t] < s || a[t] >= e) && !(t in seen)) {
                    seen[t] = 1
                    print t
                }
            }' "$syms" -
    rm -f "$syms"
}

# riscv_flash_jump_tables ELF: the RAM functions of a RISC-V ESP firmware
# that dispatch through a jump table in flash (mangled, once each): an
# indirect `jr` (not `ret`) whose last 8 instructions load (`lw`) from an
# address a `lui` built in a flash window (`0x3C00_0000`-`0x3E00_0000`,
# the data views, or `0x4200_0000`-`0x4400_0000`, the instruction views of
# the C3, C6 and S3). LLVM puts a function's jump tables in its own
# `.rodata.<symbol>` section, which stays in flash unless the linker
# script moves it (ports/esp/build.rs's `rwdata_hook.x` does for the
# interpreter loop): every dispatch through it is then a read through the
# flash cache on the hot path (docs/design.md, "Interpreter placement").
# Fails without llvm-objdump (readelf_cmd set).
riscv_flash_jump_tables() {
    local syms
    command -v llvm-objdump >/dev/null || sysroot_llvm_tool objdump >/dev/null || return 1
    syms="$(mktemp "${TMPDIR:-/tmp}/ram-syms.XXXXXX")"
    riscv_ram_syms "$1" >"$syms"
    riscv_ram_disasm "$1" "$syms" |
        awk '
            function hex(s,   i, n) {
                sub(/^0[xX]/, "", s)
                n = 0
                for (i = 1; i <= length(s); i++)
                    n = n * 16 + index("0123456789abcdef", tolower(substr(s, i, 1))) - 1
                return n
            }
            /^== / { fn = $2; lui_at = -100; lw_at = -100; k = 0; next }
            $2 == "lui" && $NF ~ /^0x/ {
                v = hex($NF) * 4096
                if ((v >= 1006632960 && v < 1040187392) || (v >= 1107296256 && v < 1140850688))
                    lui_at = k
            }
            $2 == "lw" && k - lui_at <= 8 { lw_at = k }
            $2 == "jr" && $3 != "ra" && k - lui_at <= 8 && lw_at > lui_at && !(fn in seen) {
                seen[fn] = 1
                print fn
            }
            $2 != "" { k++ }'
    rm -f "$syms"
}

# elf_is_xtensa ELF: true for an Xtensa ELF (the ESP32-S3; readelf_cmd set).
elf_is_xtensa() {
    "${readelf_cmd[@]}" --file-header "$1" 2>/dev/null | grep -Eq '^[[:space:]]*Machine:[[:space:]]+Tensilica Xtensa'
}

# xtensa_ram_scan ELF MODE [NAME_ERE]: the RAM-placement facts of an
# Xtensa ESP firmware (the ESP32-S3, ADR 0018 D12), from `.rwtext`'s bytes
# alone: no disassembler for Xtensa is in the flake or the esp toolchain.
# It feeds xtensa_ram_decode the FUNC symbols (riscv_ram_syms), the
# section's address and its bytes; see there for MODE and NAME_ERE. Fails
# when `.rwtext` cannot be read, or a RAM function does not decode
# (readelf_cmd set).
xtensa_ram_scan() {
    local elf="$1" mode="$2" re="${3:-.}" addr off size
    read -r addr off size < <("${readelf_cmd[@]}" --section-headers --wide "$elf" 2>/dev/null |
        awk '{ sub(/^[ \t]*\[[ 0-9]*\][ \t]*/, "") } $1 == ".rwtext" { print $3, $4, $5; exit }')
    [[ -n ${size:-} ]] || return 1
    {
        riscv_ram_syms "$elf"
        echo "base $((16#$addr))"
        od -An -v -t u1 -j "$((16#$off))" -N "$((16#$size))" "$elf"
    } | xtensa_ram_decode "$mode" "$re"
}

# xtensa_ram_decode MODE [NAME_ERE]: the decoder behind xtensa_ram_scan
# (tools/test-xtensa-scan feeds it synthetic code). Reads `func ADDR NAME
# SIZE` lines, `sdata`/`edata` (the RAM code's bounds), `base ADDR` (the
# address of the first byte), then the bytes in decimal. Every FUNC symbol
# in the RAM code (with NAME_ERE, only those whose mangled name matches
# it) is decoded linearly from its start to its end; a symbol of size 0
# (xtensa-lx-rt's assembly: `Reset`, the exception and interrupt entries)
# to the next FUNC symbol, unless a sized one shares its address. An
# instruction's length follows from op0, its low four bits: 8-13 are the
# 16-bit density instructions, 0-7 24-bit; 14 and 15 (FLIX, the S3's PIE)
# are refused, as is a sized function whose last instruction overruns its
# end or a branch into the middle of an instruction: a decode that lost
# step would read garbage.
#
# A call from IRAM (`0x4037_0000`-`0x403E_0000`) can never reach flash code
# (`0x4200_0000` on) directly (`call0`-`call12` reach ±512 KiB, `j` ±128
# KiB), so every call into flash (`callx0`-`callx12`, or a `jx` tail call)
# loads its target with an `l32r` (op0 1) from a literal pool in the RAM
# code (LLVM's and the assembler's pools both sit in `.rwtext`, before
# the code that loads them): address `((PC + 3) & ~3) + (imm16 - 65536) * 4`.
#
#   MODE calls:  prints (mangled, once each) every function in the flash
#                instruction window `0x4200_0000`-`0x4400_0000` whose
#                address such a literal holds (a call target, or a
#                function pointer the RAM code passes on); with no
#                NAME_ERE, also every such address in a word of the RAM
#                code outside every decoded function that no decoded
#                `l32r` reads (code no FUNC symbol covers, or a table of
#                pointers in RAM);
#   MODE tables: prints every RAM function that dispatches through a table
#                in flash: a `jx` whose register holds a word loaded
#                (`l32i`, `l32i.n`, `l32ai`) from an address computed from
#                an `l32r` of an address in the flash data window
#                `0x3C00_0000`-`0x3E00_0000` (LLVM's jump tables sit in the
#                function's `.rodata.<symbol>`), or one holding such an
#                address itself (a tail call into flash code is a call).
#                The registers are tracked, not a window of instructions
#                (LLVM hoists the table's `l32r` out of the loop around the
#                dispatch): a forward data-flow over the function's
#                branches, `j`s and zero-overhead loops, joining the
#                registers' marks where paths meet; `add`, `addx2/4/8`,
#                `addi`, `addmi` and the moves carry a mark, any other
#                write clears it, and a call clears the registers it may
#                clobber (`call4`: a4-a15, `call8`: a8-a15, `call12`:
#                a12-a15, `call0`: a0 and a2-a11). An instruction no branch
#                reaches (the arm of a jump table) starts from the marks of
#                every `jx` of the function. ports/esp/build.rs's
#                `rwdata_hook.x` moves the interpreter loop's tables to RAM.
xtensa_ram_decode() {
    awk -v mode="$1" -v re="${2:-.}" '
        $1 == "func" { n++; fa[n] = $2 + 0; fn[n] = $3; fz[n] = $4 + 0; at[$2 + 0] = $3; next }
        $1 == "sdata" { s = $2 + 0; next }
        $1 == "edata" { e = $2 + 0; next }
        $1 == "base" { base = $2 + 0; nb = 0; next }
        { for (i = 1; i <= NF; i++) by[nb++] = $i + 0 }
        function word(a,   o) {
            o = a - base
            if (o < 0 || o + 4 > nb) return -1
            return by[o] + by[o + 1] * 256 + by[o + 2] * 65536 + by[o + 3] * 16777216
        }
        function sext(v, bits) { return v >= 2 ^ (bits - 1) ? v - 2 ^ bits : v }
        function flash_data(v) { return v >= 1006632960 && v < 1040187392 }
        # dec(pc): the instruction at pc, into the globals L (its length; 0:
        # undecodable), K (what the data-flow does with it: none, def, mov,
        # cmov, add, addi, load, l32r, call, jx, j, br, loop, end), D (the
        # register it writes; for a call, the first one the callee may
        # clobber), S1 and S2 (the registers it reads), T (a branch target,
        # or "") and FT (1 when it may fall through); for an l32r, V (the
        # literal) and LA (the literal address).
        function dec(pc,   o, b0, b1, b2, op0, op1, op2, t, s4, r, m) {
            o = pc - base
            b0 = by[o]; b1 = (o + 1 < nb) ? by[o + 1] : 0; b2 = (o + 2 < nb) ? by[o + 2] : 0
            op0 = b0 % 16; t = int(b0 / 16); s4 = b1 % 16; r = int(b1 / 16)
            K = "none"; D = -1; S1 = -1; S2 = -1; T = ""; FT = 1; V = -1; LA = -1
            if (op0 >= 14) { L = 0; return }
            L = op0 >= 8 ? 2 : 3
            if (op0 == 0) {
                op1 = b2 % 16; op2 = int(b2 / 16)
                if (op1 == 0 && op2 == 0) {
                    m = int(t / 4)
                    if (r == 0 && (m == 0 || t == 8 || t == 9)) { K = "end"; FT = 0 }  # ill, ret, retw
                    else if (r == 0 && t == 10) { K = "jx"; S1 = s4; FT = 0 }
                    else if (r == 0 && m == 3) { K = "call"; D = (t % 4) * 4 }   # callx0-callx12
                    else if (r == 1 || r == 6) { K = "def"; D = t }               # movsp, rsil
                    else if (r == 3) { K = "end"; FT = 0 }                        # rfe, rfi, ...
                } else if (op1 == 0) {
                    if (op2 == 2 && s4 == t) { K = "mov"; D = r; S1 = s4 }        # or a, b, b: mov
                    else if (op2 >= 8 && op2 <= 11) { K = "add"; D = r; S1 = s4; S2 = t }
                    else if (op2 == 4) { if (r >= 14) { K = "def"; D = t } }      # nsa, nsau
                    else if (op2 != 5 && op2 != 7) { K = "def"; D = r }           # and, or, xor, neg, abs, sub*
                } else if (op1 == 1) {
                    if (op2 == 6 || op2 == 15) { K = "def"; D = t }               # xsr, lict...
                    else if (op2 != 5 && op2 != 7 && op2 != 14) { K = "def"; D = r }
                } else if (op1 == 2) {
                    if (op2 >= 8) { K = "def"; D = r }                            # mull, quou, rems...
                } else if (op1 == 3) {
                    if (op2 == 0) { K = "def"; D = t }                            # rsr
                    else if (op2 >= 8 && op2 <= 13) { K = "cmov"; D = r; S1 = s4 } # moveqz...movt
                    else if (op2 != 1 && op2 != 15) { K = "def"; D = r }          # sext, min, max, rur
                } else if (op1 == 4 || op1 == 5) { K = "def"; D = r }             # extui
                else if (op1 == 9 && op2 == 0) { K = "def"; D = t }               # l32e
                else if (op1 == 10 && ((op2 >= 8 && op2 <= 11) || op2 == 14 || (op2 == 15 && t == 4))) {
                    K = "def"; D = r                                              # trunc.s, rfr...
                }
            } else if (op0 == 1) {
                K = "l32r"; D = t
                LA = int((pc + 3) / 4) * 4 + (b1 + b2 * 256 - 65536) * 4
                V = word(LA)
            } else if (op0 == 2) {
                if (r == 2 || r == 11) { K = "load"; D = t; S1 = s4 }             # l32i, l32ai
                else if (r == 12 || r == 13) { K = "addi"; D = t; S1 = s4 }       # addi, addmi
                else if (r <= 1 || r == 9 || r == 10 || r == 14) { K = "def"; D = t } # l8ui, l16*, movi, s32c1i
            } else if (op0 == 3) {
                if (r == 8 || r == 12) { K = "def"; D = s4 }                      # lsiu, ssiu
            } else if (op0 == 5) {
                K = "call"; D = (t % 4) * 4                                       # call0-call12
            } else if (op0 == 6) {
                m = int(t / 4)
                if (t % 4 == 0) { K = "j"; FT = 0; T = pc + 4 + sext(m + b1 * 4 + b2 * 1024, 18) }
                else if (t % 4 == 1) { K = "br"; T = pc + 4 + sext(r + b2 * 16, 12) }   # beqz...
                else if (t % 4 == 2 || m >= 2 || (m == 1 && r <= 1)) { K = "br"; T = pc + 4 + sext(b2, 8) }
                else if (m == 1 && r >= 8 && r <= 10) { K = "loop"; T = pc + 4 + b2 }   # loop*: LEND
            } else if (op0 == 7) {
                K = "br"; T = pc + 4 + sext(b2, 8)
            } else if (op0 == 8) {
                K = "load"; D = t; S1 = s4                                        # l32i.n
            } else if (op0 == 10) {
                K = "add"; D = r; S1 = s4; S2 = t                                 # add.n
            } else if (op0 == 11) {
                K = "addi"; D = r; S1 = s4                                        # addi.n
            } else if (op0 == 12) {
                if (t < 8) { K = "def"; D = s4 }                                  # movi.n
                else { K = "br"; T = pc + 4 + (t % 4) * 16 + r }                  # beqz.n, bnez.n
            } else if (op0 == 13) {
                if (r == 0) { K = "mov"; D = t; S1 = s4 }                         # mov.n
                else if (r == 15 && (t <= 1 || t == 6)) { K = "end"; FT = 0 }     # ret.n, retw.n, ill.n
            }
        }
        # The data-flow state: one digit per register a0-a15, the sum of
        # 1 (holds an address computed from a flash-window l32r) and 2
        # (holds a word loaded through one).
        function mark(st, r) { return substr(st, r + 1, 1) + 0 }
        function put(st, r, v) { return substr(st, 1, r) v substr(st, r + 2) }
        function or2(a, b) { return (a % 2 || b % 2) + 2 * (a >= 2 || b >= 2) }
        function join(x, y,   i, u) {
            if (x == y || y == "") return x
            if (x == "") return y
            u = ""
            for (i = 1; i <= 16; i++) u = u or2(substr(x, i, 1) + 0, substr(y, i, 1) + 0)
            return u
        }
        function xfer(j, st,   k, i) {
            k = ik[j]
            if (k == "l32r") return put(st, id[j], flash_data(iv[j]) ? 1 : 0)
            if (k == "add") return put(st, id[j], (mark(st, is1[j]) % 2 || mark(st, is2[j]) % 2) ? 1 : 0)
            if (k == "addi") return put(st, id[j], mark(st, is1[j]) % 2)
            if (k == "mov") return put(st, id[j], mark(st, is1[j]))
            if (k == "cmov") return put(st, id[j], or2(mark(st, id[j]), mark(st, is1[j])))
            if (k == "load") return put(st, id[j], mark(st, is1[j]) % 2 ? 2 : 0)
            if (k == "def") return put(st, id[j], 0)
            if (k == "call") {
                if (id[j] == 0) {
                    st = put(st, 0, 0)
                    for (i = 2; i <= 11; i++) st = put(st, i, 0)
                } else
                    for (i = id[j]; i <= 15; i++) st = put(st, i, 0)
            }
            return st
        }
        function bad(msg) {
            printf "xtensa_ram_scan: %s: %s\n", name, msg > "/dev/stderr"
            failed = 1
        }
        # scan(a, end, sized): decodes and checks one function.
        function scan(a, end, sized,   pc, j, q, m, st, out, changed, jxs, hit, z) {
            split("", ipc); split("", ilen); split("", ik); split("", id); split("", is1)
            split("", is2); split("", it); split("", ift); split("", iv); split("", idx)
            split("", ins); split("", pred); split("", lbeg)
            m = 0; pc = a
            while (pc < end && pc - base < nb) {
                dec(pc)
                if (L == 0) {
                    if (sized) bad(sprintf("op0 %d (not a core instruction) at 0x%x", by[pc - base] % 16, pc))
                    break
                }
                if (pc + L > end) {
                    if (sized) bad(sprintf("the instruction at 0x%x overruns the end, 0x%x", pc, end))
                    break
                }
                ipc[m] = pc; ilen[m] = L; ik[m] = K; id[m] = D; is1[m] = S1; is2[m] = S2
                it[m] = T; ift[m] = FT; iv[m] = V; idx[pc] = m
                if (K == "loop") lbeg[T] = pc + 3
                if (K == "l32r") {
                    lit[LA] = 1
                    if (mode == "calls" && V >= 1107296256 && V < 1140850688 && (V in at) && !(V in seen)) {
                        seen[V] = 1
                        print at[V]
                    }
                }
                m++; pc += L
            }
            covered[a] = pc
            # Static predecessors: an instruction without one is reached
            # only through a jump table.
            pred[0] = 1
            for (j = 0; j < m; j++) {
                if (ift[j] && j + 1 < m) pred[j + 1] = 1
                if (it[j] != "") {
                    if (it[j] in idx) pred[idx[it[j]]] = 1
                    else if (sized && it[j] >= a && it[j] < end)
                        bad(sprintf("the branch at 0x%x targets 0x%x, inside an instruction", ipc[j], it[j]))
                }
                if (ift[j] && ((ipc[j] + ilen[j]) in lbeg) && (lbeg[ipc[j] + ilen[j]] in idx))
                    pred[idx[lbeg[ipc[j] + ilen[j]]]] = 1
            }
            if (mode != "tables") return
            ins[0] = "0000000000000000"
            jxs = ""
            do {
                changed = 0
                for (j = 0; j < m; j++) {
                    if (!(j in pred) && jxs != "" && join(ins[j], jxs) != ins[j]) {
                        ins[j] = join(ins[j], jxs); changed = 1
                    }
                    if (!(j in ins) || ins[j] == "") continue
                    if (ik[j] == "jx" && join(jxs, ins[j]) != jxs) { jxs = join(jxs, ins[j]); changed = 1 }
                    out = xfer(j, ins[j])
                    for (z = 0; z < 3; z++) {
                        q = -1
                        if (z == 0 && ift[j] && j + 1 < m) q = j + 1
                        if (z == 1 && it[j] != "" && (it[j] in idx)) q = idx[it[j]]
                        if (z == 2 && ift[j] && ((ipc[j] + ilen[j]) in lbeg) && (lbeg[ipc[j] + ilen[j]] in idx))
                            q = idx[lbeg[ipc[j] + ilen[j]]]
                        if (q >= 0 && join(ins[q], out) != ins[q]) { ins[q] = join(ins[q], out); changed = 1 }
                    }
                }
            } while (changed)
            hit = 0
            for (j = 0; j < m; j++)
                if (ik[j] == "jx" && ins[j] != "" && mark(ins[j], is1[j]) > 0) hit = 1
            if (hit) print name
        }
        END {
            # A FUNC symbol of size 0 ends at the next FUNC symbol (or the
            # end of the RAM code), unless a sized one starts where it does.
            for (i = 1; i <= n; i++) if (fz[i] > 0) sized[fa[i]] = 1
            for (i = 1; i <= n; i++) {
                a = fa[i]
                if (a < s || a >= e || a < base || fn[i] !~ re || (a in done)) continue
                if (fz[i] == 0 && (a in sized)) continue
                done[a] = 1
                end = a + fz[i]
                if (fz[i] == 0) {
                    end = e
                    for (k = 1; k <= n; k++) if (fa[k] > a && fa[k] < end) end = fa[k]
                }
                name = fn[i]
                scan(a, end, fz[i] > 0)
            }
            # Flash code addresses in RAM-code words no decoded l32r reads.
            if (mode == "calls" && re == ".") {
                for (a in covered) cend[a] = covered[a]
                for (w = int((base + 3) / 4) * 4; w + 4 <= base + nb && w + 4 <= e; w += 4) {
                    if (w < s || (w in lit)) continue
                    inside = 0
                    for (a in cend) if (w + 4 > a && w < cend[a]) { inside = 1; break }
                    if (inside) continue
                    v = word(w)
                    if (v >= 1107296256 && v < 1140850688 && (v in at) && !(v in seen)) {
                        seen[v] = 1
                        print at[v]
                    }
                }
            }
            exit failed ? 3 : 0
        }'
}

# ram_name_norm: an awk function `norm(name)` that the allow-list checks
# compare names through, so one list serves both manglings: a method of an
# inherent impl is `vm_core::ops::<impl vm_core::vm::Vm>::arith` in legacy
# mangling (the stable builds) and `<vm_core::vm::Vm>::arith` in v0 (the
# esp toolchain's S3 builds, a nightly); both become
# `vm_core::vm::Vm::arith`, as `gc::heap::Heap::free` already is in legacy.
# Names with generic arguments or `as` stay as they are.
ram_name_norm='
    function norm(s) {
        if (match(s, /^<[^<> ]+>::/)) return substr(s, 2, RLENGTH - 4) substr(s, RLENGTH - 1)
        if (match(s, /::<impl [^<> ]+>::/)) {
            sub(/^.*::<impl /, "", s)
            sub(/>::/, "::", s)
        }
        return s
    }
'

# unexpected_ram_calls REPORT ALLOW: prints, once each, every
# `# ram-func-flash-call:` target in the REPORT file that the ALLOW file
# (one demangled name per line, `#` comments; a leading `?` marks a name
# that only some builds call, such as only the defmt build) does not list.
unexpected_ram_calls() {
    awk "$ram_name_norm"'
        FILENAME == ARGV[1] {
            sub(/(^|[ \t])#.*/, ""); gsub(/^[ \t]+|[ \t]+$/, ""); sub(/^\?[ \t]*/, "")
            if ($0 != "") allow[norm($0)] = 1
            next
        }
        /^# ram-func-flash-call: / {
            t = substr($0, length("# ram-func-flash-call: ") + 1)
            if (!(norm(t) in allow) && !(t in seen)) { seen[t] = 1; print t }
        }' "$2" "$1"
}

# stale_ram_calls REPORT ALLOW: prints every name the ALLOW file lists that
# the REPORT no longer calls (the list can be tightened). Names marked
# optional (leading `?`) are not reported: another build calls them.
stale_ram_calls() {
    awk "$ram_name_norm"'
        FILENAME == ARGV[1] {
            if (/^# ram-func-flash-call: /)
                used[norm(substr($0, length("# ram-func-flash-call: ") + 1))] = 1
            next
        }
        {
            sub(/(^|[ \t])#.*/, ""); gsub(/^[ \t]+|[ \t]+$/, "")
            if ($0 ~ /^\?/) next
            if ($0 != "" && !(norm($0) in used)) print
        }' "$1" "$2"
}

# tap_verdict LOG: prints "ok" when LOG holds exactly one plan, as many test
# lines as planned, no "not ok" and no "Bail out!"; otherwise the reason.
tap_verdict() {
    awk '
        /^1\.\.[0-9]+/  { plans++; planned = substr($1, 4) + 0 }
        /^ok( |$)/      { run++ }
        /^not ok( |$)/  { run++; failed++ }
        /^Bail out!/    { bailed = 1 }
        END {
            if (bailed)              print "bailed out"
            else if (plans != 1)     print "expected one TAP plan, saw " plans + 0
            else if (run != planned) print "planned " planned " tests, ran " run + 0
            else if (failed)         print failed " of " run " tests failed"
            else                     print "ok"
        }' "$1"
}

# qemu_target: the tier-1 lane's target triple, from MICRORAKU_QEMU_TARGET
# (default: the M33's thumbv8m.main-none-eabihf; thumbv6m-none-eabi runs
# the RP2040's instruction set on the same machine, ADR 0014 D8;
# riscv32imac-unknown-none-elf and riscv32imc-unknown-none-elf run the
# ESP32-C6's and -C3's on QEMU's `virt`, ports/qemu-esp, ADR 0018 D12).
qemu_target() {
    local t="${MICRORAKU_QEMU_TARGET:-thumbv8m.main-none-eabihf}"
    case $t in
        thumbv8m.main-none-eabihf | thumbv6m-none-eabi | \
            riscv32imac-unknown-none-elf | riscv32imc-unknown-none-elf) echo "$t" ;;
        *) die "MICRORAKU_QEMU_TARGET must be thumbv8m.main-none-eabihf, thumbv6m-none-eabi, riscv32imac-unknown-none-elf or riscv32imc-unknown-none-elf, got '$t'" ;;
    esac
}

# qemu_lane TRIPLE: the lane's suffix for metric keys and file names:
# empty for the M33, `-v6m` for ARMv6-M code, `-rv32` for rv32imac (the
# C6's), `-rv32imc` for rv32imc (the C3's) (budgets.toml [qemu], ADR 0018
# D13).
qemu_lane() {
    case $1 in
        thumbv6m-*) echo "-v6m" ;;
        riscv32imac-*) echo "-rv32" ;;
        riscv32imc-*) echo "-rv32imc" ;;
    esac
    return 0
}

# qemu_is_riscv TRIPLE: true for the RISC-V lanes.
qemu_is_riscv() {
    [[ $1 == riscv32* ]]
}

# qemu_port TRIPLE: sets the lane's port workspace and firmware names:
# qemu_port_dir, qemu_bin (the suite firmware; its suite ELF is
# `$qemu_bin-suite`), qemu_tether_bin and qemu_prelude_bin; the emulator
# (qemu_system) and the machine's options before `-kernel`
# (qemu_machine_args, without `-icount`); qemu_table, the runners.toml
# table of the lane's settings (`qemu` or `qemu.rv32`, whose keys win
# over [qemu]'s); qemu_machine_name, the tether board's name in `HELLO`.
qemu_port() {
    if qemu_is_riscv "$1"; then
        qemu_port_dir="$root/ports/qemu-esp"
        qemu_bin=microraku-qemu-esp
        qemu_system=qemu-system-riscv32
        qemu_table=qemu.rv32
        qemu_machine_name=qemu-virt
        # rv32imac runs as QEMU's rv32 (a superset); rv32imc without the A
        # extension, so an atomic read-modify-write traps (Zawrs needs A).
        local cpu=rv32
        [[ $1 == riscv32imc-* ]] && cpu=rv32,a=false,zawrs=false
        # shellcheck disable=SC2054 # the commas belong to QEMU option values
        qemu_machine_args=(-M virt -m 16M -bios none -cpu "$cpu")
    else
        qemu_port_dir="$root/ports/qemu"
        qemu_bin=microraku-qemu
        qemu_system=qemu-system-arm
        qemu_table=qemu
        qemu_machine_name=qemu-an505
        qemu_machine_args=(-M "$(setting machine mps2-an505)")
    fi
    qemu_tether_bin="$qemu_bin-tether"
    qemu_prelude_bin="$qemu_bin-prelude"
}

# lane_setting KEY DEFAULT: KEY from the lane's runners.toml table
# (qemu_table, set by qemu_port), else from [qemu], else DEFAULT.
lane_setting() {
    toml_get "$qemu_table" "$1" || setting "$1" "$2"
}

# requirements FILE: the device requirements a program or transcript
# declares among its leading comment lines (ADR 0014 D8), one `KEY VALUE`
# per line: `# requires: chip rp2350`, `# requires: gc-free 120000`,
# `# requires: max-depth 32`, `# requires: led` (a key alone: an empty
# VALUE; several may share a line, comma-separated).
requirements() {
    awk '
        /^[[:space:]]*$/ { next }
        !/^#/ { exit }
        match($0, /^#[[:space:]]*requires:/) {
            s = substr($0, RLENGTH + 1)
            n = split(s, parts, ",")
            for (i = 1; i <= n; i++) {
                p = parts[i]
                gsub(/^[[:space:]]+|[[:space:]]+$/, "", p)
                gsub(/[[:space:]]+/, " ", p)
                if (p != "") print p
            }
        }' "$1"
}

# unmet FILE CHIP GC_FREE MAX_DEPTH [PADS [LED]]: whether the device (its
# chip, GC heap free after boot in bytes, the max_depth its compiler
# accepts, PADS `no` for a board whose pins read no level, Espressif's
# QEMU, and LED `no` for a board without an `LED` pin, `xtask board`'s
# `led none`; an empty value is unknown and satisfies everything) meets
# FILE's requirements. Status 0: it does (no output); 1: it does not, and
# the TAP skip reason is printed (`needs chip rp2040, this board is
# rp2350`); 2: a tag is malformed (the message is printed). `max-depth`
# must match exactly: the transcripts print the board's limit. `pads` (no
# value): the program reads back what a pin drives or its pull sets (the
# host's and the QEMU tether boards' simulated pads have it; ADR 0018
# D12). `led` (no value): the program opens the board's `LED` pin by
# name (the host, the QEMU boards and the playground have one; the Nesso
# N1's LED is behind an I/O expander, not a pin).
unmet() {
    local f="$1" chip="$2" gc="$3" depth="$4" pads="${5:-}" led="${6:-}" key val
    while read -r key val; do
        case $key in
            led) [[ -z $val ]] || { echo "bad requirement 'led $val'"; return 2; }
                [[ $led != no ]] ||
                { echo "needs led, this board has no LED pin"; return 1; } ;;
            pads) [[ -z $val ]] || { echo "bad requirement 'pads $val'"; return 2; }
                [[ $pads != no ]] ||
                { echo "needs pads, this board reads no pin level (Espressif's QEMU)"; return 1; } ;;
            chip) [[ -z $chip || "|$val|" == *"|$chip|"* ]] ||
                { echo "needs chip $val, this board is $chip"; return 1; } ;;
            gc-free) [[ $val =~ ^[0-9]+$ ]] || { echo "bad requirement 'gc-free $val'"; return 2; }
                [[ -z $gc || $gc -ge $val ]] ||
                { echo "needs gc-free $val, this board has $gc"; return 1; } ;;
            max-depth) [[ $val =~ ^[0-9]+$ ]] || { echo "bad requirement 'max-depth $val'"; return 2; }
                [[ -z $depth || $val == "$depth" ]] ||
                { echo "needs max-depth $val, this board has $depth"; return 1; } ;;
            *) echo "unknown requirement '$key $val' (chip, gc-free, led, max-depth, pads)"; return 2 ;;
        esac
    done < <(requirements "$f")
    return 0
}
