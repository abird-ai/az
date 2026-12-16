{
  pkgs,
  systemd,
}:
pkgs.writeShellApplication {
  name = "az-unit-handoff";
  runtimeInputs = [systemd];
  text = builtins.readFile ./unit-handoff.sh;
}
