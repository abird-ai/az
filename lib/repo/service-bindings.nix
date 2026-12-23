# Query only. No binding data enters the move basis or projection snapshot.
{
  lib,
  scopes,
  scopeCatalog,
  defaultSelection,
  placements,
  hosts,
  resourceForPlacement,
  localNamesFor,
  serviceResourcesByHost,
}: {
  services,
  stack ? null,
  scope ? null,
  host ? null,
  source ? null,
  target ? null,
}: let
  fail = message: throw "service binding: ${message}";
  inventoryHost = import ./inventory-host-for-resource.nix hosts;
  select = service: let
    declares = name: builtins.hasAttr service (scopes.${name}.serviceRegistry.services or {});
    matching = builtins.filter (name:
      (scope == null || name == scope)
      && (stack == null || scopeCatalog.${name}.stack == stack)
      && declares name) (builtins.attrNames scopes);
    stable = builtins.filter (name: builtins.hasAttr service (placements.${name} or {})) matching;
    defaults = builtins.filter (name: defaultSelection != null && name == defaultSelection.scope) matching;
    canonical = builtins.filter (name: scopeCatalog.${name}.placement == null) matching;
    candidates =
      if scope != null
      then matching
      else if stable != []
      then stable
      else if defaults != []
      then defaults
      else canonical;
  in
    if builtins.length candidates == 1
    then builtins.head candidates
    else if candidates == []
    then fail "no selected scope declares ${service}"
    else fail "ambiguous scopes for ${service}: ${builtins.concatStringsSep ", " candidates}; pass --scope";

  bind = service: name: writer: let
    # --host names a configured inventory entry directly. It can be a checkout
    # configuration outside the repository's deployment inventory.
    row = hosts.${name} or null;
    declarations = serviceResourcesByHost.${name} or (fail "no service declarations on ${name}");
    # An explicit host also accepts its canonical service name verbatim.
    local = lib.unique (localNamesFor name service ++ lib.optional (host != null && declarations ? ${service}) service);
    prefix = "service:";
    resourceName =
      if writer != null
      then
        if lib.hasPrefix prefix writer
        then lib.removePrefix prefix writer
        else fail "invalid writer for ${service}"
      else if builtins.length local == 1
      then builtins.head local
      else fail "${name} has no unique declared binding for ${service}";
  in
    if resourceName == "" || !(declarations ? ${resourceName})
    then fail "undeclared resource ${resourceName} on ${name}"
    else if writer != null && lib.any (alias: alias != resourceName) local
    then fail "local binding disagrees with writer for ${service} on ${name}"
    else {
      kind = "host";
      host = name;
      host_resource =
        if row == null
        then null
        else "host:${row.resourceId or name}";
      resource = "service:${resourceName}";
    };

  resolve = service: let
    selected = select service;
    registry = scopes.${selected}.serviceRegistry;
    spec = registry.serviceFor service;
    group = registry.placementForService service;
    resourceIdFor = role: resourceForPlacement ((registry.hostIdentityForGroup role group) // {scope = selected;});
    placed = inventoryHost (resourceIdFor spec.role);
    stable = builtins.hasAttr service (placements.${selected} or {});
    migration = spec.migration or null;
    writer =
      if migration == null
      then null
      else if builtins.isString (migration.writerResource or null)
      then migration.writerResource
      else fail "missing writer for ${service}";
    # Moves also use the role resource identity in the retained projection contract.
    moveRoleMatches = endpoint: role: let
      id = resourceIdFor role;
    in
      id == (hosts.${endpoint}.resourceId or endpoint) && id == registry.roles.${role}.host && inventoryHost id == endpoint;
  in
    if host != null
    then {
      inherit service;
      placement = null;
      binding = bind service host null;
      destination = null;
    }
    else
      assert source == null || stable || fail "no stable placement for ${selected}/${service}";
      assert source == null || source == placed || fail "${service} is placed on ${placed}, not ${source}";
      assert source == null || (migration != null && builtins.elem spec.role migration.eligibleRoles && moveRoleMatches source spec.role) || fail "source outside migration authority for ${service}";
      assert target == null || (target != source && hosts ? ${target} && builtins.length (builtins.filter (moveRoleMatches target) migration.eligibleRoles) == 1) || fail "target outside migration authority for ${service}"; {
        inherit service;
        placement = {
          scope = selected;
          inherit (scopeCatalog.${selected}) owner stack;
          stable = stable;
        };
        binding = bind service placed writer;
        destination =
          if target == null
          then null
          else bind service target writer;
      };
in
  assert stack == null || scope == null || fail "stack and scope are mutually exclusive";
  assert (source == null) == (target == null) && (host == null || source == null) || fail "invalid host selection";
    map resolve services
