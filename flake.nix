{
  description = "BrioCam: Logitech BRIO webcam controls for Linux";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.11";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forEachSystem = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forEachSystem (pkgs: rec {
        briocam = pkgs.callPackage ./nix/package.nix { };
        default = briocam;
      });

      overlays.default = final: _prev: {
        briocam = final.callPackage ./nix/package.nix { };
      };

      nixosModules.default = import ./nix/module.nix self;

      devShells = forEachSystem (
        pkgs:
        let
          briocam = self.packages.${pkgs.stdenv.hostPlatform.system}.briocam;
        in
        {
          default = pkgs.mkShell {
            inputsFrom = [ briocam ];
            packages = with pkgs; [
              clippy
              rustfmt
              rust-analyzer
              v4l-utils
            ];
            # `cargo run` needs the libraries the package puts on its RPATH.
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath briocam.runtimeLibs;
          };
        }
      );

      formatter = forEachSystem (pkgs: pkgs.nixfmt-rfc-style);
    };
}
