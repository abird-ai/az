{
  config,
  options,
  ...
}: let
  fdLimit = toString config.x.fdLimit;
in {
  config = {
    systemd = {
      settings.Manager = {
        # Notify pre-timeout
        RuntimeWatchdogPreSec = "60s";
        # Reboot if PID 1 hangs (set to "off" to disable)
        RuntimeWatchdogSec =
          if config.x.panicReboot == 1
          then "5min"
          else "off";
        # HW watchdog reset limit during shutdown/reboot
        RebootWatchdogSec = "5min";
        DefaultLimitNOFILE = fdLimit;
      };

      user =
        if options.systemd.user ? settings.Manager
        then {settings.Manager.DefaultLimitNOFILE = fdLimit;}
        else {extraConfig = "DefaultLimitNOFILE=${fdLimit}\n";};

      # Misc systemd
      targets.machines.enable = true;
    };

    services = {
      dbus.implementation = "broker";
      logind.settings.Login = {
        HandleLidSwitch = "suspend";
        HandleLidSwitchExternalPower = "ignore";
        HandleLidSwitchDocked = "ignore";
      };
    };
  };
}
