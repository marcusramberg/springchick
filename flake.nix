{
  description = "springchick — iOS Springboard-style Wayland compositor";
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay.url = "github:oxalica/rust-overlay";
    flake-utils.url = "github:numtide/flake-utils";
    # vt-1.1.0, what libghostty-rs's bindings (termxy) were made from.
    ghostty.url = "github:ghostty-org/ghostty/58deb5fb92503433c9da25047f9e7932b0ef1a2c";
    ghostty.inputs.nixpkgs.follows = "nixpkgs";
    # The server the checks of sessions run against, and nothing else.
    rex.url = "https://pkgs.superlogical.com/rex/nix/preview.tar.gz";
    rex.inputs.nixpkgs.follows = "nixpkgs";
    # KeePassXC 2.8.0: `crates/webxy-vaultd/core` builds on no other version, and
    # a flake that follows our nixpkgs with its own can have any.
    nixpkgs-keepassxc.url = "github:NixOS/nixpkgs/23bf3288d87fd6d46b0f2ef6e7050b770839f5d6";
  };
  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
      flake-utils,
      ghostty,
      rex,
      nixpkgs-keepassxc,
    }:
    let
      overlay = final: prev: {
        springchick = final.callPackage ./nix/package.nix {
          src = self;
          libghostty-vt = ghostty.packages.${final.stdenv.hostPlatform.system}.libghostty-vt;
          rustPlatform = final.makeRustPlatform {
            cargo = final.springchickRustToolchain;
            rustc = final.springchickRustToolchain;
          };
        };
        webxy-vault-core =
          nixpkgs-keepassxc.legacyPackages.${final.stdenv.hostPlatform.system}.callPackage
            ./nix/vault-core.nix
            { };
        springchickRustToolchain = final.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
      };
    in
    {
      overlays.default = nixpkgs.lib.composeManyExtensions [
        rust-overlay.overlays.default
        overlay
      ];
      nixosModules.springchick = import ./nix/module.nix { inherit self; };
      nixosModules.default = self.nixosModules.springchick;
    }
    // flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [
            rust-overlay.overlays.default
            overlay
          ];
        };
        # llvm-tools-preview is added here, not in rust-toolchain.toml, so the
        # package derivation (and every VM check) doesn't rebuild.
        # `.override` replaces the toolchain file's components, so rust-analyzer must
        # be repeated. rust-src is required: without it rust-analyzer reports phantom
        # E0308s on every unsize coercion.
        rust =
          (pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml).override {
            extensions = [
              "llvm-tools-preview"
              "rust-analyzer"
              "rust-src"
            ];
          };
      in
      {
        packages.springchick = pkgs.springchick;
        packages.default = pkgs.springchick;

        # VM tests: `nix build .#checks.<system>.vm-boot -L`. Build the check for
        # `builtins.currentSystem`; cross-building under qemu-user crashes rustc.
        checks = pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          vm-boot = import ./nix/vm-test.nix { inherit self pkgs; };
          vm-switcher = import ./nix/vm-switcher-test.nix { inherit self pkgs; };
          vm-workspaces = import ./nix/vm-workspaces-test.nix { inherit self pkgs; };
          vm-columns = import ./nix/vm-columns-test.nix { inherit self pkgs; };
          vm-omnibar = import ./nix/vm-omnibar-test.nix { inherit self pkgs; };
          vm-omnibar-actions = import ./nix/vm-omnibar-actions-test.nix { inherit self pkgs; };
          vm-omnibar-phone = import ./nix/vm-omnibar-phone-test.nix { inherit self pkgs; };
          vm-notices = import ./nix/vm-notices-test.nix { inherit self pkgs; };
          vm-dialog = import ./nix/vm-dialog-test.nix { inherit self pkgs; };
          vm-activation = import ./nix/vm-activation-test.nix { inherit self pkgs; };
          vm-rotation = import ./nix/vm-rotation-test.nix { inherit self pkgs; };
          vm-hybrid = import ./nix/vm-hybrid-test.nix { inherit self pkgs; };
          vm-arrange = import ./nix/vm-arrange-test.nix { inherit self pkgs; };
          vm-icon-menu = import ./nix/vm-icon-menu-test.nix { inherit self pkgs; };
          vm-library = import ./nix/vm-library-test.nix { inherit self pkgs; };
          vm-clipboard-freeze = import ./nix/vm-clipboard-freeze-test.nix { inherit self pkgs; };
          vm-lock = import ./nix/vm-lock-test.nix { inherit self pkgs; };
          vm-sc-lock = import ./nix/vm-sc-lock-test.nix { inherit self pkgs; };
          vm-capture = import ./nix/vm-capture-test.nix { inherit self pkgs; };
          vm-outputs = import ./nix/vm-outputs-test.nix { inherit self pkgs; };
          vm-outputs-multi = import ./nix/vm-outputs-multi-test.nix { inherit self pkgs; };
          vm-portal = import ./nix/vm-portal-test.nix { inherit self pkgs; };
          vm-pointer = import ./nix/vm-pointer-test.nix { inherit self pkgs; };
          vm-drag = import ./nix/vm-drag-test.nix { inherit self pkgs; };
          vm-card-mask = import ./nix/vm-card-mask-test.nix { inherit self pkgs; };
          vm-osk-password = import ./nix/vm-osk-password-test.nix { inherit self pkgs; };
          vm-osk-card = import ./nix/vm-osk-card-test.nix { inherit self pkgs; };
          vm-switches = import ./nix/vm-switches-test.nix { inherit self pkgs; };
          vm-vault = import ./nix/vm-vault-test.nix { inherit self pkgs rex; };
          vm-vault-sync = import ./nix/vm-vault-sync-test.nix { inherit self pkgs rex; };
          vault-core = pkgs.webxy-vault-core;
          vm-screenshots = import ./nix/vm-screenshots-test.nix { inherit self pkgs; };
          vm-sessions = import ./nix/vm-sessions-test.nix { inherit self pkgs rex; };
          vm-storage = import ./nix/vm-storage-test.nix { inherit self pkgs rex; };
          vm-closing = import ./nix/vm-closing-test.nix { inherit self pkgs rex; };
          vm-locks = import ./nix/vm-locks-test.nix { inherit self pkgs rex; };
          vm-agents = import ./nix/vm-agents-test.nix { inherit self pkgs rex; };
          vm-slow-server = import ./nix/vm-slow-server-test.nix { inherit self pkgs rex; };
          vm-far-pages = import ./nix/vm-far-pages-test.nix { inherit self pkgs rex; };
          vm-two-machines = import ./nix/vm-two-machines-test.nix { inherit self pkgs rex; };
          vm-row-order = import ./nix/vm-row-order-test.nix { inherit self pkgs rex; };
          vm-two-desktops = import ./nix/vm-two-desktops-test.nix { inherit self pkgs rex; };
          vm-places = import ./nix/vm-places-test.nix { inherit self pkgs rex; };
          vm-video = import ./nix/vm-video-test.nix { inherit self pkgs rex; };
        };

        devShells.default = pkgs.mkShell {
          buildInputs = [
            rust
            pkgs.pkg-config
            pkgs.wayland
            pkgs.libinput
            pkgs.libxkbcommon
            pkgs.libGL
            pkgs.mesa
            pkgs.udev
            pkgs.seatd
            # iio-sensor-proxy client.
            pkgs.dbus
            # sc-lock checks the password.
            pkgs.pam
            pkgs.libgbm
            pkgs.libx11
            pkgs.libxcursor
            pkgs.libxi
            pkgs.fontconfig
            pkgs.freetype
            pkgs.clang
            pkgs.python3
            # Upstream test suite fails on aarch64 (nixpkgs 2026-10).
            (pkgs.cargo-llvm-cov.overrideAttrs { doCheck = false; })
            pkgs.just
            # packaging/build.sh: one manifest → apk/deb/pkg.tar.zst.
            pkgs.nfpm
            # termxy's terminal state.
            ghostty.packages.${system}.libghostty-vt
            # termxy's script tests.
            pkgs.grim
            pkgs.bubblewrap
            pkgs.socat
            pkgs.sway
            pkgs.vim
            pkgs.wl-clipboard
            pkgs.wtype
            # webxy's engine.
            pkgs.gtk4
            pkgs.webkitgtk_6_0
          ];
          # bindgen for skia-safe needs libclang. winit/EGL dlopen their libs at
          # runtime, hence LD_LIBRARY_PATH.
          shellHook = ''
            export RUST_BACKTRACE=1
            # ~/.cargo/bin rustup shims can land ahead in PATH and die trying to download
            # a toolchain. Make the pinned one win.
            export PATH="${rust}/bin:$PATH"
            export LIBCLANG_PATH="${pkgs.llvmPackages.libclang.lib}/lib"
            export TERMXY_SYMBOLS="${pkgs.nerd-fonts.symbols-only}/share/fonts/truetype/NerdFonts/Symbols/SymbolsNerdFontMono-Regular.ttf"
            export LD_LIBRARY_PATH="${
              pkgs.lib.makeLibraryPath [
                pkgs.wayland
                pkgs.libxkbcommon
                pkgs.libGL
                pkgs.mesa
                pkgs.libgbm
              ]
            }''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
            # webxy: TLS for WebKit's network process, and GTK's settings.
            export GIO_EXTRA_MODULES="${pkgs.glib-networking}/lib/gio/modules''${GIO_EXTRA_MODULES:+:$GIO_EXTRA_MODULES}"
            # webxy: sound and video. Without a sink for sound WebKit's page
            # process aborts on the first media element.
            export GST_PLUGIN_SYSTEM_PATH_1_0="${
              pkgs.lib.makeSearchPathOutput "out" "lib/gstreamer-1.0" (
                with pkgs.gst_all_1;
                [
                  gstreamer
                  gst-plugins-base
                  gst-plugins-good
                  gst-plugins-bad
                  gst-libav
                ]
              )
            }''${GST_PLUGIN_SYSTEM_PATH_1_0:+:$GST_PLUGIN_SYSTEM_PATH_1_0}"
            export XDG_DATA_DIRS="${pkgs.gsettings-desktop-schemas}/share/gsettings-schemas/${pkgs.gsettings-desktop-schemas.name}:${pkgs.gtk4}/share/gsettings-schemas/${pkgs.gtk4.name}''${XDG_DATA_DIRS:+:$XDG_DATA_DIRS}"
            # There's no rustup; these must match the rustc that built the binaries.
            export LLVM_COV="${rust}/lib/rustlib/${pkgs.stdenv.hostPlatform.rust.rustcTarget}/bin/llvm-cov"
            export LLVM_PROFDATA="${rust}/lib/rustlib/${pkgs.stdenv.hostPlatform.rust.rustcTarget}/bin/llvm-profdata"
          '';
        };
      }
    );
}
