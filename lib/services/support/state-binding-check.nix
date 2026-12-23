# Preflight is read-only. Only a first install may leave creation to tmpfiles.
{
  lib,
  pkgs,
  role,
  fileSystems,
  selected,
  legacy,
  canonical,
  user,
}: let
  other =
    if selected == legacy
    then canonical
    else legacy;
  q = lib.escapeShellArg;
  parent = builtins.dirOf canonical;
  base = builtins.dirOf parent;
  owner = "/run/current-system/etc/az/${role}";
  mounts =
    lib.filter (path: path != "/" && (path == canonical || lib.hasPrefix "${path}/" canonical))
    (map (fs: fs.mountPoint) (lib.attrValues fileSystems));
  stat = lib.getExe' pkgs.coreutils "stat";
  realpath = lib.getExe' pkgs.coreutils "realpath";
  id = lib.getExe' pkgs.coreutils "id";
in
  lib.optionalString (selected == legacy || selected == canonical) ''
    if [[ -e ${q other} || -L ${q other} ]]; then
      echo 'AZ state binding conflicts with the other default authority; complete the fenced cutover or reverse it first.' >&2
      exit 1
    fi
    ${lib.optionalString (selected == canonical) ''
      check_az_directory() {
        local dir=$1 uid=$2 mode
        if [[ ! -d $dir || -L $dir || $(${realpath} -e -- "$dir") != "$dir" || $(${stat} -c %u -- "$dir") != "$uid" ]]; then
          echo "AZ: expected a real directory owned by uid $uid at $dir" >&2
          exit 1
        fi
        mode=$(${stat} -c %a -- "$dir") || exit 1
        if (( 8#$mode & 022 )); then
          echo "AZ: $dir must not be writable by other accounts" >&2
          exit 1
        fi
      }
      # Never provision underneath a missing data mount.
      ${lib.concatMapStrings (path: ''
          if ! ${lib.getExe' pkgs.util-linux "mountpoint"} -q -- ${q path}; then
            echo ${q "AZ: required state mount is unavailable: ${path}"} >&2
            exit 1
          fi
        '')
        mounts}
      if [[ -L ${q base} || ( -e ${q base} && ! -d ${q base} ) || $(${realpath} -m -- ${q base}) != ${q base} ]]; then
        echo 'AZ: invalid state base ${base}' >&2
        exit 1
      fi
      if [[ -e ${q parent} || -L ${q parent} ]]; then
        check_az_directory ${q parent} 0
      fi
      if [[ -e ${q canonical} || -L ${q canonical} ]]; then
        state_uid=$(${id} -u -- ${q user}) || exit 1
        check_az_directory ${q canonical} "$state_uid"
      elif [[ -e ${q owner} || -L ${q owner} ]]; then
        echo 'AZ: installed ${role} has no state at ${canonical}; check mounts and state bindings' >&2
        exit 1
      fi
    ''}
  ''
