{
  pkgs,
  paths,
  isDnsName,
  isLiteralFilename,
  ingressComposerFor,
  mkStaticSite,
  staticReservedPaths,
}: serviceRegistry: declarations: let
  inherit (pkgs) lib;
  composer = ingressComposerFor serviceRegistry;
  hosts = domain: literals: let
    group = lib.optionals (domain != null) serviceRegistry.domains.${domain};
    names = group ++ literals;
  in
    assert lib.assertMsg (domain == null || group != []) "nginx static site domain group is empty";
    assert lib.assertMsg (lib.all isDnsName names) "nginx static site requires DNS hostnames";
      lib.unique (map lib.toLower names);
  authRequest = client: host:
    (composer.withEdgeAuthClient client).mkEdgeAuth null
    // {publicOrigin = "https://${host}";};
  route = {
    domain,
    path,
    edgeAuthClient ? null,
  }: let
    prefix = lib.removeSuffix "/" path;
  in
    assert lib.assertMsg (paths.isCanonicalAbsolutePath prefix && builtins.match "/[A-Za-z0-9_./-]+" prefix != null)
    "nginx static site requires a literal non-root route path";
      map (serverName:
        {
          inherit serverName;
          path = prefix;
        }
        // lib.optionalAttrs (edgeAuthClient != null) {
          authRequest = authRequest edgeAuthClient serverName;
        }) (hosts domain []);
  # Only the site directory is mounted. Store symlinks would escape that mount.
  install = {
    path,
    content,
  }: let
    source = pkgs.writeText "nginx-static-file" content;
  in ''install -Dm444 -T ${source} "$out"/${lib.escapeShellArg path}'';
  site = name: declaration: let
    singlePageApp = declaration.singlePageApp or false;
    files = declaration.files or (lib.optional (declaration ? file) declaration.file);
    serverNames = hosts (declaration.domain or null) (declaration.hostNames or []);
    routes = lib.concatMap route (declaration.routes or []);
    mountAuth = lib.any (mount: mount ? authRequest) routes;
    primaryHost =
      if serverNames == []
      then (builtins.head routes).serverName
      else builtins.head serverNames;
  in
    assert lib.assertMsg (paths.isName name) "invalid nginx static site name: ${name}";
    assert lib.assertMsg (!(declaration ? index) || isLiteralFilename declaration.index) "nginx static site ${name} requires a literal index filename";
    assert lib.assertMsg (!(declaration ? root) || (builtins.isString declaration.root && builtins.hasContext declaration.root && lib.isStorePath declaration.root))
    "nginx static site ${name} requires a package output path";
    assert lib.assertMsg (lib.all (file: paths.isRepositoryPath file.path) files) "nginx static site ${name} requires relative file paths";
    assert lib.assertMsg (serverNames != [] || routes != []) "nginx static site ${name} needs a root or route";
    assert lib.assertMsg (!mountAuth || !(declaration ? edgeAuthClient)) "nginx static site ${name} cannot combine site and route authentication";
    # The renderer keys mounts by host and prefix. A duplicate could hide sign-in.
    assert lib.assertMsg (!mountAuth || lib.allUnique (map (mount: "${mount.serverName}${mount.path}") routes))
    "nginx static site ${name} requires unique mounts for route authentication";
      mkStaticSite {
        inherit serverNames routes singlePageApp;
        index = declaration.index or "index.html";
        reservedPaths = lib.optionals singlePageApp staticReservedPaths;
        authRequest =
          if declaration ? edgeAuthClient
          then authRequest declaration.edgeAuthClient primaryHost
          else null;
        rootPath = declaration.root or (pkgs.runCommand "nginx-static-${name}" {} (lib.concatMapStringsSep "\n" install files));
      };
in
  lib.mapAttrs site declarations
