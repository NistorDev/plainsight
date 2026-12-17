{
  description = "Plainsight: processes, history, locked files, ports, services";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      each = nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-linux" ];
      build = pkgs: gui:
        let
          inherit (pkgs) lib;
          # The libraries the window opens at start, not at compile time.
          libs = [
            pkgs.libGL
            pkgs.libxkbcommon
            pkgs.wayland
            (pkgs.libx11 or pkgs.xorg.libX11)
            (pkgs.libxcursor or pkgs.xorg.libXcursor)
            (pkgs.libxi or pkgs.xorg.libXi)
            (pkgs.libxrandr or pkgs.xorg.libXrandr)
          ];
        in
        pkgs.rustPlatform.buildRustPackage {
          pname = if gui then "plainsight" else "pmon";
          version = "0.7.0";
          src = lib.fileset.toSource {
            root = ./.;
            fileset = lib.fileset.unions [ ./src ./build.rs ./Cargo.toml ./Cargo.lock ];
          };
          cargoLock.lockFile = ./Cargo.lock;
          buildNoDefaultFeatures = !gui;
          checkNoDefaultFeatures = !gui;
          nativeBuildInputs = lib.optionals gui [ pkgs.makeWrapper pkgs.copyDesktopItems ];
          desktopItems = lib.optionals gui [
            (pkgs.makeDesktopItem {
              name = "plainsight";
              desktopName = "Plainsight";
              exec = "plainsight";
              icon = "utilities-system-monitor";
              categories = [ "System" "Monitor" ];
            })
          ];
          postFixup = lib.optionalString gui ''
            wrapProgram $out/bin/plainsight \
              --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath libs} \
              --prefix PATH : ${lib.makeBinPath [ pkgs.libnotify pkgs.xdg-utils pkgs.glib ]}
          '';
          meta = {
            description = "Process monitor for Windows and Linux, with a 30-day history";
            homepage = "https://github.com/NistorDev/plainsight";
            license = lib.licenses.gpl3Plus;
            mainProgram = if gui then "plainsight" else "pmon";
          };
        };
    in
    {
      packages = each (system: {
        default = build nixpkgs.legacyPackages.${system} true;
        # The terminal version only, for servers: nix run .#pmon
        pmon = build nixpkgs.legacyPackages.${system} false;
      });
    };
}
