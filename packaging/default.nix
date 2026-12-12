# From the source root: nix-build packaging/default.nix
{ pkgs ? import <nixpkgs> {} }:
let
  inherit (pkgs) lib;
  # winit/glutin load these dynamically, so linking alone cannot find them.
  gui = with pkgs; [
    libGL wayland libxkbcommon libx11 libxcb libxcursor libxext
    libxfixes libxi libxrandr
  ];
  app = "io.github.mars-ssh";
in
pkgs.rustPlatform.buildRustPackage {
  pname = "mars-ssh";
  version = (builtins.fromTOML (builtins.readFile ../Cargo.toml)).package.version;
  src = lib.fileset.toSource {
    root = ./..;
    fileset = lib.fileset.unions [
      ../Cargo.toml ../Cargo.lock ../src
      (lib.fileset.maybeMissing ../assets)
      (lib.fileset.maybeMissing ../tests)
      ./io.github.mars-ssh.desktop ./io.github.mars-ssh.svg
    ];
  };
  cargoLock.lockFile = ../Cargo.lock;
  nativeBuildInputs = [ pkgs.pkg-config pkgs.patchelf pkgs.desktop-file-utils ];
  buildInputs = gui;
  postPatch = ''
    substituteInPlace src/credentials.rs \
      --replace-fail "/usr/bin/secret-tool" "${lib.getBin pkgs.libsecret}/bin/secret-tool"
    substituteInPlace src/typography.rs --replace-fail "/usr/bin/fc-match" "${lib.getBin pkgs.fontconfig}/bin/fc-match"
    substituteInPlace src/session.rs \
      --replace-fail "/usr/bin/ssh" "${pkgs.openssh}/bin/ssh" \
      --replace-fail "/bin/bash" "${pkgs.bashInteractive}/bin/bash"
  '';
  postInstall = ''
    install -Dm644 -t "$out/share/licenses/mars-ssh" assets/fonts/*-OFL.txt
    desktop-file-validate packaging/${app}.desktop
    install -Dm644 packaging/${app}.desktop "$out/share/applications/${app}.desktop"
    install -Dm644 packaging/${app}.svg "$out/share/icons/hicolor/scalable/apps/${app}.svg"
  '';
  postFixup = ''
    patchelf --add-rpath "${lib.makeLibraryPath gui}" "$out/bin/mars-ssh"
  '';
  meta = {
    description = "Desktop OpenSSH client with split terminal panes";
    platforms = lib.platforms.linux;
    mainProgram = "mars-ssh";
  };
}
