hostnameSet: sites: let
  matches = host: builtins.elem host hostnameSet;
  split = name: site: let
    # The root is one vhost group; each alias belongs to its own host.
    roots = site.serverNames or [];
    rootMatches = builtins.any matches roots;
    mounts = builtins.partition (route: matches route.serverName) (site.routes or []);
    part = keepRoot: routes: let
      serverNames =
        if keepRoot
        then roots
        else [];
    in
      if serverNames == [] && routes == []
      then []
      else [
        {
          inherit name;
          value = site // {inherit serverNames routes;};
        }
      ];
  in {
    matched = part rootMatches mounts.right;
    rest = part (!rootMatches) mounts.wrong;
  };
  parts = builtins.attrValues (builtins.mapAttrs split sites);
  collect = side: builtins.listToAttrs (builtins.concatMap (pair: pair.${side}) parts);
in {
  matched = collect "matched";
  rest = collect "rest";
}
