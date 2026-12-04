{
  description = "MicroRaku: a Raku-subset VM for microcontrollers";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    flake-utils.url = "github:numtide/flake-utils";
  };

  # Reference environment only. Every script also runs outside it: tools are
  # called by name from PATH, never through /nix/store paths.
  outputs = { self, nixpkgs, rust-overlay, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };
        rust = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
        # The ESP32-S3's compiler and Espressif's QEMU (ADR 0018): defined
        # only for systems with recorded hashes, used only by `.#esp`.
        esp = import ./nix/esp.nix { inherit pkgs system; };
        packages = [
          rust
          pkgs.just
          pkgs.probe-rs-tools
          pkgs.picotool
          pkgs.cargo-nextest
          pkgs.qemu
          pkgs.sccache
          pkgs.mold
          pkgs.clang
          pkgs.git
          pkgs.jq
          pkgs.rakudo
          pkgs.perl
          pkgs.python3
          # `microraku pkg` runs curl and tar (GNU tar comes with the
          # shell); its tests also unpack with bsdtar (libarchive), the tar
          # of macOS and Windows.
          pkgs.curl
          pkgs.libarchive
          # The browser playground (ADR 0017): wasm-opt for the wasm's
          # size, node as a test runtime only (no npm, no packages).
          pkgs.binaryen
          pkgs.nodejs
          # The ESP boards (ADR 0018 D4): tools/run-hw flashes with it, and
          # the tier-1 firmware lanes build merged images with
          # `espflash save-image --merge`.
          pkgs.espflash
        ];
      in {
        devShells = {
          default = pkgs.mkShell { inherit packages; };
        } // pkgs.lib.optionalAttrs (esp.hashes ? ${system}) {
          # `nix develop .#esp`: the default shell plus the esp toolchain and
          # Espressif's QEMU by path, never on PATH (ADR 0018 D1; nix/esp.nix).
          # `just check` then adds the Xtensa line.
          esp = pkgs.mkShell {
            inherit packages;
            MICRORAKU_ESP_TOOLCHAIN = "${esp.packages.esp-rust}";
            MICRORAKU_ESP_QEMU = "${esp.packages.esp-qemu}";
          };
        };
        packages = esp.packages;
      });
}
