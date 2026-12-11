{
  description = "Print text, cable, QR code, image and NetBox labels on a Brother P-touch Cube";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    crane.url = "github:ipetkov/crane";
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
      crane,
      nbx,
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
        };
        inherit (pkgs) lib;

        craneLib = crane.mkLib pkgs;

        version =
          let
            rev = self.shortRev or (self.dirtyShortRev or "unknown-dirty");
          in
          "${lib.substring 0 8 self.lastModifiedDate}-${rev}";

        nbxPkg = nbx.packages.${system}.default;

        fontDir = "${pkgs.dejavu_fonts}/share/fonts/truetype";

        commonArgs = {
          pname = "printlabel";
          inherit version;
          src = craneLib.cleanCargoSource ./.;
          strictDeps = true;
          env.PRINTLABEL_VERSION = version;
          # The rendering tests need the fonts the package ships with.
          PRINTLABEL_FONT_DIR = fontDir;
        };

        # Dependencies alone, so a source change rebuilds only printlabel.
        # A fixed version keeps them cached across commits.
        cargoArtifacts = craneLib.buildDepsOnly (
          builtins.removeAttrs commonArgs [ "env" ] // { version = "deps"; }
        );

        printlabel = craneLib.buildPackage (
          commonArgs
          // {
            inherit cargoArtifacts;

            nativeBuildInputs = [
              pkgs.installShellFiles
              pkgs.makeWrapper
            ];

            postInstall =
              lib.optionalString (pkgs.stdenv.buildPlatform.canExecute pkgs.stdenv.hostPlatform) ''
                installShellCompletion --cmd printlabel \
                  --bash <(COMPLETE=bash $out/bin/printlabel) \
                  --fish <(COMPLETE=fish $out/bin/printlabel) \
                  --zsh <(COMPLETE=zsh $out/bin/printlabel)
              ''
              + ''
                wrapProgram "$out/bin/printlabel" \
                  --prefix PATH : ${
                    lib.makeBinPath [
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
              platforms = lib.platforms.linux;
              mainProgram = "printlabel";
            };
          }
        );
      in
      {
        packages.default = printlabel;
        packages.printlabel = printlabel;

        apps.default = {
          type = "app";
          program = "${printlabel}/bin/printlabel";
        };

        checks = {
          inherit printlabel;
          clippy = craneLib.cargoClippy (
            commonArgs
            // {
              inherit cargoArtifacts;
              cargoClippyExtraArgs = "--all-targets -- --deny warnings";
            }
          );
          fmt = craneLib.cargoFmt { inherit (commonArgs) pname version src; };
        };

        devShells.default = craneLib.devShell {
          checks = self.checks.${system};
          packages = [
            pkgs.bluez
            pkgs.fontconfig
            pkgs.fzf
            nbxPkg
            pkgs.rust-analyzer
          ];
          PRINTLABEL_FONT_DIR = fontDir;
        };
      }
    );
}
