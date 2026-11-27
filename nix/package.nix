{
  lib,
  rustPlatform,
  makeWrapper,
  mpv,
}:
rustPlatform.buildRustPackage {
  pname = "ncm-tui";
  version = "0.1.0";

  src = ../.;
  cargoLock.lockFile = ../Cargo.lock;

  nativeBuildInputs = [ makeWrapper ];
  buildInputs = [ mpv ];

  doCheck = false;

  postInstall = ''
    install -Dm644 LICENSE "$out/share/licenses/ncm-tui/LICENSE"
  '';

  postFixup = ''
    wrapProgram $out/bin/ncm-tui --prefix PATH : ${lib.makeBinPath [ mpv ]}
  '';

  meta = {
    description = "Terminal client for NetEase Cloud Music";
    homepage = "https://git.k174.dev/k/ncm-tui";
    license = lib.licenses.gpl3Only;
    mainProgram = "ncm-tui";
    platforms = lib.platforms.linux;
  };
}
