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
      in {
        devShells.default = pkgs.mkShell {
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
          ];
        };
      });
}
