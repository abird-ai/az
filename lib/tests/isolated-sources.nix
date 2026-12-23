let
  components = ["core" "repo" "runtime" "services" "stack" "system"];
  # Test the registry without AZ's own flake, tooling or test fixtures.
  entries = ["default.nix"] ++ components;
  extract = name: path:
    builtins.path {
      inherit name path;
      filter = entry: type: let
        base = builtins.baseNameOf entry;
      in
        (type != "directory" || base != "tests")
        && (builtins.dirOf entry != toString ../. || builtins.elem base entries);
    };
in {
  inherit components;
  registry = extract "ab-registry-isolated" ../.;
  component = name: extract "ab-${name}-isolated" (../. + "/${name}");

  # Fixtures are separate caller inputs; copy their entire tree.
  fixture = name:
    builtins.path {
      name = "ab-${name}-fixture";
      path = ./fixtures + "/${name}";
    };
}
