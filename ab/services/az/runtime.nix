{
  cfg,
  lib,
  pkgs,
  matchingRepository,
  publishGitSshCommand,
}: let
  wrapperArgs = lib.optionals (matchingRepository != null) [
    "--set-default"
    "GIT_SSH_COMMAND"
    matchingRepository.gitSshCommand
    "--set-default"
    "AZ_PUBLISH_GIT_SSH_COMMAND"
    publishGitSshCommand
  ];
  frontend = pkgs.runCommand "az-controller-frontend" {nativeBuildInputs = [pkgs.makeWrapper];} ''
    makeWrapper ${lib.getExe' cfg.package "az"} "$out/bin/az" \
      --inherit-argv0 ${lib.escapeShellArgs wrapperArgs}
  '';
  az = lib.getExe' frontend "az";
  controller = pkgs.writeShellScript "az-controller" ''
    set -eu
    reject() { echo "Invalid installed controller request: $1" >&2; exit 2; }
    [[ $# -ge 2 ]] || reject 'expected state child (. for installed root) followed by workflow arguments'
    state=${lib.escapeShellArg cfg.stateDirectory}
    child=$1; shift
    if [[ $child != . ]]; then
      case "/$child/" in *//*|*/./*|*/../*) reject 'expected a relative state child';; esac
      # Only the controller account may write the installed state tree. Never
      # follow a child symlink into another journal (including a dangling link).
      while :; do
        state="''${state%/}/''${child%%/*}"
        [[ ! -L $state ]] || reject 'symlink in state child'
        [[ $child == */* ]] || break
        child=''${child#*/}
      done
    fi
    # The installed paths and transports, not the SSH caller's public env,
    # select the controller.
    [[ -z "''${AZ_CONFIG_OVERRIDE:-}''${NIXBOT_CONFIG_OVERRIDE_PATH:-}" ]] || reject 'managed inventory override'
    unset AZ_{CONFIG,REPO_ROOT,STATE_DIR,CONTROLLER,PUBLISH_GIT_SSH_COMMAND,NIX,GIT,SSH,PRIVILEGE,NIXOS_INSTALL,NIXOS_GENERATE_CONFIG,PROJECTION_BRANCH} \
      GIT_SSH_COMMAND AZ_CONTROLLER_EXECUTION
    export NIXBOT_EXECUTOR_KIND=managed
    exec ${az} _controller ${lib.escapeShellArg cfg.repository} \
      ${lib.escapeShellArg cfg.configPath} "$state" ${lib.escapeShellArg (
      if cfg.projectionBranch == null
      then ""
      else cfg.projectionBranch
    )} "$@"
  '';
in {
  inherit controller;
  package = pkgs.symlinkJoin {
    name = "az-runtime";
    paths = [cfg.package];
    postBuild = ''
      ln -sfn ${az} "$out/bin/az"
    '';
  };
}
