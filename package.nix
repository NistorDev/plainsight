{
  lib,
  rustPlatform,
  makeWrapper,
  copyDesktopItems,
  makeDesktopItem,
  curl,
  libGL,
  libxkbcommon,
  wayland,
  libx11 ? xorg.libX11,
  libxcursor ? xorg.libXcursor,
  libxi ? xorg.libXi,
  libxrandr ? xorg.libXrandr,
  xorg ? { },
  libnotify,
  xdg-utils,
  glib,
  gui ? true,
  version ? (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version,
}:
let
  # The libraries the window opens at start, not at compile time.
  runtimeLibs = [
    libGL
    libxkbcommon
    wayland
    libx11
    libxcursor
    libxi
    libxrandr
  ];
in
rustPlatform.buildRustPackage {
  pname = if gui then "plainsight" else "pmon";
  inherit version;
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./src
      ./build.rs
      ./Cargo.toml
      ./Cargo.lock
    ];
  };
  cargoLock.lockFile = ./Cargo.lock;
  buildNoDefaultFeatures = !gui;
  checkNoDefaultFeatures = !gui;
  nativeBuildInputs = lib.optionals gui [
    makeWrapper
    copyDesktopItems
  ];
  nativeCheckInputs = [ curl ];
  preBuild = lib.optionalString gui ''
    export PLAINSIGHT_ICON_DIR="$NIX_BUILD_TOP/icons"
  '';
  postInstall = lib.optionalString gui ''
    mkdir -p "$out/share/icons"
    cp -r "$NIX_BUILD_TOP/icons/hicolor" "$out/share/icons/"
  '';
  desktopItems = lib.optionals gui [
    (makeDesktopItem {
      name = "plainsight";
      desktopName = "Plainsight";
      comment = "Process and system monitor with a 30-day history";
      exec = "plainsight";
      icon = "plainsight";
      startupWMClass = "plainsight";
      categories = [
        "System"
        "Monitor"
      ];
    })
  ];
  postFixup = lib.optionalString gui ''
    wrapProgram $out/bin/plainsight \
      --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath runtimeLibs} \
      --prefix PATH : ${
        lib.makeBinPath [
          curl
          libnotify
          xdg-utils
          glib
        ]
      }
  '';
  passthru = {
    inherit runtimeLibs;
  };
  meta = {
    description = "Process monitor for Windows and Linux, with a 30-day history";
    homepage = "https://github.com/NistorDev/plainsight";
    license = lib.licenses.gpl3Plus;
    mainProgram = if gui then "plainsight" else "pmon";
    platforms = lib.platforms.linux;
  };
}
