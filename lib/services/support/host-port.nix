# Registry addresses are bare; consumer host overrides can already be bracketed.
{
  host,
  port,
  ...
}: let
  address =
    if builtins.match ".*:.*" host != null && builtins.match "[[].*[]]" host == null
    then "[${host}]"
    else host;
in "${address}:${toString port}"
