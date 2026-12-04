# shellcheck shell=bash disable=SC2034
# (SC2034: esp_cargo, esp_rustdoc and esp_why are for the caller.)
#
# The ESP32-S3's compiler (ADR 0018 D1): Espressif's esp toolchain 1.97.0.0,
# selected by name per build, never from PATH (the esp cargo must not
# shadow the stable one). Source it; it defines esp_resolve and runs
# nothing. Used by tools/esp-cargo (the S3 builds) and tools/check-xtensa
# (`just check`'s Xtensa line).
#
# esp_resolve sets, on success (status 0):
#   esp_cargo   the command that runs the esp cargo (an array)
#   esp_rustc   the esp rustc (cargo gets it as RUSTC)
#   esp_rustdoc the esp rustdoc (RUSTDOC)
# and on failure (status 1) esp_why: why there is no usable compiler, as
# the skip line says it.
#
# Order:
#   1. MICRORAKU_ESP_TOOLCHAIN (devShells.esp sets it: nix develop .#esp):
#      $TC/bin/cargo with RUSTC=$TC/bin/rustc and RUSTDOC=$TC/bin/rustdoc.
#      Without RUSTC, a cargo that is no rustup proxy takes `rustc` from
#      PATH, which in the esp shell is the stable one.
#   2. rustup's `esp` toolchain (espup install --toolchain-version
#      1.97.0.0): `rustup run esp cargo` (`cargo +esp` does not work in the
#      Nix shell, whose cargo is no rustup proxy), RUSTC and RUSTDOC from
#      `rustup which`.
# Then `$RUSTC -vV` must report the pinned fork commit: an outdated or
# newer esp toolchain (espup's default is the newest release, 1.98.x, with
# esp-rs/rust#283's silent miscompile) is refused like a missing one.

esp_version="1.97.0.0"
esp_commit="8ea53bcd7257011cbf96f6398551bdc650b04334"
esp_hint="nix develop .#esp, or espup install --toolchain-version $esp_version"

esp_resolve() {
    esp_cargo=()
    esp_rustc=""
    esp_rustdoc=""
    esp_why=""
    if [[ -n ${MICRORAKU_ESP_TOOLCHAIN:-} ]]; then
        local tc="$MICRORAKU_ESP_TOOLCHAIN"
        if [[ ! -x $tc/bin/cargo || ! -x $tc/bin/rustc ]]; then
            esp_why="MICRORAKU_ESP_TOOLCHAIN=$tc has no bin/cargo and bin/rustc"
            return 1
        fi
        esp_cargo=("$tc/bin/cargo")
        esp_rustc="$tc/bin/rustc"
        esp_rustdoc="$tc/bin/rustdoc"
    elif command -v rustup >/dev/null 2>&1 &&
        rustup toolchain list 2>/dev/null | grep -q '^esp\b'; then
        esp_cargo=(rustup run esp cargo)
        esp_rustc="$(rustup which --toolchain esp rustc 2>/dev/null)" || esp_rustc=""
        esp_rustdoc="$(rustup which --toolchain esp rustdoc 2>/dev/null)" || esp_rustdoc=""
        if [[ -z $esp_rustc ]]; then
            esp_why="rustup's esp toolchain has no rustc"
            return 1
        fi
    else
        esp_why="no esp toolchain $esp_version (${esp_commit:0:9})"
        return 1
    fi
    local vv commit release
    vv="$("$esp_rustc" -vV 2>/dev/null)" || vv=""
    commit="$(sed -n 's/^commit-hash: //p' <<<"$vv")"
    release="$(sed -n 's/^rustc //p' <<<"$vv")"
    if [[ $commit != "$esp_commit" ]]; then
        esp_why="the esp toolchain is ${release:-unknown}, not $esp_version (${esp_commit:0:9})"
        return 1
    fi
    return 0
}

# esp_skip_line: the line `just check` prints when it skips the Xtensa line.
esp_skip_line() {
    echo "skipped: xtensa-esp32s3 ($esp_why: $esp_hint)"
}
