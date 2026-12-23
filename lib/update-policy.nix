{
  sourceRoots = {};
  childFlakes = {
    root = "pkgs";
    binder = "lib/project.nix";
    opaquePackageChildren = ["vendor"];
    inputs = {
      nixpkgs = {
        repository = "nixos/nixpkgs";
        required = true;
        refPattern = ''nixos-[0-9]{2}\.(05|11)'';
        refDescription = "NixOS release branch";
      };
      flake-utils.required = true;
      crane = {
        repository = "ipetkov/crane";
        required = true;
        refPattern = ''v[0-9]+\.[0-9]+\.[0-9]+'';
        refDescription = "version tag (vX.Y.Z)";
      };
    };
  };
  images = {
    sharedOnly = true;
    sharedRoot = "lib/services";
    evenMinorStable = ["registry-1.docker.io/library/nginx" "docker.io/library/nginx"];
  };
}
