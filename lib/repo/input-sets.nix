{lib}: {
  inputs,
  definitions,
  overlaysFor,
}: let
  # The default set names the canonical flake inputs seen by modules and overlays.
  defaults = definitions.default or {};
  mkInputSet = name: overrides: let
    selected = builtins.mapAttrs (_: inputName: inputs.${inputName}) (defaults // overrides);
    inputSetInputs = inputs // lib.mapAttrs' (key: value: lib.nameValuePair (defaults.${key} or key) value) selected;
  in
    selected
    // {
      inherit name;
      inputs = inputSetInputs;
      overlays = overlaysFor inputSetInputs;
    };
in
  builtins.mapAttrs mkInputSet definitions
