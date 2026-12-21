{
  lib,
  rustPlatform,
  libGL,
  libxkbcommon,
  wayland,
  libx11,
  libxcursor,
  libxi,
  libxrandr,
}:

let
  # winit and glutin load these with dlopen() at runtime, so they are not
  # linked; put them on the binary's RPATH instead.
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
  pname = "briocam";
  version = (lib.importTOML ../Cargo.toml).package.version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../src
      ../tests
      ../packaging
      ../LICENSE
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  postInstall = ''
    install -Dm644 packaging/io.github.lukasvosyka.BrioCam.desktop -t $out/share/applications
    install -Dm644 packaging/io.github.lukasvosyka.BrioCam.svg -t $out/share/icons/hicolor/scalable/apps
    install -Dm644 packaging/io.github.lukasvosyka.BrioCam.metainfo.xml -t $out/share/metainfo
  '';

  postFixup = ''
    patchelf --add-rpath ${lib.makeLibraryPath runtimeLibs} $out/bin/briocam
  '';

  passthru = { inherit runtimeLibs; };

  meta = {
    description = "Logitech BRIO webcam controls: HDR, field of view, zoom, exposure, profiles";
    homepage = "https://github.com/lukasvosyka/briocam";
    license = lib.licenses.gpl3Plus;
    mainProgram = "briocam";
    platforms = lib.platforms.linux;
  };
}
