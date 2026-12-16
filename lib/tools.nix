{pkgs}: let
  worktree = import ../ab/repo/worktree {pkgs = pkgs;};
in {
  worktree = worktree;
  rust = pkgs.mkShell {
    packages = with pkgs; [
      (toolchains.rust null).pkg
      gitMinimal
      jq
      openssh
      rsync
      util-linux
      worktree
    ];
    shellHook = worktree.shellHook;
  };
  default = pkgs.mkShellNoCC {
    shellHook = worktree.shellHook;
    packages = with pkgs; [
      alejandra
      bubblewrap
      deadnix
      gitMinimal
      jq
      python3
      ripgrep
      shellcheck-minimal
      shfmt
      statix
      worktree
    ];
  };
  update = import ../ab/repo/update {
    pkgs = pkgs;
    policy = import ./update-policy.nix;
    imageQuery = null;
  };
}
