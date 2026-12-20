# NixOS module: `programs.briocam.enable = true;`
self:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.programs.briocam;
in
{
  options.programs.briocam = {
    enable = lib.mkEnableOption "BrioCam, controls for the Logitech BRIO webcam";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      defaultText = lib.literalExpression "briocam.packages.\${pkgs.stdenv.hostPlatform.system}.default";
      description = "The BrioCam package to use.";
    };

    daemon.enable = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = ''
        Run `briocam daemon` in every graphical session. It applies your
        profile when the camera is plugged in or an app opens it, and
        switches to per-app profiles.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];

    systemd.user.services.briocam = lib.mkIf cfg.daemon.enable {
      description = "BrioCam: apply Logitech BRIO profiles";
      partOf = [ "graphical-session.target" ];
      after = [ "graphical-session.target" ];
      wantedBy = [ "graphical-session.target" ];
      serviceConfig = {
        ExecStart = "${lib.getExe cfg.package} daemon";
        Restart = "on-failure";
        RestartSec = 2;
      };
    };
  };
}
