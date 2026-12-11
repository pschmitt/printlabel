{
  description = "Brother P-Touch Cube printlabel wrapper";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    nbx = {
      url = "github:pschmitt/nbx";
      inputs.nixpkgs.follows = "nixpkgs";
      inputs.flake-utils.follows = "flake-utils";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
      nbx,
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
        };

        version =
          let
            rev = self.shortRev or (self.dirtyShortRev or "unknown-dirty");
          in
          "${pkgs.lib.substring 0 8 self.lastModifiedDate}-${rev}";

        nbxPkg = nbx.packages.${system}.default;

        fontDir = "${pkgs.dejavu_fonts}/share/fonts/truetype";

        printlabel = pkgs.rustPlatform.buildRustPackage {
          pname = "printlabel";
          inherit version;
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./src
            ];
          };
          cargoLock.lockFile = ./Cargo.lock;

          nativeBuildInputs = [
            pkgs.installShellFiles
            pkgs.makeWrapper
          ];

          env.PRINTLABEL_VERSION = version;

          preCheck = ''
            export PRINTLABEL_FONT_DIR=${fontDir}
          '';

          postInstall =
            pkgs.lib.optionalString (pkgs.stdenv.buildPlatform.canExecute pkgs.stdenv.hostPlatform) ''
              installShellCompletion --cmd printlabel \
                --bash <(COMPLETE=bash $out/bin/printlabel) \
                --fish <(COMPLETE=fish $out/bin/printlabel) \
                --zsh <(COMPLETE=zsh $out/bin/printlabel)
            ''
            + ''
              wrapProgram "$out/bin/printlabel" \
                --prefix PATH : ${
                  pkgs.lib.makeBinPath [
                    pkgs.bluez
                    pkgs.fontconfig
                    pkgs.fzf
                    nbxPkg
                  ]
                } \
                --set-default PRINTLABEL_FONT_DIR ${fontDir}
            '';

          meta = {
            description = "Print text, cable, QR code, image and NetBox labels on a Brother P-touch Cube";
            homepage = "https://github.com/pschmitt/printlabel";
            platforms = pkgs.lib.platforms.linux;
            mainProgram = "printlabel";
          };
        };
      in
      {
        packages.default = printlabel;
        packages.printlabel = printlabel;

        apps.default = {
          type = "app";
          program = "${printlabel}/bin/printlabel";
        };

        devShells.default = pkgs.mkShell {
          inputsFrom = [ printlabel ];
          packages = [
            pkgs.bluez
            pkgs.cargo
            pkgs.clippy
            pkgs.fzf
            nbxPkg
            pkgs.rust-analyzer
            pkgs.rustc
            pkgs.rustfmt
          ];
          PRINTLABEL_FONT_DIR = fontDir;
        };
      }
    );
}
