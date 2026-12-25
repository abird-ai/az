{
  pkgs,
  paths,
  isDnsName,
  ingressComposerFor,
  mkStaticSite,
}: serviceRegistry: declarations: let
  inherit (pkgs) lib;
  composer = ingressComposerFor serviceRegistry;
  hosts = names:
    assert lib.assertMsg (names != [] && lib.all isDnsName names) "nginx static site requires DNS hostnames";
      lib.unique (map lib.toLower names);
  route = {
    domain,
    path,
  }: let
    prefix = lib.removeSuffix "/" path;
  in
    assert lib.assertMsg (paths.isCanonicalAbsolutePath prefix && builtins.match "/[A-Za-z0-9_./-]+" prefix != null)
    "nginx static site requires a literal non-root route path";
      map (serverName: {
        inherit serverName;
        path = prefix;
      }) (hosts serviceRegistry.domains.${domain});
  # Only the site directory is mounted. Store symlinks would escape that mount.
  install = {
    path,
    content,
  }: let
    source = pkgs.writeText "nginx-static-file" content;
  in ''install -Dm444 -T ${source} "$out"/${lib.escapeShellArg path}'';
  site = name: declaration: let
    files = declaration.files or [declaration.file];
    serverNames = hosts (
      lib.optionals (declaration ? domain) serviceRegistry.domains.${declaration.domain}
      ++ (declaration.hostNames or [])
    );
  in
    assert lib.assertMsg (paths.isName name) "invalid nginx static site name: ${name}";
    assert lib.assertMsg (lib.all (file: paths.isRepositoryPath file.path) files) "nginx static site ${name} requires relative file paths";
      mkStaticSite {
        inherit serverNames;
        authRequest =
          if declaration ? edgeAuthClient
          then
            (composer.withEdgeAuthClient declaration.edgeAuthClient).mkEdgeAuth null
            // {publicOrigin = "https://${builtins.head serverNames}";}
          else null;
        rootPath = pkgs.runCommand "nginx-static-${name}" {} (lib.concatMapStringsSep "\n" install files);
        routes = lib.concatMap route (declaration.routes or []);
      };
in
  lib.mapAttrs site declarations
