{
  config,
  lib,
  pkgs,
  defaultPackage,
  ...
}:
let
  cfg = config.services.ncm-tui;
in
{
  options.services.ncm-tui = {
    enable = lib.mkEnableOption "the ncm-tui headless daemon";

    package = lib.mkOption {
      type = lib.types.package;
      default = defaultPackage;
      defaultText = lib.literalExpression "ncm-tui.packages.\${system}.default";
      description = "The ncm-tui package to run.";
    };

    user = lib.mkOption {
      type = lib.types.str;
      default = "ncm-tui";
      description = "User running the headless daemon.";
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "ncm-tui";
      description = "Group running the headless daemon.";
    };

    stateDirectory = lib.mkOption {
      type = lib.types.str;
      default = "ncm-tui";
      description = "StateDirectory name below /var/lib.";
    };

    runtimeDirectory = lib.mkOption {
      type = lib.types.str;
      default = "ncm-tui";
      description = "RuntimeDirectory name below /run.";
    };

    cookieFile = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "/run/secrets/ncm-tui-cookie";
      description = ''
        Optional readable cookie file. It is loaded as a systemd credential
        and passed through NCM_COOKIE_FILE instead of being copied into the
        Nix store.
      '';
    };

    extraGroups = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ "audio" ];
      description = "Supplementary groups for audio output through mpv.";
    };

    extraArgs = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Additional arguments passed to ncm-tui --headless.";
    };

    environment = lib.mkOption {
      type = lib.types.attrsOf lib.types.str;
      default = { };
      description = "Additional non-secret environment variables.";
    };

    restart = lib.mkOption {
      type = lib.types.str;
      default = "on-failure";
      description = "systemd Restart= policy.";
    };
  };

  config = lib.mkIf cfg.enable {
    users.groups = lib.optionalAttrs (cfg.group == "ncm-tui") {
      ncm-tui = { };
    };

    users.users.${cfg.user} = {
      isSystemUser = true;
      group = cfg.group;
      home = "/var/lib/${cfg.stateDirectory}";
      createHome = false;
      extraGroups = cfg.extraGroups;
    };

    environment.systemPackages = [ cfg.package ];

    systemd.services.ncm-tui = {
      description = "ncm-tui headless music daemon";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [
        "network-online.target"
        "sound.target"
      ];

      environment =
        cfg.environment
        // {
          XDG_STATE_HOME = "/var/lib";
          XDG_RUNTIME_DIR = "/run/${cfg.runtimeDirectory}";
          NCM_TUI_SOCKET = "/run/${cfg.runtimeDirectory}/ncm-tui.sock";
        }
        // lib.optionalAttrs (cfg.cookieFile != null) {
          NCM_COOKIE_FILE = "%d/ncm-cookie";
        };

      serviceConfig = {
        Type = "simple";
        User = cfg.user;
        Group = cfg.group;
        SupplementaryGroups = cfg.extraGroups;
        ExecStart = "${cfg.package}/bin/ncm-tui --headless ${lib.escapeShellArgs cfg.extraArgs}";
        Restart = cfg.restart;
        RestartSec = 5;
        StateDirectory = cfg.stateDirectory;
        StateDirectoryMode = "0700";
        RuntimeDirectory = cfg.runtimeDirectory;
        RuntimeDirectoryMode = "0700";
        UMask = "0077";
        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = true;
      }
      // lib.optionalAttrs (cfg.cookieFile != null) {
        LoadCredential = [ "ncm-cookie:${cfg.cookieFile}" ];
      };
    };
  };
}
