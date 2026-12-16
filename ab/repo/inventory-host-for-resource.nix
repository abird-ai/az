hosts: resourceId: let
  matches = builtins.filter (name: (hosts.${name}.resourceId or name) == resourceId) (builtins.attrNames hosts);
in
  if builtins.length matches == 1
  then builtins.head matches
  else throw "host resource ${resourceId} does not resolve to exactly one inventory host"
