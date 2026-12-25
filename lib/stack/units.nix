rec {
  sizeToBytes = size: let
    match = builtins.match "(0|[1-9][0-9]*)(B|[kKmMgG]|[KMGT]iB)?" size;
    number = builtins.fromJSON (builtins.elemAt match 0);
    unit = builtins.elemAt match 1;
    multiplier =
      if unit == "TiB"
      then 1024 * 1024 * 1024 * 1024
      else if builtins.elem unit ["g" "G" "GiB"]
      then 1024 * 1024 * 1024
      else if builtins.elem unit ["m" "M" "MiB"]
      then 1024 * 1024
      else if builtins.elem unit ["k" "K" "KiB"]
      then 1024
      else 1;
  in
    if match == null
    then throw "Unsupported size value: ${size}"
    else if !builtins.isInt number || number > builtins.div 9223372036854775807 multiplier
    then throw "Size exceeds the supported byte range: ${size}"
    else number * multiplier;

  sizesToBytes = sizes: builtins.mapAttrs (_: sizeToBytes) sizes;
}
