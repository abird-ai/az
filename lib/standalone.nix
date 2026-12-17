# Distribution for conventional x86_64 glibc hosts, not the NixOS worker.
{
  pkgs,
  cli,
}:
pkgs.runCommand "az-standalone" {
  nativeBuildInputs = [pkgs.patchelf];
  allowedReferences = [];
} ''
  install -Dm755 ${cli}/libexec/az "$out/bin/az"
  # Clear the old string too: removing only DT_RUNPATH keeps store references.
  patchelf --set-interpreter /lib64/ld-linux-x86-64.so.2 --set-rpath "" "$out/bin/az"
  patchelf --remove-rpath "$out/bin/az"
  test "$(patchelf --print-needed "$out/bin/az" | sort)" = "$(printf '%s\n' \
    ld-linux-x86-64.so.2 libc.so.6 libgcc_s.so.1)"
''
