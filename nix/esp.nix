# The ESP32-S3's compiler and Espressif's QEMU (ADR 0018 D1, D4, D12), for
# `devShells.esp` only: neither goes on the default shell's PATH (the esp
# `cargo` must never shadow the stable one, and Espressif's
# `qemu-system-riscv32` must not shadow upstream's, which the tier-1 `virt`
# lanes run). The shell names them by environment variable instead:
#
#   MICRORAKU_ESP_TOOLCHAIN  the esp 1.97.0.0 toolchain (bin/cargo, bin/rustc,
#                            bin/rustdoc, lib/rustlib/src for -Zbuild-std);
#                            the justfile runs it with RUSTC/RUSTDOC set
#   MICRORAKU_ESP_QEMU       Espressif's QEMU (bin/qemu-system-riscv32 with the
#                            esp32c3 machine, bin/qemu-system-xtensa with
#                            esp32s3 and the esp32s3 `sim` core)
#
# Both are prebuilt GitHub release assets, fetched as fixed-output
# derivations with the hashes below and made runnable on Nix with
# autoPatchelfHook. A system without an entry has no `devShells.esp` and no
# packages (flake.nix: `lib.optionalAttrs (hashes ? ${system})`), so
# `nix flake check` still evaluates everywhere. No x86_64-darwin build of the
# toolchain exists, and aarch64-linux is missing for some releases (ADR 0018
# D1).
{ pkgs, system }:
let
  inherit (pkgs) lib fetchurl stdenv;

  # esp-rs/rust-build v1.97.0.0: `1.97.0-nightly (8ea53bcd7 2026-07-08)
  # (1.97.0.0)`, the compiler esp-hal 1.2.3's CI builds Xtensa with.
  # rustc's commit, which the justfile checks (`rustc -vV`'s commit-hash).
  rustVersion = "1.97.0.0";
  rustCommit = "8ea53bcd7257011cbf96f6398551bdc650b04334";
  # espressif/qemu esp-develop-9.2.2-20261109 (@7411393).
  qemuTag = "esp-develop-9.2.2-20261109";
  qemuVersion = "esp_develop_9.2.2_20261109";

  # Per host system: the toolchain tarball and the two QEMU tarballs.
  # rust: sha256 a99bfee6...9d99 (180,366,964 B), measured 2026-12-03 (ADR
  # 0018, "Measurements"); qemu: measured 2026-12-04 (17,544,120 and
  # 16,006,136 B).
  hashes = {
    x86_64-linux = {
      triple = "x86_64-unknown-linux-gnu";
      qemuTriple = "x86_64-linux-gnu";
      rust = "sha256-qZv+5pIh6f9thjiPaBHuaIzUBeagQAo80XhOjUY+nZk=";
      qemu-riscv32 = "sha256-r6WUZUlSlbiqT4BHaJg/owsLvzPQ9ooEf5yqQ2uRZMA=";
      qemu-xtensa = "sha256-+8O/+p+nEZKEeWmmJ6WEqr4uhthb7UkCoJb/BsK4qBU=";
    };
  };
  # rust-src is the same for every host: sha256 568d688b...8b73.
  rustSrcHash = "sha256-Vo1oi5+PMy7E0EZXVE+tI+mc4R6ebPWDWXnmiijGi3M=";

  h = hashes.${system};
  rustUrl = "https://github.com/esp-rs/rust-build/releases/download/v${rustVersion}";
  qemuUrl = "https://github.com/espressif/qemu/releases/download/${qemuTag}";

  # Installs the components of an unpacked rust-installer tarball into $out
  # by their `manifest.in` (`file:` and `dir:` lines), which is what the
  # tarball's install.sh does; the downloaded script itself is not run.
  installComponents = dir: skip: ''
    for c in $(cat ${dir}/components); do
      case " ${skip} " in *" $c "*) continue ;; esac
      while IFS= read -r line; do
        kind="''${line%%:*}"
        path="''${line#*:}"
        mkdir -p "$out/$(dirname "$path")"
        case "$kind" in
          file) cp -p "${dir}/$c/$path" "$out/$path" ;;
          dir) cp -rp "${dir}/$c/$path" "$out/$path" ;;
          *) echo "unknown manifest line: $line" >&2; exit 1 ;;
        esac
      done < "${dir}/$c/manifest.in"
    done
  '';

  esp-rust = stdenv.mkDerivation {
    pname = "esp-rust";
    version = rustVersion;
    srcs = [
      (fetchurl {
        url = "${rustUrl}/rust-${rustVersion}-${h.triple}.tar.xz";
        hash = h.rust;
      })
      (fetchurl {
        url = "${rustUrl}/rust-src-${rustVersion}.tar.xz";
        hash = rustSrcHash;
      })
    ];
    sourceRoot = ".";
    nativeBuildInputs = [ pkgs.autoPatchelfHook ];
    # librustc_driver, rust-lld and rust-objcopy need libz and libstdc++.
    buildInputs = [ pkgs.zlib stdenv.cc.cc.lib ];
    dontConfigure = true;
    dontBuild = true;
    dontStrip = true;
    installPhase = ''
      runHook preInstall
      ${installComponents "rust-nightly-${h.triple}" "rust-docs rust-docs-json-preview"}
      ${installComponents "rust-src-nightly" ""}
      echo ${rustCommit} > $out/git-commit-hash
      runHook postInstall
    '';
    passthru = { commit = rustCommit; };
    meta = {
      description = "Espressif's Rust fork with the Xtensa target (esp ${rustVersion}), for the ESP32-S3 (ADR 0018 D1)";
      platforms = builtins.attrNames hashes;
    };
  };

  esp-qemu = stdenv.mkDerivation {
    pname = "esp-qemu";
    version = qemuVersion;
    srcs = [
      (fetchurl {
        url = "${qemuUrl}/qemu-riscv32-softmmu-${qemuVersion}-${h.qemuTriple}.tar.xz";
        hash = h.qemu-riscv32;
      })
      (fetchurl {
        url = "${qemuUrl}/qemu-xtensa-softmmu-${qemuVersion}-${h.qemuTriple}.tar.xz";
        hash = h.qemu-xtensa;
      })
    ];
    # Both tarballs unpack to qemu/ with the same ROM images: each into a
    # directory of its own.
    unpackPhase = ''
      runHook preUnpack
      i=0
      for s in $srcs; do
        mkdir -p src$i && tar xf $s -C src$i
        i=$((i + 1))
      done
      runHook postUnpack
    '';
    nativeBuildInputs = [ pkgs.autoPatchelfHook ];
    buildInputs = [ pkgs.pixman pkgs.libgcrypt pkgs.SDL2 pkgs.zlib pkgs.libslirp ];
    dontConfigure = true;
    dontBuild = true;
    installPhase = ''
      runHook preInstall
      mkdir -p $out/bin
      cp -rp src0/qemu/share $out/share
      cp -p src0/qemu/bin/qemu-system-riscv32 src1/qemu/bin/qemu-system-xtensa $out/bin/
      runHook postInstall
    '';
    meta = {
      description = "Espressif's QEMU fork (${qemuTag}): esp32c3 and esp32s3 machines (ADR 0018 D12)";
      platforms = builtins.attrNames hashes;
    };
  };
in
{
  inherit hashes;
  packages = lib.optionalAttrs (hashes ? ${system}) { inherit esp-rust esp-qemu; };
}
