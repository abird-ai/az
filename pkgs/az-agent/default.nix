{
  pkgs,
  ab,
}:
ab.build.rust {
  pkgs = pkgs;
  pname = "az-agent";
  version = "0.1.0";
  projectDir = "pkgs/az-agent";
  # Executable fixtures are published by an isolated writer process so the
  # ordinary parallel Cargo test schedule is safe from ETXTBSY races.
  buildAttrs.doCheck = false;
  extraPassthru = {
    supportsAzRawWorker = true;
    supportsAzOwnedRuntime = true;
  };
  # Run these fixtures in the native workspace gate. The sandbox remaps the
  # owner of / and /tmp, so relocation fails before it reaches the state locks.
  testCargoArgs =
    ["--locked" "-p" "az-agent" "--"]
    ++ ["--skip" "state::tests::relocation_"]
    # Executor fixtures also need host devices, ACLs, set-id bits or executables.
    ++ builtins.concatMap (name: ["--skip" "build_executor::${name}"]) [
      "private_sources::tests::"
      "store_interlock::tests::"
      "journal::tests::driver_tests::"
      "journal::maintenance::tests::worker_exclusive_lock"
      "build_worker::caller_view::tests::caller_devices"
      "private_tree::tests::inherited_acl_entries"
      "private_tree::tests::permissions_strip_special_bits"
      "preparation::git_context::window::tests::executable_namespace_watches"
      "process::offline::tests::offline_kernel_fork_exec"
    ];
  # The transfer tests resolve `rsync` from PATH (`executable_in_path("rsync")`).
  nativeCheckInputs = [pkgs.rsync];
  enableDevShell = true;
  meta = {
    description = "Durable host-local service and migration enforcement agent";
    mainProgram = "az-agent";
    platforms = pkgs.lib.platforms.linux;
  };
}
