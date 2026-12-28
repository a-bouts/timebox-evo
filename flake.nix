{
  description = "Local control library and CLI for the Divoom Timebox Evo over Bluetooth (no cloud)";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-26.05-darwin";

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
      timebox-evo = pkgs.rustPlatform.buildRustPackage {
        pname = "timebox-evo";
        version = "0.1.0";
        inherit src;
        cargoLock.lockFile = ./Cargo.lock;
        meta = with pkgs.lib; {
          description = "Local control library and CLI for the Divoom Timebox Evo (Bluetooth, no cloud)";
          mainProgram = "timebox-evo";
          license = licenses.mit;
          platforms = platforms.linux ++ platforms.darwin;
        };
      };

      # Fully static musl binary (Linux only), for distribution outside Nix.
      timebox-evo-static = pkgs.pkgsStatic.rustPlatform.buildRustPackage {
        pname = "timebox-evo";
        version = "0.1.0";
        inherit src;
        cargoLock.lockFile = ./Cargo.lock;
        meta = with pkgs.lib; {
          description = "Local control CLI for the Divoom Timebox Evo (static musl)";
          mainProgram = "timebox-evo";
          license = licenses.mit;
          platforms = [ "x86_64-linux" "aarch64-linux" ];
        };
      };

      container = pkgs.dockerTools.buildLayeredImage {
        name = "timebox-evo";
        tag = "latest";
        contents = [timebox-evo];
        config = {
          Entrypoint = ["${timebox-evo}/bin/timebox-evo"];
          Cmd = ["--help"];
        };
      };
    in {
      inherit timebox-evo container;
      default = timebox-evo;
    } // pkgs.lib.optionalAttrs pkgs.stdenv.isLinux {
      inherit timebox-evo-static;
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
      default = self.packages.${pkgs.system}.timebox-evo;
    });
  };
}
