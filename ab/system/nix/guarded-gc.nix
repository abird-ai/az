{
  lib,
  pkgs,
  lockPath ? "/nix/var/nix",
  nixCollectGarbageProgram ? "${pkgs.nix}/bin/nix-collect-garbage",
  beforeGc ? "",
}: let
  flock = lib.getExe' pkgs.util-linux "flock";
  lockScript = ''
    exec 9<${lib.escapeShellArg lockPath}
    ${flock} --exclusive 9
  '';
in {
  lockPath = lockPath;
  lockScript = lockScript + beforeGc;

  guardedGc = pkgs.writeShellApplication {
    name = "guarded-nix-collect-garbage";
    text = ''
      ${lockScript}
      ${lib.optionalString (beforeGc != "") ''
        case " $* " in
          *' --dry-run '* | *' --help '* | *' --version '*) ;;
          *) ${beforeGc} ;;
        esac
      ''}
      exec ${lib.escapeShellArg nixCollectGarbageProgram} "$@"
    '';
  };
}
