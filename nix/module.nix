{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.programs.springchick;
  toml = pkgs.formats.toml { };
in
{
  imports = [ ./webxy-proxy.nix ];

  options.programs.springchick = {
    enable = lib.mkEnableOption "springchick, a Springboard-style Wayland compositor";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.springchick;
      defaultText = lib.literalMD "`packages.<system>.springchick` from the springchick flake";
      description = "The springchick package to install.";
    };

    settings = lib.mkOption {
      inherit (toml) type;
      default = { };
      example = {
        main.dpi = 2.8;
        xkb.layout = "no,us";
        keybinds.binding = [
          {
            key = "XF86PowerOff";
            press = "long";
            command = "systemctl suspend";
          }
        ];
      };
      description = ''
        Written to /etc/springchick/config.toml as TOML. Empty (the
        default) leaves the compositor's built-in defaults in place and
        does not touch /etc. config.example.toml documents every option;
        a `keybinds.binding` list layers over the built-in bindings: one on
        the same trigger replaces it, `action = "none"` frees it.
      '';
    };

    panelTransform = lib.mkOption {
      type = lib.types.nullOr (
        lib.types.enum [
          "normal"
          "90"
          "180"
          "270"
        ]
      );
      default = null;
      example = "270";
      description = ''
        Turn a sideways-mounted panel upright (wl_output transform). Null
        follows the kernel's `panel orientation` connector property, which
        already covers the Steam Deck; set this when that quirk is missing
        or wrong.
      '';
    };

    waybar.enable = lib.mkEnableOption "waybar with springchick's example config (extras/waybar)";

    notices.enable =
      lib.mkEnableOption ''
        sc-notices, the notification daemon. It keeps notices in
        $XDG_STATE_HOME/sc-notices, and the omnibar draws them.
        Turn it off to run another notification daemon''
      // {
        default = true;
      };

    whitesur.enable =
      lib.mkEnableOption ''
        WhiteSur (dark) as the default GTK 3 theme and, through Kvantum, the
        Qt style. Defaults only: gsettings and ~/.config/Kvantum override them''
      // {
        default = true;
      };

    osk.enable =
      lib.mkEnableOption ''
        sc-osk, springchick's uinput on-screen keyboard. It takes the seat's
        input method, so turn off other keyboards (wvkbd --auto) or it stays
        hidden''
      // {
        default = true;
      };

    controls = {
      enable =
        lib.mkEnableOption ''
          the tools behind the drawers by the rail (Wi-Fi, Tailscale, Battery,
          Agents, Bluetooth, Sound, Displays):
          a socket-activated user service each, and their manifests where
          springchick and `sc-controls` look for them. Turned off, those
          drawers say their tool isn't installed''
        // {
          default = true;
        };

      wifi.saveForEveryone = lib.mkOption {
        type = lib.types.bool;
        default = true;
        description = ''
          Let the active local session save Wi-Fi networks as system profiles,
          which is how the Wi-Fi tool saves them, so a network joined from a
          drawer connects again before anyone logs in. Without it
          NetworkManager asks for an administrator each time.
        '';
      };

      tailscale.operator = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "arne";
        description = ''
          The user who may change Tailscale from a drawer: its switch, its
          exit node, logging in and out. tailscaled lets anyone read, and
          only root and this one user change anything. Sets `--operator`
          with `services.tailscale.extraSetFlags`; left unset, the Tailscale
          tool shows the tailnet and says how to be allowed the rest.
        '';
      };
    };
  };

  options.programs.springchick.vault = {
    enable = lib.mkEnableOption ''
      the agent that keeps a KeePassXC vault for webxy's passwords and passkeys,
      its drawer by the rail and the Passwords app'';

    file = lib.mkOption {
      type = lib.types.str;
      default = "%h/Passwords.kdbx";
      example = "%h/Sync/Passwords.kdbx";
      description = ''
        The vault, where `%h` is the user's home. The agent starts only once
        it is there: make it with KeePassXC, or with
        `keepassxc-cli db-create -t 1000 -p ~/Passwords.kdbx`, and then run
        `systemctl --user start webxy-vaultd`. With `server` set, a vault that
        is not there yet comes from the server.
      '';
    };

    server = lib.mkOption {
      type = lib.types.nullOr (lib.types.strMatching "[A-Za-z0-9][A-Za-z0-9._:/@-]*");
      default = null;
      example = "fox";
      description = ''
        The machine that keeps a copy of the vault for your other devices, as
        `rex hosts` names it, and `rex` must be on your PATH. That machine
        has `programs.springchick.webxy-proxy.enable` and a Rex server. The
        copy is the vault's file, which cannot be read without its password.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    environment = {

      systemPackages = [
        cfg.package
      ]
      ++ lib.optionals cfg.whitesur.enable [
        pkgs.whitesur-gtk-theme
        pkgs.whitesur-kde
      ]
      ++ lib.optional cfg.vault.enable (
        pkgs.runCommand "webxy-vault-drawer" { } ''
          install -Dm444 -t $out/share/springchick/controls ${cfg.package}/share/webxy/vault.toml
          install -Dm444 -t $out/share/applications ${cfg.package}/share/webxy/pwdxy-window.desktop
        ''
      );

      pathsToLink =
        # Where a Rex server's init.lua finds the block of a window.
        [ "/share/springchick/rex" ]
        ++ lib.optionals cfg.whitesur.enable [
          "/share/themes"
          "/share/Kvantum"
        ]
        # The tools' manifests, which is where every shell finds the tools:
        # these and anyone else's.
        ++ lib.optional (cfg.controls.enable || cfg.vault.enable) "/share/springchick/controls";
      # Kvantum falls back to this when the user has no config of their own.
      etc."xdg/Kvantum/kvantum.kvconfig" = lib.mkIf cfg.whitesur.enable {
        text = ''
          [General]
          theme=WhiteSurDark
        '';
      };
      # Kirigami colours come from kdeglobals, not the Qt style.
      etc."xdg/kdeglobals" = lib.mkIf cfg.whitesur.enable {
        source = "${pkgs.whitesur-kde}/share/color-schemes/WhiteSurDark.colors";
      };

      sessionVariables.XDG_DATA_DIRS = [
        # mobi.phosh.FileSelector
        "${pkgs.xdg-desktop-portal-phosh}/share/gsettings-schemas/${pkgs.xdg-desktop-portal-phosh.name}"
        # org.gnome.desktop.*, read by libadwaita/GTK.
        "${pkgs.gsettings-desktop-schemas}/share/gsettings-schemas/${pkgs.gsettings-desktop-schemas.name}"
      ];
    };

    # Lists springchick in greeters.
    services.displayManager.sessionPackages = [ cfg.package ];

    # cpuset for `[resources].bg_allowed_cpus`. Delegate= replaces systemd's list
    # (`pids memory cpu`), so the defaults are repeated.
    systemd.services."user@".serviceConfig.Delegate = "cpu cpuset io memory pids";

    # A Type=notify user service that BindsTo graphical-session.target, so
    # READY pulls the target active (the niri model).
    systemd.user.services.springchick = {
      description = "springchick Wayland compositor";
      documentation = [ "https://github.com/marcusramberg/springchick" ];
      # A switch that changed the unit would stop it, and the session with it.
      restartIfChanged = false;
      # Started by springchick-session only.
      bindsTo = [ "graphical-session.target" ];
      before = [
        "graphical-session.target"
        "xdg-desktop-autostart.target"
      ];
      after = [ "graphical-session-pre.target" ];
      wants = [
        "graphical-session-pre.target"
        "xdg-desktop-autostart.target"
      ];
      # The default pins a stripped PATH on the unit, shadowing the login PATH
      # springchick-session imports. Same as niri.service.
      enableDefaultPath = false;
      environment = {
        SPRINGCHICK_BACKEND = "drm";
        XDG_CURRENT_DESKTOP = "springchick";
        XDG_SESSION_TYPE = "wayland";
      }
      // lib.optionalAttrs (cfg.panelTransform != null) {
        SPRINGCHICK_PANEL_TRANSFORM = cfg.panelTransform;
      };
      serviceConfig = {
        Type = "notify";
        NotifyAccess = "main";
        Slice = "session.slice";
        ExecStart = "${cfg.package}/bin/springchick";
        Restart = "no";
        TimeoutStopSec = "10s";
        # Keep a thrashing app from stalling the render thread.
        CPUWeight = 200;
        MemoryMin = "128M";
      };
    };

    # Started by springchick-session after the compositor exits; conflicting with
    # graphical-session.target tears the session down (as niri-shutdown.target).
    systemd.user.targets.springchick-shutdown = {
      description = "Shutdown running springchick session";
      unitConfig = {
        DefaultDependencies = false;
        StopWhenUnneeded = true;
      };
      conflicts = [
        "graphical-session.target"
        "graphical-session-pre.target"
      ];
      after = [
        "graphical-session.target"
        "graphical-session-pre.target"
      ];
    };

    # WantedBy the compositor, not graphical-session.target, so other
    # sessions (phosh) don't get it. After= a Type=notify unit waits for
    # READY, by which point WAYLAND_DISPLAY is in the user manager.
    systemd.user.services.springchick-waybar = lib.mkIf cfg.waybar.enable {
      description = "waybar for springchick";
      wantedBy = [ "springchick.service" ];
      partOf = [ "graphical-session.target" ];
      after = [ "springchick.service" ];
      # on-click commands (foot, springchick ipc) need the login PATH.
      enableDefaultPath = false;
      serviceConfig = {
        ExecStart = "${lib.getExe pkgs.waybar} -c ${../extras/waybar}/springchick.jsonc -s ${../extras/waybar}/springchick.css";
        Restart = "on-failure";
      };
    };

    # Like waybar: WantedBy the compositor so other sessions don't get it.
    systemd.user.services.sc-osk = lib.mkIf cfg.osk.enable {
      description = "springchick on-screen keyboard";
      wantedBy = [ "springchick.service" ];
      partOf = [ "graphical-session.target" ];
      after = [ "springchick.service" ];
      serviceConfig = {
        ExecStart = "${cfg.package}/bin/sc-osk";
        Restart = "on-failure";
      };
    };

    # Not part of the compositor either: the vault's key is in its memory, and a
    # restart of springchick must not ask for the password again.
    systemd.user.services.webxy-vaultd = lib.mkIf cfg.vault.enable {
      description = "the vault for webxy's passwords and passkeys";
      wantedBy = [ "springchick.service" ];
      # The Passwords window has the agent's environment: its display and PATH,
      # which `rex` is on.
      after = [ "springchick.service" ];
      enableDefaultPath = false;
      unitConfig = lib.mkIf (cfg.vault.server == null) { ConditionPathExists = cfg.vault.file; };
      serviceConfig = {
        ExecStart =
          ''${cfg.package}/bin/webxy-vaultd --vault "${cfg.vault.file}"''
          + lib.optionalString (cfg.vault.server != null) " --server ${cfg.vault.server}";
        Restart = "on-failure";
        RestartSec = 2;
        LimitCORE = 0;
      };
      # A new version starts at the next login, not in the middle of this one.
      restartIfChanged = false;
    };

    # Not part of the compositor: restarting it leaves the notices alone.
    systemd.user.services.sc-notices = lib.mkIf cfg.notices.enable {
      description = "springchick notices";
      wantedBy = [ "springchick.service" ];
      partOf = [ "graphical-session.target" ];
      serviceConfig = {
        ExecStart = "${cfg.package}/bin/sc-notices";
        Restart = "on-failure";
      };
    };

    # One of each tool per user, started the first time something connects
    # to its socket in $XDG_RUNTIME_DIR/springchick/controls. The units are
    # the package's own, as termxy's are.
    systemd.packages = [ cfg.package ];
    systemd.user.sockets = lib.mkMerge [
      (lib.mkIf cfg.controls.enable {
        sc-controls-wifi.wantedBy = [ "sockets.target" ];
        sc-controls-tailscale.wantedBy = [ "sockets.target" ];
        sc-controls-battery.wantedBy = [ "sockets.target" ];
        sc-controls-agents.wantedBy = [ "sockets.target" ];
        sc-controls-bluetooth.wantedBy = [ "sockets.target" ];
        sc-controls-sound.wantedBy = [ "sockets.target" ];
        sc-controls-displays.wantedBy = [ "sockets.target" ];
        sc-controls-switches.wantedBy = [ "sockets.target" ];
      })
      # The compositor reaches termxy, which shows the Rex blocks, over
      # this socket, which starts it.
      { termxy.wantedBy = [ "sockets.target" ]; }
    ];

    # The Bluetooth tool pairs keyboards, and a keyboard can type into the
    # session: BlueZ must take input only from bonded devices (CVE-2023-45866).
    warnings =
      lib.optional
        (
          cfg.controls.enable
          && config.hardware.bluetooth.enable
          && !(config.hardware.bluetooth.input.General.ClassicBondedOnly or true)
        )
        ''
          programs.springchick.controls: hardware.bluetooth.input.General.ClassicBondedOnly
          is false, so a Bluetooth keyboard that never paired can type into the
          session (CVE-2023-45866). The Bluetooth drawer pairs keyboards; set it
          back to true.
        ''
      ++ lib.optional (cfg.settings ? rex && cfg.settings.rex ? terminal) ''
        programs.springchick.settings.rex.terminal is no longer read: termxy
        shows every Rex block, and its socket unit is always on. Remove it.
      '';

    services.tailscale.extraSetFlags =
      lib.mkIf (cfg.controls.enable && cfg.controls.tailscale.operator != null)
        [
          "--operator=${cfg.controls.tailscale.operator}"
        ];

    security.polkit.extraConfig = lib.mkIf (cfg.controls.enable && cfg.controls.wifi.saveForEveryone) ''
      polkit.addRule(function(action, subject) {
        if (action.id == "org.freedesktop.NetworkManager.settings.modify.system"
            && subject.local && subject.active) {
          return polkit.Result.YES;
        }
      });
    '';

    fonts.packages = lib.mkIf cfg.waybar.enable [ pkgs.nerd-fonts.jetbrains-mono ];

    environment.etc."springchick/config.toml" = lib.mkIf (cfg.settings != { }) {
      source = toml.generate "springchick-config.toml" cfg.settings;
    };

    # .example so it never shadows the defaults or a user's config.toml.
    environment.etc."springchick/config.toml.example".source =
      "${cfg.package}/share/springchick/config.example.toml";

    hardware.graphics.enable = lib.mkDefault true;

    # `gpu_min_mhz`: the compositor (in `video`) raises the GPU clock floor while drawing.
    services.udev.extraRules = ''
      ACTION=="add|change", SUBSYSTEM=="devfreq", KERNEL=="*gpu*", RUN+="${pkgs.coreutils}/bin/chgrp video /sys%p/min_freq", RUN+="${pkgs.coreutils}/bin/chmod g+w /sys%p/min_freq"
    '';
    # `uclamp_min = "auto"`: likewise for the CPU clusters' clock floor.
    systemd.tmpfiles.rules = [
      "z /sys/devices/system/cpu/cpufreq/policy*/scaling_min_freq 0664 root video - -"
    ];
    # Not extraRules: that is 99-local.rules, after the uaccess ACL is applied.
    services.udev.packages = [
      (pkgs.writeTextDir "lib/udev/rules.d/70-springchick-uinput.rules" (
        builtins.readFile ../packaging/files/70-springchick-uinput.rules
      ))
    ];

    security.polkit.enable = lib.mkDefault true;

    # Matched by XDG_CURRENT_DESKTOP=springchick. Mirrors niri.nix.
    xdg.portal = {
      enable = true;
      extraPortals = [
        pkgs.xdg-desktop-portal-gnome
        # Only for its `phrosh` backend.
        pkgs.xdg-desktop-portal-phosh
      ];
      config.springchick = {
        default = [
          "gnome"
          "gtk"
        ];
        "org.freedesktop.impl.portal.Secret" = "gnome-keyring";
        # GTK's pickers are wider than a phone and ignore the configured size.
        # phrosh is adaptive. Named explicitly because its `UseIn=phosh` doesn't
        # match springchick (explicit preference overrides UseIn, portal ≥1.18).
        "org.freedesktop.impl.portal.FileChooser" = "phrosh";
        "org.freedesktop.impl.portal.AppChooser" = "phrosh";
        # gnome's Access impl proxies to org.gnome.Shell, absent here: camera
        # permission requests fail as "not activatable".
        "org.freedesktop.impl.portal.Access" = "gtk";
        # gnome's ScreenCast needs org.gnome.Mutter.ScreenCast; wlr uses screencopy.
        "org.freedesktop.impl.portal.ScreenCast" = "wlr";
        "org.freedesktop.impl.portal.Screenshot" = "wlr";
      };
      wlr = {
        enable = true;
        settings.screencast.chooser_type = lib.mkDefault "none";
      };
    };

    services.gnome.gnome-keyring.enable = lib.mkDefault true;

    # The keyring serves nothing until pam_gnome_keyring unlocks it, and the
    # gnome-keyring module only wires that into `login`, not greetd. Needs a
    # greetd that authenticates; autologin leaves it locked.
    # mkIf the whole attrset, or an empty greetd PAM service appears.
    security.pam.services = lib.mkMerge [
      (lib.mkIf config.services.greetd.enable {
        greetd.enableGnomeKeyring = lib.mkDefault true;
      })
      # sc-lock checks what is typed against the login password. It reads
      # fingers itself: pam_fprintd would hold the password for one.
      { springchick.fprintAuth = false; }
    ];

    qt = lib.mkIf cfg.whitesur.enable {
      enable = lib.mkDefault true;
      style = lib.mkDefault "kvantum";
    };

    # libadwaita ignores gtk-theme and only follows the colour scheme.
    programs.dconf = lib.mkIf cfg.whitesur.enable {
      enable = lib.mkDefault true;
      profiles.user.databases = [
        {
          settings."org/gnome/desktop/interface" = {
            gtk-theme = "WhiteSur-Dark";
            color-scheme = "prefer-dark";
          };
        }
      ];
    };

    # Nothing else in the session answers polkit's password prompts.
    security.soteria.enable = lib.mkDefault true;
  };
}
