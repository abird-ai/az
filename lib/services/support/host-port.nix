# Registry hosts are bare addresses, not URL authorities.
{
  host,
  port,
  ...
}: let
  address =
    if builtins.match ".*:.*" host != null
    then "[${host}]"
    else host;
in "${address}:${toString port}"
