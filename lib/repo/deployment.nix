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
    || builtins.any (entry: entry.target ? provides || entry.target ? bindings) targets;
  hasCapabilities = deploymentBindings != {} || builtins.any (resource: resource != null) (attrValues resources);

  # Only explicit offers export capabilities. A v1 selection label is not one.
  offer = id: owner: declaration: let
    managed = owner != null;
    host = managed && owner.target.type or null == "nixos";
    requiredClaim = declaration.requiredClaim or null;
    provider =
      if managed
      then owner.target.provider or null
      else declaration.provider or null;
    output = declaration.output or null;
    operations = declaration.operations or {};
    native = declaration.native or false;
    fields =
      ["kind" "operations" "native" "requiredClaim"]
      ++ (
        if !managed
        then ["provider"]
        else if host
        then []
        else ["output"]
      );
    validGrant = consumer: grant:
      require (elem consumer targetIds) "${id}: unknown consumer ${consumer}"
      && require (builtins.isAttrs grant) "${id}: invalid grant to ${consumer}"
      && requireOnly ["identity" "policy"] grant "${id}: grant to ${consumer}"
      && require (label (grant.identity or null) && label (grant.policy or null)) "${id}: ${consumer} needs identity and policy references";
    validOperation = operation: let
      grants = operations.${operation};
    in
      require (label operation && builtins.isAttrs grants) "${id}: invalid operation"
      && builtins.all (consumer: validGrant consumer grants.${consumer}) (attrNames grants);
  in
    assert require (builtins.isAttrs declaration) "${id}: expected an offer";
    assert requireOnly fields declaration id;
    assert require (requiredClaim == null || (validation.isNonEmptyString requiredClaim && !builtins.hasContext requiredClaim)) "${id}: invalid claim";
    assert require (builtins.isBool native) "${id}: native must be a boolean";
    assert require (label (declaration.kind or null) && label provider) "${id}: missing kind or provider instance";
    assert require (builtins.isAttrs operations && operations != {} && builtins.all validOperation (attrNames operations)) "${id}: invalid operations";
    assert require (!managed
      || host
      || (
        owner.target.type or null
        == "terraform"
        && label output
        && owner.target.outputs.${output} or null == "string"
        && label (owner.target.readiness or null)
        && owner.target.outputs.${owner.target.readiness} or null == "bool"
      )) "${id}: expected a Terraform string output and boolean readiness"; {
      inherit native operations output provider requiredClaim;
      kind = declaration.kind;
      owner =
        if managed
        then owner.id
        else null;
    };
  targetIds = map (entry: entry.id) targets;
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
  in
    assert require (builtins.isAttrs binding) "${context}: expected a binding";
    assert requireOnly ["resource" "provider" "kind" "operation" "claim"] binding context;
    assert require (label input && label kind && label operation) "${context}: invalid binding";
    assert require (builtins.isString qualified && source != null) "${context}: unknown resource or missing capability";
    assert require (source.kind == kind && source.provider == (binding.provider or target.provider)) "${context}: incompatible kind or provider instance for ${qualified}";
    assert require (!source.native || source.provider == target.provider) "${context}: native binding crosses provider instances";
    assert require (source.owner != consumer) "${context}: use native references inside one root";
    assert require (grant != null) "${context}: ${operation} not granted by ${qualified}";
    assert require (source.requiredClaim == null || source.requiredClaim == (binding.claim or null)) "${context}: claim does not match ${qualified}";
    assert require (!(target.inputs or {} ? ${input})) "${context}: binding shadows an input"; {
      inherit kind operation;
      inherit (source) owner output provider;
      inherit (grant) identity policy;
      resource = qualified;
      claim = binding.claim or null;
    };
  deploymentBindings = builtins.listToAttrs (concatMap (entry: let
    inherit (entry) id scope target;
  in
    if (target.bindings or {}) != {}
    then [
      {
        name = id;
        value = assert require (target.type or null == "terraform" && label (target.provider or null)) "${id}: bindings need a Terraform root and provider instance";
          mapAttrs (resolve scope id target) target.bindings;
      }
    ]
    else [])
  targets);
  claims = concatMap (bindings:
    concatMap (binding:
      if binding.claim == null
      then []
      else [binding.claim]) (attrValues bindings)) (attrValues deploymentBindings);

  project = scope: name: target: let
    bindings = deploymentBindings."${scope}/${name}" or {};
    # A host-backed service requires its activation unit, not a Terraform output.
    hosts = concatMap (binding:
      if binding.owner != null && binding.output == null
      then [binding.owner]
      else []) (attrValues bindings);
    inputs = collect (key: binding:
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
    bindings;
  in
    removeAttrs target ["bindings" "provides"]
    // (
      if (target.provides or {}) != {}
      then {resources = (target.resources or []) ++ attrNames target.provides;}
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
      if inputs == []
      then {}
      else {inputs = (target.inputs or {}) // builtins.listToAttrs inputs;}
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
      inherit deploymentBindings resources;
      ownership = uniqueStrings "exclusive claims" claims;
      services = uniqueStrings "service owners" (concatMap (entry: map (name: "${entry.scope}/${name}") (entry.target.services or [])) targets);
      states = uniqueStrings "Terraform states" (concatMap (entry:
        if entry.target ? state
        then [entry.target.state]
        else [])
      targets);
    } {
      deploymentBindings = deploymentBindings;
      # v1 cannot verify external facts or enforce workload policy at execution.
      deployment = graph // {inspectionOnly = true;};
    }
