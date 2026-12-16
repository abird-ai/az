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
  test ! -e flake.lock
  touch "$out"
''
