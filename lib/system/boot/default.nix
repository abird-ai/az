{lib, ...}: {
  boot = {
    loader = {
      timeout = 3;
      systemd-boot = {
        enable = true;
        configurationLimit = 10;
        consoleMode = "max";
      };
      efi.canTouchEfiVariables = true;
    };

    # From 26.11 the systemd initrd is mandatory and the switch is removed.
    initrd.systemd.enable = lib.mkIf (lib.versionOlder lib.version "26.11") true;

    # rtc_cmos=m: loaded late it re-applies a reset RTC over the time PID 1
    # restored from the timesync clock file. In initrd the RTC read lands first.
    initrd.availableKernelModules = ["rtc_cmos"];
    tmp.useTmpfs = true;
  };
}
