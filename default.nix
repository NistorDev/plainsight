{
  pkgs ? import <nixpkgs> { },
  gui ? true,
}:
let
  # eframe/egui 0.38 require rustc >= 1.95; fall back to the pinned nixpkgs
  # from flake.lock on older NixOS channels (e.g. nixos-25.11 has rustc 1.91).
  usePkgs =
    if gui && pkgs.lib.versionOlder pkgs.rustc.version "1.95" then
      let
        lock = builtins.fromJSON (builtins.readFile ./flake.lock);
        n = lock.nodes.nixpkgs.locked;
      in
      import (builtins.fetchTarball {
        url = "https://github.com/${n.owner}/${n.repo}/archive/${n.rev}.tar.gz";
        sha256 = n.narHash;
      }) { system = pkgs.stdenv.hostPlatform.system; }
    else
      pkgs;
in
usePkgs.callPackage ./package.nix { inherit gui; }
