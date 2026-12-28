{
  description = "Local CLI to configure a Divoom Timebox Evo over Bluetooth (no cloud)";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = {
    self,
    nixpkgs,
  }: let
    systems = ["x86_64-linux" "aarch64-linux" "x86_64-darwin" "aarch64-darwin"];
    forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
  in {
    packages = forAllSystems (pkgs: let
      src = pkgs.lib.cleanSourceWith {
        src = ./.;
        filter = path: _type: let
          name = baseNameOf path;
        in
          !(builtins.elem name ["target" "result" "result-bin" ".direnv"]);
      };
      divoom-cli = pkgs.rustPlatform.buildRustPackage {
        pname = "divoom-cli";
        version = "0.1.0";
        inherit src;
        cargoLock.lockFile = ./Cargo.lock;
        meta = with pkgs.lib; {
          description = "Local CLI for Divoom Timebox Evo (Bluetooth, no cloud)";
          mainProgram = "divoom-cli";
          license = licenses.mit;
          platforms = platforms.linux ++ platforms.darwin;
        };
      };
    in {
      inherit divoom-cli;
      default = divoom-cli;
    });

    devShells = forAllSystems (pkgs: {
      default = pkgs.mkShell {
        packages = with pkgs; [
          cargo
          rustc
          clippy
          rustfmt
          rust-analyzer
          pkg-config
        ];
      };
    });

    checks = forAllSystems (pkgs: {
      default = self.packages.${pkgs.system}.divoom-cli;
    });
  };
}
