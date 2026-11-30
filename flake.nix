{
  description = "SDRmm software-defined radio receiver";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      nixpkgs,
      rust-overlay,
      ...
    }:
    let
      linuxSystems = [
        "aarch64-linux"
        "x86_64-linux"
      ];
      shellSystems = linuxSystems ++ [
        "aarch64-darwin"
        "x86_64-darwin"
      ];
      pkgsFor =
        system:
        import nixpkgs {
          inherit system;
          overlays = [ rust-overlay.overlays.default ];
        };
      toolchainConfig = builtins.fromTOML (builtins.readFile ./rust-toolchain.toml);
      rustBin = pkgs: pkgs.rust-bin.stable.${toolchainConfig.toolchain.channel};
    in
    {
      packages = nixpkgs.lib.genAttrs linuxSystems (
        system:
        let
          pkgs = pkgsFor system;
          toolchain = (rustBin pkgs).minimal;
          rustPlatform = pkgs.makeRustPlatform {
            cargo = toolchain;
            rustc = toolchain;
          };
          sdrmmDesktop = pkgs.callPackage ./packaging/nix/package.nix {
            inherit rustPlatform;
          };
        in
        {
          default = sdrmmDesktop;
          sdrmm = sdrmmDesktop;
          sdrmm-desktop = sdrmmDesktop;
        }
      );

      devShells = nixpkgs.lib.genAttrs shellSystems (
        system:
        let
          pkgs = pkgsFor system;
          toolchain = (rustBin pkgs).default.override {
            inherit (toolchainConfig.toolchain) targets;
          };
        in
        {
          default = pkgs.mkShell {
            packages = with pkgs; [
              toolchain
              cargo-nextest
              nodejs_26
              pnpm_12
              python3
              clang
              cmake
              gnumake
              nasm
            ];
            LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
          };
        }
      );
    };
}
