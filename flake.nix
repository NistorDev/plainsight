{
  description = "Plainsight: processes, history, locked files, ports, services";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      version = "0.8.0";
      each = nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-linux" ];
      build = pkgs: gui: pkgs.callPackage ./package.nix { inherit gui version; };
    in
    {
      overlays.default = final: _prev: {
        plainsight = build final true;
        pmon = build final false;
      };
      packages = each (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = build pkgs true;
          plainsight = build pkgs true;
          # The terminal version only, for servers: nix run .#pmon
          pmon = build pkgs false;
        });
      devShells = each (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          pkg = build pkgs true;
        in
        {
          default = pkgs.mkShell {
            packages = [
              pkgs.rustc
              pkgs.cargo
              pkgs.clippy
              pkgs.rustfmt
              pkgs.rust-analyzer
              pkgs.curl
              pkgs.gh
              pkgs.libnotify
              pkgs.xdg-utils
              pkgs.glib
            ];
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath pkg.runtimeLibs;
          };
        });
    };
}
