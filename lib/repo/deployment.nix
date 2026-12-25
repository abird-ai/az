# Resolve Nix-only capability declarations before exporting an ordinary v1 graph.
{validation}: stacks: let
  inherit (validation.mk "invalid deployment") require requireOnly mergeUniqueAttrs uniqueStrings;
  inherit (builtins) attrNames attrValues concatMap elem mapAttrs removeAttrs;
  collect = f: attrs: concatMap (name: f name attrs.${name}) (attrNames attrs);
  label = value: builtins.isString value && !builtins.hasContext value && builtins.match "[A-Za-z0-9][A-Za-z0-9_.-]*" value != null;
  targets = collect (scope: stack:
    collect (name: target: [
      {
        inherit scope target;
        id = "${scope}/${name}";
      }
    ]) (stack.targets or {}))
  stacks;
  declared =
    builtins.any (stack: stack ? external) (attrValues stacks)
    || builtins.any (entry: entry.target ? provides || entry.target ? bindings || entry.target ? stateAddresses) targets;
  hasCapabilities = deploymentBindings != {} || stateOwners != {} || builtins.any (resource: resource != null) (attrValues resources);

  # Report all occurrences, including repeats in one resource's address list.
  soleOwner = conflict: describe: entries:
    assert require (builtins.length entries == 1) "${conflict}: ${builtins.concatStringsSep ", " (map describe entries)}";
      builtins.head entries;

  stateKey = entry:
    assert require (validation.isNonEmptyString entry.target.state) "${entry.id}: expected a non-empty Terraform state";
      builtins.unsafeDiscardStringContext entry.target.state;
  stateDeclarations = builtins.groupBy stateKey (builtins.filter (entry: entry.target ? state) targets);
  stateTargetIds = mapAttrs (state: entries:
    (soleOwner "Terraform state '${state}' claimed by multiple targets" (entry: entry.id) entries).id)
  stateDeclarations;

  # Native addresses are opaque within a state. They identify the existing
  # owner for comparison; they are not selectors for a partial apply.
  plain = value: builtins.isString value && !builtins.hasContext value && builtins.match "[^[:space:]](.*[^[:space:]])?" value != null;
  ownedResources = target: (target.resources or []) ++ attrNames (target.provides or {});
  stateOwnersFor = {
    id,
    scope,
    target,
  }: let
    inherit (target) stateAddresses;
    owned = ownedResources target;
  in
    assert require (target.type or null == "terraform" && label (target.provider or null) && plain (target.state or null)) "${id}: native addresses need a Terraform provider and explicit state";
    assert require (builtins.isAttrs stateAddresses && stateAddresses != {}) "${id}: expected a non-empty state address map";
      collect (name: addresses:
        assert require (label name && elem name owned) "${id}: unknown state resource ${name}";
        assert require (builtins.isList addresses && addresses != [] && builtins.all plain addresses) "${id}: expected native addresses for ${name}"; [
          {
            name = "${scope}/${name}";
            value = {
              inherit (target) provider state;
              inherit addresses;
              owner = id;
            };
          }
        ])
      stateAddresses;
  # The resource and state checks enforce unique ownership.
  stateOwners =
    builtins.listToAttrs (concatMap stateOwnersFor
      (builtins.filter (entry: entry.target ? stateAddresses) targets));

  # An address is unique only within its declared state.
  resourcesByState = builtins.groupBy (resource: stateOwners.${resource}.state) (attrNames stateOwners);
  indexAddresses = state: names: let
    entries = concatMap (resource:
      map (address: {inherit address resource;}) stateOwners.${resource}.addresses)
    names;
  in
    mapAttrs (address: uses:
      (soleOwner "state '${state}': address '${address}' declared more than once" (use: use.resource) uses).resource)
    (builtins.groupBy (use: use.address) entries);
  deploymentStateResources = builtins.deepSeq stateTargetIds (mapAttrs indexAddresses resourcesByState);

  # Eight hex groups, or one :: replacing at least one group.
  ipv6Host = host: let
    split = separator: value: builtins.filter builtins.isString (builtins.split separator value);
    sides = split "::" host;
    groups = concatMap (side:
      if side == ""
      then []
      else split ":" side)
    sides;
  in
    builtins.isString host
    && !builtins.hasContext host
    && builtins.stringLength host <= 39
    && (
      if builtins.length sides == 1
      then builtins.length groups == 8
      else builtins.length sides == 2 && builtins.length groups < 8
    )
    && builtins.all (group: builtins.match "[0-9A-Fa-f]{1,4}" group != null) groups;
  # The endpoint visible to this caller, not a public origin or credentials.
  validEndpoint = context: endpoint: let
    host = endpoint.host or null;
    port = endpoint.port or null;
  in
    require (builtins.isAttrs endpoint) "${context}: expected a service endpoint"
    && requireOnly ["host" "port"] endpoint context
    && require ((label host || ipv6Host host) && builtins.isInt port && port >= 1 && port <= 65535) "${context}: expected a service host and port";
  # The allocator owns SQL admission. Only its four client fields cross hosts.
  validPostgres = context: settings: let
    identifier = value: builtins.isString value && !builtins.hasContext value && builtins.match "[a-z_][a-z0-9_]{0,62}" value != null;
  in
    require (builtins.isAttrs settings && identifier (settings.database or null) && identifier (settings.role or null)) "${context}: expected a PostgreSQL database and role"
    && validEndpoint context (removeAttrs settings ["database" "role"]);
  validVerbs = context: allowed: verbs:
    require (uniqueStrings context verbs != [] && builtins.all (verb: elem verb allowed) verbs) "${context}: missing or unsupported S3 permissions";
  validS3Prefix = prefix:
    builtins.isString prefix
    && !builtins.hasContext prefix
    && (prefix == "" || builtins.match "[A-Za-z0-9_-][A-Za-z0-9_.-]*(/[A-Za-z0-9_-][A-Za-z0-9_.-]*)*" prefix != null);
  withinPrefix = granted: requested:
    granted == "" || requested == granted || builtins.substring 0 (builtins.stringLength granted + 1) requested == "${granted}/";
  validS3Grant = context: grant:
    require (elem (grant.scheme or null) ["https" "http"]) "${context}: expected an explicit S3 transport"
    && require (validS3Prefix (grant.prefix or null)) "${context}: expected an explicit bucket prefix"
    && validVerbs context ["list" "get" "put" "delete"] (grant.verbs or []);

  validMountPolicy = route: route ? policy && (route.policy == null || plain route.policy);

  httpsHost = claim: let
    match = builtins.match "https:([a-z0-9.-]+)/" claim;
  in
    if match == null
    then null
    else builtins.head match;

  # Only explicit offers export capabilities. A v1 selection label is not one.
  offer = id: owner: declaration: let
    managed = owner != null;
    host = managed && owner.target.type or null == "nixos";
    listener = declaration.kind == "service-endpoint";
    requiredClaim = declaration.requiredClaim or null;
    sitePolicy = declaration.sitePolicy or null;
    siteRoutes = declaration.siteRoutes or {};
    validMount = path: let
      route = siteRoutes.${path};
    in
      builtins.match "/.+" path
      != null
      && builtins.isAttrs route
      && requireOnly ["match" "policy"] route "${id}: ${path}"
      && elem (route.match or null) ["exact" "prefix"]
      && validMountPolicy route
      && require (sitePolicy == null || route.policy == sitePolicy) "${id}: mount ${path} conflicts with the whole-site access policy";
    provider =
      if managed
      then owner.target.provider or null
      else declaration.provider or null;
    output = declaration.output or null;
    operations = declaration.operations or {};
    native = declaration.native or false;
    s3 = declaration.s3 or null;
    fields =
      ["kind" "operations" "native" "requiredClaim"]
      ++ (
        if !managed
        then ["provider" "s3"]
        else if host
        then ["s3" "sitePolicy" "siteRoutes"]
        else ["output"]
      );
    hostOrigin =
      host
      && declaration.kind == "https-origin"
      && requiredClaim != null
      && validation.isDnsName (httpsHost requiredClaim);
    validGrant = operation: consumer: grant: let
      context = "${id}: grant to ${consumer}";
      hostClient = targetTypes.${consumer} == "nixos";
      postgres = host && declaration.kind == "postgres" && operation == "connect" && hostClient;
      extra =
        if postgres
        then ["postgres"]
        else if s3 != null
        then ["endpoint" "scheme" "prefix" "verbs"]
        else if listener || (hostOrigin && operation == "route" && hostClient)
        then ["endpoint"]
        else [];
    in
      require (targetTypes ? ${consumer}) "${id}: unknown consumer ${consumer}"
      && require (builtins.isAttrs grant) "${id}: invalid grant to ${consumer}"
      && requireOnly (["identity" "policy"] ++ extra) grant context
      && (!listener || require hostClient "${context}: service endpoints need a NixOS client")
      && (s3 == null && !listener && !(grant ? endpoint) || validEndpoint context (grant.endpoint or null))
      && (s3 == null || validS3Grant context grant)
      && (!postgres || validPostgres context (grant.postgres or null))
      && require (label (grant.identity or null) && label (grant.policy or null)) "${id}: ${consumer} needs identity and policy references";
    validOperation = operation: let
      grants = operations.${operation};
    in
      require (label operation && builtins.isAttrs grants) "${id}: invalid operation"
      && builtins.all (consumer: validGrant operation consumer grants.${consumer}) (attrNames grants);
  in
    assert require (builtins.isAttrs declaration) "${id}: expected an offer";
    assert requireOnly fields declaration id;
    assert require (requiredClaim == null || (validation.isNonEmptyString requiredClaim && !builtins.hasContext requiredClaim)) "${id}: invalid claim";
    assert require (builtins.isBool native) "${id}: native must be a boolean";
    assert require (label (declaration.kind or null) && label provider) "${id}: missing kind or provider instance";
    assert !(declaration ? sitePolicy) || require (hostOrigin && (sitePolicy == null || plain sitePolicy)) "${id}: sitePolicy needs a canonical host origin and a policy name or null";
    assert !(declaration ? siteRoutes) || require (hostOrigin && builtins.isAttrs siteRoutes && builtins.all validMount (attrNames siteRoutes)) "${id}: expected published mounts on a canonical host origin";
    assert !(declaration ? s3)
    || (
      require (declaration.kind == "bucket" && builtins.isAttrs s3) "${id}: S3 needs a bucket declaration"
      && requireOnly ["bucket" "region"] s3 id
      && require (label (s3.region or null) && label (s3.bucket or null)) "${id}: expected S3 region and bucket"
    );
    assert require (builtins.isAttrs operations && operations != {} && builtins.all validOperation (attrNames operations)) "${id}: invalid operations";
    assert !listener || require (host && requiredClaim == null && attrNames operations == ["connect"]) "${id}: service endpoints need a NixOS owner and only a private connect operation";
    assert require (!managed
      || host
      || (
        owner.target.type or null
        == "terraform"
        && label output
        && owner.target.outputs.${output} or null == "string"
        && label (owner.target.readiness or null)
        && owner.target.outputs.${owner.target.readiness} or null == "bool"
      )) "${id}: expected a Terraform string output and boolean readiness";
      {
        inherit hostOrigin listener native operations output provider requiredClaim s3 siteRoutes;
        kind = declaration.kind;
        owner =
          if managed
          then owner.id
          else null;
      }
      // builtins.intersectAttrs {sitePolicy = null;} declaration;
  targetTypes = builtins.listToAttrs (map (entry: {
      name = entry.id;
      value = entry.target.type or null;
    })
    targets);
  offers = scope: owner:
    collect (name: declaration: let
      id = "${scope}/${name}";
    in [
      {${id} = assert require (label name) "invalid resource ${id}"; offer id owner declaration;}
    ]);
  resources = mergeUniqueAttrs "resource owners" (
    concatMap (entry: let
      inherit (entry) scope target;
    in
      map (name: {"${scope}/${name}" = null;}) (target.resources or [])
      ++ offers scope entry (target.provides or {}))
    targets
    ++ collect (scope: stack: offers scope null (stack.external or {})) stacks
  );

  resolve = scope: consumer: target: input: binding: let
    context = "${consumer}.${input}";
    ref = binding.resource or null;
    kind = binding.kind or binding.resource.kind or null;
    qualified =
      if builtins.isAttrs ref
      then
        assert requireOnly ["scope" "name" "kind"] ref context;
        assert require (label (ref.scope or null) && label (ref.name or null) && ref.kind or null == kind) "${context}: invalid typed reference"; "${ref.scope}/${ref.name}"
      else if label ref
      then "${scope}/${ref}"
      else ref;
    source = resources.${qualified} or null;
    operation = binding.operation or null;
    grant = source.operations.${operation}.${consumer} or null;
    objectStore = (source.s3 or null) != null;
    host = target.type or null == "nixos";
    # A host route adds an activation dependency, never a runtime input.
    hostRoute = source.hostOrigin && operation == "route";
    # Compare the declared mount itself, not URLs that a prefix might cover.
    meetsRoute = path: let
      required = binding.requiredRoutes.${path};
    in
      require (builtins.isAttrs required && validMountPolicy required && source.siteRoutes.${path} or null == required)
      "${context}: ${qualified} does not meet the required mount and access policy at ${path}";
  in
    assert require (builtins.isAttrs binding) "${context}: expected a binding";
    assert requireOnly ["resource" "provider" "kind" "operation" "claim" "verbs" "prefix" "scheme" "requiredGrant" "requireEndpoint" "requiredPolicy" "requiredRoutes" "requiredPostgres" "requiredS3"] binding context;
    assert require (label input && label kind && label operation) "${context}: invalid binding";
    assert require (builtins.isString qualified && source != null) "${context}: unknown resource or missing capability";
    assert require (source.kind == kind && source.provider == (binding.provider or target.provider)) "${context}: incompatible kind or provider instance for ${qualified}";
    assert require (!source.native || source.provider == target.provider) "${context}: native binding crosses provider instances";
    assert require (source.owner != consumer) "${context}: use native references inside one root";
    assert require (grant != null) "${context}: ${operation} not granted by ${qualified}";
    assert !(binding ? requiredGrant)
    || require (binding.requiredGrant == {inherit (grant) identity policy;})
    "${context}: ${qualified} does not grant ${operation} with the required identity and policy";
    assert !source.listener || require (!(binding ? claim)) "${context}: a private listener cannot claim a public name";
    assert require (source.requiredClaim == null || source.requiredClaim == (binding.claim or null)) "${context}: claim does not match ${qualified}";
    assert !(binding ? requireEndpoint)
    || (require (host && hostRoute && builtins.isBool binding.requireEndpoint) "${context}: requireEndpoint needs a boolean on a route between NixOS hosts"
      && require (!binding.requireEndpoint || grant ? endpoint) "${context}: ${qualified} did not grant a private route endpoint");
    assert !(binding ? requiredPolicy)
    || require (
      hostRoute
      && source ? sitePolicy
      && (binding.requiredPolicy == null || plain binding.requiredPolicy)
      && binding.requiredPolicy == source.sitePolicy
    ) "${context}: ${qualified} does not meet the required whole-site access policy";
    assert !(binding ? requiredRoutes)
    || (require (hostRoute && builtins.isAttrs binding.requiredRoutes) "${context}: requiredRoutes needs a host origin and a mount map"
      && builtins.all meetsRoute (attrNames binding.requiredRoutes));
    assert !(binding ? requiredPostgres)
    || require (grant ? postgres && binding.requiredPostgres == {inherit (grant.postgres) database role;})
    "${context}: ${qualified} does not grant the required PostgreSQL database and role";
    assert require (!host || (target.inputs or {}) == {}) "${context}: NixOS only accepts connection.host at runtime";
    assert require (objectStore == (binding ? verbs)) "${context}: specify verbs only for S3 bindings";
    assert !(binding ? requiredS3)
    || require (objectStore && binding.requiredS3 == source.s3)
    "${context}: ${qualified} does not offer the required S3 bucket and region";
    assert !objectStore || validVerbs context grant.verbs binding.verbs;
    assert !(binding ? scheme) || require (objectStore && binding.scheme == grant.scheme) "${context}: expected the S3 transport granted by ${qualified}";
    assert !(binding ? prefix) || require (objectStore && validS3Prefix binding.prefix && withinPrefix grant.prefix binding.prefix) "${context}: expected an S3 prefix within the grant";
    assert if input == "connection.host"
    then
      require (host && kind == "host-address" && operation == "resolve" && source.output != null) "${context}: expected a managed connection.host address"
      && require (!(target.connection or {} ? host)) "${context}: binding shadows a connection host"
    else
      require (!host || objectStore || hostRoute || source.listener || grant ? postgres) "${context}: unsupported NixOS binding"
      && require (!(target.inputs or {} ? ${input})) "${context}: binding shadows an input";
      {
        inherit kind operation;
        inherit (source) owner output provider;
        inherit (grant) identity policy;
        resource = qualified;
        claim = binding.claim or null;
      }
      // (
        if hostRoute && source ? sitePolicy
        then {inherit (source) sitePolicy;}
        else {}
      )
      // (
        if hostRoute && source.siteRoutes != {}
        then {inherit (source) siteRoutes;}
        else {}
      )
      // (
        if source.listener || (hostRoute && grant ? endpoint)
        then {inherit (grant) endpoint;}
        else if grant ? postgres
        then {inherit (grant) postgres;}
        else if !objectStore
        then {}
        else {
          s3 =
            source.s3
            // {
              inherit (binding) verbs;
              inherit (grant) endpoint scheme;
              endpointUrl = "${grant.scheme}://${validation.hostPort grant.endpoint.host grant.endpoint.port}";
              prefix = binding.prefix or grant.prefix;
              addressingStyle = "path";
              auth = "sigv4";
            };
        }
      );
  deploymentBindings = builtins.listToAttrs (concatMap (entry: let
    inherit (entry) id scope target;
  in
    if (target.bindings or {}) != {}
    then [
      {
        name = id;
        value = assert require (elem (target.type or null) ["terraform" "nixos"] && label (target.provider or null)) "${id}: bindings need a Terraform root or NixOS host and a provider instance";
          mapAttrs (resolve scope id target) target.bindings;
      }
    ]
    else [])
  targets);
  # Only resolved bindings count, not every caller named in a grant.
  bindingUses = collect (consumer: bindings:
    collect (name: binding: [
      {
        inherit consumer name;
        inherit (binding) resource claim;
        value = binding.operation;
      }
    ])
    bindings)
  deploymentBindings;
  byConsumer = _: uses:
    mapAttrs (_: builtins.listToAttrs) (builtins.groupBy (use: use.consumer) uses);
  deploymentResourceConsumers = mapAttrs byConsumer (builtins.groupBy (use: use.resource) bindingUses);

  # Omit empty groups and leaves from both grant reports.
  nonEmpty = f: attrs:
    builtins.listToAttrs (collect (name: entry: let
      value = f name entry;
    in
      if value == [] || value == {}
      then []
      else [{inherit name value;}])
    attrs);

  # A consumer may bind several operations on the same resource.
  unusedGrants = name: resource: let
    consumers = deploymentResourceConsumers.${name} or {};
    unused = operation: grants:
      builtins.filter
      (consumer: !elem operation (attrValues (consumers.${consumer} or {})))
      (attrNames grants);
  in
    nonEmpty unused (resource.operations or {});

  unusedS3Verbs = name: resource: let
    consumers = deploymentResourceConsumers.${name} or {};
    unused = operation: consumer: grant: let
      # All prefixes bound by this caller share the operation's grant.
      requested = collect (binding: action:
        if action == operation
        then deploymentBindings.${consumer}.${binding}.s3.verbs
        else [])
      (consumers.${consumer} or {});
    in
      if requested == []
      then []
      else builtins.filter (verb: !elem verb requested) grant.verbs;
  in
    if (resource.s3 or null) == null
    then {}
    else nonEmpty (operation: nonEmpty (unused operation)) resource.operations;

  soleBinding = kind: key:
    soleOwner "${kind} '${key}' claimed by multiple bindings" (use: "${use.consumer}.${use.name}");
  # Compare string content only. Keep the original claim for the lazy index.
  claimKey = use:
    assert require (validation.isNonEmptyString use.claim) "${use.consumer}.${use.name}: expected a non-empty claim";
      builtins.unsafeDiscardStringContext use.claim;
  claims = builtins.groupBy claimKey (builtins.filter (use: use.claim != null) bindingUses);
  claimed = mapAttrs (soleBinding "claim") claims;
  claimOwner = use: {
    inherit (use) consumer;
    binding = use.name;
  };

  # The zone identifies the writer, not a second public name. Preserve the
  # full claim for inspection and check the alias across zone boundaries.
  publicAliases = collect (claim: use: let
    cname = builtins.match "dns:public:[^:]+:([^:]+):CNAME" claim;
  in
    if cname == null
    then []
    else [(use // {alias = validation.toLower (builtins.head cname);})])
  claimed;

  bindingFor = use: deploymentBindings.${use.consumer}.${use.name};
  publicBinding = kind: operation: name: use: let
    binding = bindingFor use;
  in
    if validation.isDnsName name && binding.kind == kind && binding.operation == operation
    then [
      {
        inherit name;
        value = use;
      }
    ]
    else [];
  publications = builtins.listToAttrs (concatMap (use:
    publicBinding "public-hostname" "publish" use.alias use)
  publicAliases);
  gateways = builtins.listToAttrs (collect (claim:
    publicBinding "https-origin" "route" (httpsHost claim))
  claimed);

  # A matching name alone does not connect a DNS publisher to a gateway.
  publicRoute = name: let
    publication = publications.${name} or null;
    route = gateways.${name} or null;
    dns = claimOwner publication;
    gateway = claimOwner route;
    dnsTarget = (bindingFor publication).owner;
  in {
    inherit name;
    value =
      if publication == null
      then {
        inherit gateway;
        status = "https-only";
      }
      else if route == null
      then {
        inherit dns;
        status = "dns-only";
      }
      else if dnsTarget != gateway.consumer
      then {
        inherit dns gateway dnsTarget;
        status = "gateway-mismatch";
      }
      else {
        inherit dns gateway;
        origin = {inherit (bindingFor route) owner resource;};
      };
  };
  routes =
    builtins.partition (entry: entry.value ? origin)
    (map publicRoute (attrNames (publications // gateways)));

  project = scope: name: target: let
    bindings = deploymentBindings."${scope}/${name}" or {};
    # A host-backed service requires its activation unit, not a Terraform output.
    hosts = concatMap (binding:
      if binding.owner != null && binding.output == null
      then [binding.owner]
      else []) (attrValues bindings);
    inputs = builtins.listToAttrs (collect (key: binding:
      if binding.output == null
      then []
      else [
        {
          name = key;
          value = {
            from = binding.owner;
            output = binding.output;
            type = "string";
          };
        }
      ])
    bindings);
  in
    removeAttrs target ["bindings" "provides" "stateAddresses"]
    // (
      if (target.provides or {}) != {}
      then {resources = ownedResources target;}
      else {}
    )
    // (
      if hosts == []
      then {}
      else {
        requires = attrNames (builtins.groupBy (id: id) ((target.requires or []) ++ hosts));
      }
    )
    // (
      if inputs == {}
      then {}
      else if inputs ? "connection.host"
      then {connection = (target.connection or {}) // {host = inputs."connection.host";};}
      else {inputs = (target.inputs or {}) // inputs;}
    );
  graph = {
    schemaVersion = 1;
    stacks =
      if !declared
      then stacks
      else
        mapAttrs (scope: stack:
          removeAttrs stack ["external"]
          // {targets = mapAttrs (project scope) (stack.targets or {});})
        stacks;
  };
in
  if !declared || !hasCapabilities
  then {deployment = graph;}
  else
    builtins.deepSeq {
      inherit deploymentBindings resources stateOwners deploymentStateResources claimed;
      ownership = mapAttrs (soleBinding "public CNAME") (builtins.groupBy (use: use.alias) publicAliases);
      services = uniqueStrings "service owners" (concatMap (entry: map (name: "${entry.scope}/${name}") (entry.target.services or [])) targets);
    } {
      deploymentBindings = deploymentBindings;
      deploymentClaimOwners = builtins.listToAttrs (map (use: {
          name = use.claim;
          value = claimOwner use;
        })
        (attrValues claimed));
      deploymentPublicRoutes = builtins.listToAttrs routes.right;
      deploymentUnpairedRoutes = builtins.listToAttrs routes.wrong;
      inherit deploymentResourceConsumers;
      deploymentUnusedGrants = nonEmpty unusedGrants resources;
      deploymentUnusedS3Verbs = nonEmpty unusedS3Verbs resources;
      deploymentStateOwners = stateOwners;
      inherit deploymentStateResources;
      # v1 cannot verify external facts or enforce workload policy at execution.
      deployment = graph // {inspectionOnly = true;};
    }
