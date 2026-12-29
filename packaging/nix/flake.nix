{
  description = "InstantCompute universal compute and CI orchestration CLI";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
      in {
        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "cf-instantcompute";
          version = "0.9.0";
          src = ../..;
          cargoLock.lockFile = ../../Cargo.lock;
          cargoBuildFlags = [ "--bin" "ic" ];
          doCheck = false;
        };

        devShells.default = pkgs.mkShell {
          packages = with pkgs; [ rustc cargo clippy rustfmt pkg-config ];
        };
      });
}
