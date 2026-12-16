{
  pkgs,
  ab,
  azAgent ? ../az-agent,
  nativeNix ? pkgs.nix,
}:
ab.package.withDeps {
  inherit azAgent;
} ({azAgent}: let
  fleetRuntimeInputs = with pkgs; [
    cloudflared
    git
    nativeNix
    openssh
    opentofu
  ];
  buildNativeAdapter =
    if nativeNix.version == "2.34.9"
    then import ./native {inherit pkgs nativeNix;}
    else null;
  compiled = ab.build.rust {
    pkgs = pkgs;
    pname = "az-cli";
    version = "0.1.0";
    projectDir = "pkgs/tools/az-cli";
    # Root and standalone builds share the same dependency constructor by
    # default. An explicit null disables artifact inheritance, not source deps.
    deps = ["pkgs/tools/az-agent"];
    internalDeps = pkgs.lib.optional (azAgent != null) azAgent;
    # `jq` stays in the check environment only: the service-move fake-nix
    # fixture in src/repository.rs transforms a declared move document with it.
    # It is not a runtime or controller-wrapper input; the target health
    # collector carries holds to Rust instead of parsing JSON in-shell.
    nativeCheckInputs = [pkgs.bash pkgs.coreutils pkgs.gitMinimal pkgs.jq pkgs.openssh pkgs.util-linux];
    # The sandbox maps / to the overflow UID, not a trusted ancestor.
    # Exercise repository identity and replacement on the Linux host instead.
    testCargoArgs = [
      "--locked"
      "-p"
      "az-cli"
      "--no-fail-fast"
      "--"
      "--skip"
      "acquisition::development::tests::publication_binds_original_repository_and_rejects_symlink_replacement"
    ];
    # Executable fixtures are published by an isolated writer process so the
    # ordinary parallel Cargo test schedule is safe from ETXTBSY races.
    enableDevShell = true;
    extraPassthru = {
      inherit fleetRuntimeInputs buildNativeAdapter;
      buildNativeNix = nativeNix;
      supportsAzRawWorker = true;
      supportsAzOwnedRuntime = true;
    };
    buildAttrs.doCheck = false;
    meta = {
      description = "Operator control plane for hosts, data, and migrations";
      mainProgram = "az";
      platforms = pkgs.lib.platforms.linux;
    };
  };
in
  # Artifact and check derivations have no installed CLI; wrap only the final build.
  compiled.overrideAttrs (final: old: {
    nativeBuildInputs = (old.nativeBuildInputs or []) ++ [pkgs.makeWrapper];
    passthru = old.passthru // {checks = old.passthru.checks // {build = final.finalPackage;};};
    postInstall =
      (old.postInstall or "")
      + ''
        test -x "$out/bin/az"
        mkdir -p "$out/libexec"
        mv "$out/bin/az" "$out/libexec/az"
        ${pkgs.lib.optionalString (buildNativeAdapter != null) ''
          ln -s ${buildNativeAdapter}/lib/libaz-nix.so "$out/libexec/libaz-nix.so"
        ''}
        makeWrapper "$out/libexec/az" "$out/bin/az" \
          --inherit-argv0 --prefix PATH : ${pkgs.lib.makeBinPath fleetRuntimeInputs}
        # Bash Nixbot owns the public name; Cargo still tests the Rust binary.
        rm -f "$out/bin/nixbot"
      '';
  }))
