{
  pkgs,
  buildBun,
  installBin,
}: {
  db = import ./db;
  target = import ./targets {inherit pkgs buildBun installBin;};
}
