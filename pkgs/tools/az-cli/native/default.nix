{
  pkgs,
  nativeNix,
}:
pkgs.stdenv.mkDerivation {
  pname = "az-native";
  version = "4";
  src = ./.;
  dontUnpack = true;
  nativeBuildInputs = [pkgs.pkg-config];
  buildInputs = [nativeNix.libs.nix-cmd];
  buildPhase = ''
    runHook preBuild
    pkg-config --exact-version=2.34.9 nix-cmd
    $CXX -shared -fPIC -fvisibility=hidden -Wall -Wextra -Werror \
      -DAZ_NIX_PROGRAM='"${nativeNix}/bin/nix"' \
      "$src/query.cc" "$src/acquisition.cc" \
      -o libaz-nix.so $(pkg-config --cflags --libs nix-cmd)
    runHook postBuild
  '';
  installPhase = ''
    runHook preInstall
    install -Dm755 libaz-nix.so "$out/lib/libaz-nix.so"
    runHook postInstall
  '';
  meta.platforms = pkgs.lib.platforms.linux;
}
