{
  pkgs,
  app,
  sharedApp,
}:
pkgs.runCommand "repo-update-runtime-test" {
  nativeBuildInputs = [app pkgs.gitMinimal pkgs.gnugrep];
} ''
  # The installed command must not need a checkout to display help.
  cd "$TMPDIR"
  update --help | grep -F 'Usage: update'
  if update --repo "$TMPDIR" --report --only-ext; then
    echo "Accepted a Git-less repository" >&2
    exit 1
  fi

  # Resolve the target repository, not the executable's immutable store path.
  git init -q fixture
  cd fixture
  printf '%s\n' '{outputs = {...}: {};}' > flake.nix
  # No external trees, NixOS inventory or network. The local image is not reportable.
  mkdir -p shared/app
  printf '%s\n' 'services:' '  app:' '    image: localhost/nix-local/app:1' >shared/app/compose.yaml
  git add shared/app/compose.yaml
  GITHUB_TOKEN= GH_TOKEN= ${sharedApp}/bin/update --report --skip-flake | grep -F 'podman-compose images:'
  test -f ${sharedApp.support}/staged-package.nix
  test -f ${sharedApp.support}/../self-flake.nix
  test -x ${sharedApp.support}/fetchzip-hashes.sh

  mkdir -p lib/ext pkgs/ext nested
  # No source units, no network, no lock updates.
  GITHUB_TOKEN= GH_TOKEN= update --repo "$PWD" --report --only-ext |
    grep -F 'No external source units selected.'
  (
    cd nested
    GITHUB_TOKEN= GH_TOKEN= update --report --only-ext |
      grep -F 'No external source units selected.'
  )
  # Delegation is explicit. Do not source unrelated executables as Bash units.
  mkdir -p 'lib/ext/managed unit' lib/ext/plain
  printf '{}\n' >'lib/ext/managed unit/sources.nix'
  printf '{}\n' >lib/ext/plain/sources.nix
  cat >'lib/ext/managed unit/update.sh' <<'UNIT'
  #!${pkgs.bash}/bin/bash
  set -Eeuo pipefail
  if [[ $0 == "''${BASH_SOURCE[0]}" ]]; then
    exec "$AB_UPDATE_UNIT" "$0" "$@"
  fi
  main() {
    [[ $UNIT_DIR == "$REPO_ROOT/lib/ext/managed unit" ]]
    init_update_options
    TARGET_FILE=default
    parse_update_args "$@"
    printf 'managed: %s %s\n' "$REPORT" "$TARGET_FILE"
  }
  UNIT
  cat >lib/ext/plain/update.sh <<'PLAIN'
  #!${pkgs.runtimeShell}
  printf 'plain: %s\n' "$1"
  PLAIN
  chmod +x lib/ext/*/update.sh
  ${pkgs.lib.getExe app.unit} 'lib/ext/managed unit/update.sh' --file 'a b' --report | grep -Fx 'managed: 1 a b'
  GITHUB_TOKEN= GH_TOKEN= update --only-ext --report >report
  grep -Fx 'managed: 1 default' report
  grep -Fx 'plain: --report' report
  test ! -e flake.lock
  touch "$out"
''
