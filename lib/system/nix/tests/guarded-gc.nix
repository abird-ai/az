{pkgs}: let
  lib = pkgs.lib;
  lockPath = "/build/nix-store-gc-test.lock";
  checkExclusive = ''
    if ${lib.getExe' pkgs.util-linux "flock"} --nonblock --shared ${lockPath} true; then
      echo "GC must hold an exclusive lock" >&2
      exit 1
    fi
  '';
  systemComponent = import ../.. {core = import ../../../core;};
  gc = systemComponent.nix.guardedGc {
    inherit lib lockPath pkgs;
    beforeGc = ''
      ${checkExclusive}
      echo pruning >> events
    '';
    nixCollectGarbageProgram = pkgs.writeShellScript "fake-nix-collect-garbage" ''
      ${checkExclusive}
      printf '%s\n' "$@" >> events
    '';
  };
  collect = lib.getExe gc.guardedGc;
in
  pkgs.runCommand "guarded-nix-gc-test" {nativeBuildInputs = [pkgs.util-linux];} ''
    touch ${lockPath}
    exec 8<${lockPath}
    flock --shared 8
    if flock --nonblock --exclusive ${lockPath} true; then
      echo "exclusive GC lock passed an active build lease" >&2
      exit 1
    fi
    ${collect} --delete-older-than 14d &
    gc_pid=$!
    flock --unlock 8
    exec 8<&-
    wait "$gc_pid"
    ${collect} --dry-run
    ${collect} --help
    ${collect} --version
    printf '%s\n' pruning --delete-older-than 14d --dry-run --help --version | diff -u - events
    touch "$out"
  ''
