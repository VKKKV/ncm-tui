{
  description = "ncm-tui — terminal client for NetEase Cloud Music";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      eachSystem =
        f:
        nixpkgs.lib.genAttrs systems (
          system:
          f (
            import nixpkgs {
              inherit system;
            }
          )
        );
    in
    {
      packages = eachSystem (pkgs: rec {
        ncm-tui = pkgs.callPackage ./nix/package.nix { };
        default = ncm-tui;
      });

      devShells = eachSystem (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            rustfmt
            clippy
            mpv
          ];
        };
      });

      formatter = eachSystem (pkgs: pkgs.nixfmt);

      checks = eachSystem (pkgs: {
        default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      });

      apps = eachSystem (pkgs: {
        default = {
          type = "app";
          program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.default}/bin/ncm-tui";
          meta = {
            description = "Terminal client for NetEase Cloud Music";
          };
        };
      });

      overlays.default = final: _prev: {
        ncm-tui = final.callPackage ./nix/package.nix { };
      };

      nixosModules.default =
        {
          config,
          lib,
          pkgs,
          ...
        }:
        import ./nix/module.nix {
          inherit config lib pkgs;
          defaultPackage = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
        };

      nixosModules.ncm-tui = self.nixosModules.default;
    };
}
