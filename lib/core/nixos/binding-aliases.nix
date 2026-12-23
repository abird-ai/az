{lib}:
lib.mkOption {
  type = lib.types.listOf (lib.types.strMatching "[A-Za-z0-9][A-Za-z0-9_-]{0,63}");
  default = [];
  apply = aliases: assert lib.assertMsg (lib.allUnique aliases) "duplicate service binding alias"; aliases;
  description = "Additional exact logical selectors for this service on the host.";
}
