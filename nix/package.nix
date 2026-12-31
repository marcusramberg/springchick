{
  lib,
  stdenv,
  rustPlatform,
  fetchurl,
  runCommand,
  makeWrapper,
  pkg-config,
  python3,
  wayland,
  wayland-scanner,
  libxkbcommon,
  libinput,
  libgbm,
  libGL,
  mesa,
  udev,
  seatd,
  dbus,
  pam,
  fontconfig,
  freetype,
  expat,
  zlib,
  sqlite,
  wireplumber,
  pipewire,
  glib,
  aws-lc,
  nerd-fonts,
  xdg-utils,
  libghostty-vt,
  gtk4,
  webkitgtk_6_0,
  gst_all_1,
  glib-networking,
  gsettings-desktop-schemas,
  shared-mime-info,
  adwaita-icon-theme,
  webxy-vault-core,
  src ? ../.,
  version ? "0.1.0",
}:

let
  # The sandbox forbids skia-bindings' download, so fetch the prebuilt archive
  # and hand it over as a file:// SKIA_BINARIES_URL.
  # Name: `skia-binaries-<repo hash>-<target>-<features>`. On a skia-safe bump,
  # update all three values from
  # https://github.com/rust-skia/skia-binaries/releases. `gl` resolves to
  # features `ganesh-gl-jpegd-jpege-pdf`.
  skiaVersion = "0.158.0";
  skiaRepoHash = "92f4495fa0fd94959e3b";
  skiaFeatures = "ganesh-gl-jpegd-jpege-pdf";

  # AOSP LatinIME word lists with per-word frequencies, for sc-osk's
  # completion. googlesource serves raw files base64-encoded.
  aospRev = "127336e9f29d69607eab55982324b210279ae8c5";
  aospList = name: hash:
    fetchurl {
      url = "https://android.googlesource.com/platform/packages/inputmethods/LatinIME/+/${aospRev}/dictionaries/${name}_wordlist.combined.gz?format=TEXT";
      name = "${name}_wordlist.combined.gz.b64";
      inherit hash;
    };
  predictLists = lib.mapAttrs aospList {
    cs = "sha256-MU+0rWm0H+blXWpmnilY2j2VQDOGYsKyOy2D32Bopd8=";
    da = "sha256-xVk4ariFdPb0NhJpARUPKX68pYunpsJr+mUbSKdIH34=";
    de = "sha256-H33Q5SacURIL2UAxmpD9s791Ve34iszNAmmA+ewwVqA=";
    el = "sha256-0/0JirVQ0RauliBnRgFGGZH96jb4UAXuZtSSxVQ0rl4=";
    en_GB = "sha256-whDaZ64QeDaTDOHOKpS4D2QrS1AjvaOJ0rOBMEZv8Wg=";
    en_US = "sha256-nrQdQh3sqR7XmrIr4pXQwqvlMohgOkmUxIja5l1ZMsw=";
    en = "sha256-fRVlQ8+n2+eabRHi62XG1Jt68qyytee1q84dUL69hE4=";
    es = "sha256-mBv2R4gGERQlC8jb4nvJFdeemhTTe9CR74Xe6NfWG24=";
    fi = "sha256-AgJgaPpJyul0KHD+9DF3BSdnMuLaqd/pI4oewStw1RA=";
    fr = "sha256-xcRtxYjOjD6pa2p7W8MTVLpIgzJ8dQVhztfNbPXaQao=";
    hr = "sha256-UraCvZm82gRRvqHy4wssLIOUMS5wYdDRezzfDRAFMCU=";
    it = "sha256-5XjtixsgISqpthfYGXzHNQN/00+X+giK7RYEmogaSgY=";
    iw = "sha256-vlZtxg24m14R5/1ovbiPhwyo6ycwYJd9e3C87KQnT1g=";
    lt = "sha256-f9NUH4Ut30PkRL8ilJTz70rGn4GHtKM7nzVpcpWEfF0=";
    lv = "sha256-kJyW0tOEabfbttZSukskNtLOTrsn2vl0qaqlL5YpAsQ=";
    nb = "sha256-IMyr0ruhA975w09FQxVbeIPPuGIuUiM3dRxe/l8WotA=";
    nl = "sha256-UPMuUw7GQhH2lgxRYFKWVm0TwuDj/ReeoOuo1lyRN2Q=";
    pl = "sha256-c0UXzw3L6QN+c6GipcOqOy0S2YFA9b6JNZloamRafTw=";
    pt_BR = "sha256-tbwZx/4LGEZ3CS3zJjLjzGZTrFrp9Rmhw7cjQdJFg4U=";
    pt_PT = "sha256-FGvjx50hInu2wUT7EFnGXXHSh/1G8RRGT/cL6WTMcJs=";
    ro = "sha256-fIczPe5uhVtWG5c3fRrESdeVWcLR+YidDEHsJPYL1d0=";
    ru = "sha256-EGoYKwPW4YLNF6h69frFkDt/pLY0se/Tei9+QFgyQdA=";
    sl = "sha256-7gyGxqGyMFFmlRvI+Rq0zkojb/TUhU0zAO0R5XFZN+0=";
    sr = "sha256-BimRUr5UdIb8jPvckOPtNRkHI+d/gvi1WhfIJXq631A=";
    sv = "sha256-7d9RXP8jXKpqnWQDl95nO8S8sTYgv+Xmwe1IiLLZITU=";
    tr = "sha256-pLY49Vxw5e8f4MFFDasOwWq1VAVlPnd0+9LyREQd5Wg=";
  };
  predict = runCommand "springchick-predict" { nativeBuildInputs = [ python3 ]; } ''
    mkdir -p $out
    ${lib.concatStringsSep "\n" (lib.mapAttrsToList (name: b64: ''
      base64 -d ${b64} > ${name}.combined.gz
      python3 ${../scripts/aosp-wordlist.py} ${name}.combined.gz > $out/${name}.txt
    '') predictLists)}
  '';

  skiaBinariesHashes = {
    "aarch64-unknown-linux-gnu" = "sha256-Kon6K/vpEbS0/9Y1tlCw/kwpWtAJfGSec2+IPVZV2yk=";
    "x86_64-unknown-linux-gnu" = "sha256-FBvGMlj5xAJZ6h8QGvpygifMoOzIULXFbYwLGcyQ7hs=";
  };

  rustTarget = stdenv.hostPlatform.rust.rustcTarget;

  skiaBinaries = fetchurl {
    url = "https://github.com/rust-skia/skia-binaries/releases/download/${skiaVersion}/skia-binaries-${skiaRepoHash}-${rustTarget}-${skiaFeatures}.tar.gz";
    hash =
      skiaBinariesHashes.${rustTarget}
        or (throw "no prebuilt Skia binaries pinned for target ${rustTarget}");
  };

  # Only files cargo reads, so edits under nix/, tests/, docs/ don't rebuild.
  cargoSrc = lib.cleanSourceWith {
    inherit src;
    # lib.fileset rejects the string-like flake `self`; cleanSourceWith doesn't.
    filter =
      path: _type:
      let
        rel = lib.removePrefix "${toString src}/" (toString path);
      in
      rel == "Cargo.toml"
      || rel == "Cargo.lock"
      || rel == "config.example.toml"
      || rel == "crates"
      || lib.hasPrefix "crates/" rel;
  };

  # dlopen'd at runtime, so they go on LD_LIBRARY_PATH.
  # Not mesa: its libEGL would shadow glvnd and the host's driver (the stock
  # mesa has no panfrost for the Mali-G715, so llvmpipe).
  runtimeLibs = [
    wayland
    libxkbcommon
    libGL
    libgbm
    libinput
    udev
    seatd
  ];
in
rustPlatform.buildRustPackage {
  pname = "springchick";
  inherit version;
  src = cargoSrc;

  cargoLock = {
    lockFile = ../Cargo.lock;
    # Upstream smithay git (xkbcommon 0.9 fixes wvkbd keymaps).
    outputHashes = {
      "smithay-0.7.0" = "sha256-s5PFS0TQd+5ueI9AKRFloa3e5jir1GtwH+dckZ6e7yA=";
      "libghostty-vt-0.2.1" = "sha256-LlDevPK6vs37bWTGQX/Oh3PG95vtRIFlP+nz3cM6z5M=";
    };
  };

  nativeBuildInputs = [
    pkg-config
    python3
    makeWrapper
    wayland-scanner
  ];

  buildInputs = [
    wayland
    libxkbcommon
    libinput
    libgbm
    libGL
    mesa
    udev
    seatd
    # iio-sensor-proxy client.
    dbus
    # sc-lock checks the password.
    pam
    fontconfig
    freetype
    expat
    zlib
    # sc-notices' store; libsqlite3-sys links it dynamically here.
    sqlite
    # rustls (sc-rex); nixpkgs' cargo hook sets AWS_LC_SYS_USE_SYSTEM=1.
    aws-lc
    # termxy's terminal state.
    libghostty-vt
    # webxy's engine.
    gtk4
    webkitgtk_6_0
  ];

  env = {
    SKIA_BINARIES_URL = "file://${skiaBinaries}";
    # termxy builds the Nerd Font symbols in.
    TERMXY_SYMBOLS = "${nerd-fonts.symbols-only}/share/fonts/truetype/NerdFonts/Symbols/SymbolsNerdFontMono-Regular.ttf";
  };

  cargoBuildFlags = [
    "-p"
    "sc-compositor"
    "-p"
    "sc-osk"
    "-p"
    "sc-lock"
    "-p"
    "sc-enrol"
    "-p"
    "sc-notices"
    # The drawers' tools, each a service of its own, and the command that is
    # a client of any of them.
    "-p"
    "sc-controls"
    "-p"
    "sc-controls-wifi"
    "-p"
    "sc-controls-tailscale"
    "-p"
    "sc-controls-battery"
    "-p"
    "sc-controls-agents"
    "-p"
    "sc-controls-bluetooth"
    "-p"
    "sc-controls-sound"
    "-p"
    "sc-controls-displays"
    "-p"
    "sc-controls-switches"
    "-p"
    "termxy"
    # The server half of a web block.
    "-p"
    "webxy-proxy"
    # And the client half, which draws the page.
    "-p"
    "webxy"
    # And the Rex plugin that makes a page a block of a session.
    "-p"
    "webxy-block"
    # The agent that keeps the vault for webxy.
    "-p"
    "webxy-vaultd"
    # The Passwords app, whose window the agent starts from beside itself.
    "-p"
    "pwdxy"
    "-p"
    "pwdxy-window"
  ];

  cargoTestFlags = [ "--workspace" ];

  postInstall = ''
    # `$out/bin` on PATH for the programs the compositor starts by name;
    # gsettings for `wallpaper_light`.
    wrapProgram $out/bin/springchick \
      --prefix LD_LIBRARY_PATH : "${lib.makeLibraryPath runtimeLibs}" \
      --prefix PATH : "${lib.makeBinPath [ glib ]}:$out/bin"

    wrapProgram $out/bin/sc-osk \
      --prefix LD_LIBRARY_PATH : "${lib.makeLibraryPath runtimeLibs}" \
      --prefix XDG_DATA_DIRS : "$out/share"

    # TLS for WebKit's network process, GTK's settings and its icons. The
    # GStreamer plugins are for sound and video: without a sink for sound
    # WebKit's page process aborts on the first media element.
    wrapProgram $out/bin/webxy \
      --prefix GIO_EXTRA_MODULES : "${glib-networking}/lib/gio/modules" \
      --prefix GST_PLUGIN_SYSTEM_PATH_1_0 : "${
        lib.makeSearchPathOutput "out" "lib/gstreamer-1.0" [
          gst_all_1.gstreamer
          gst_all_1.gst-plugins-base
          gst_all_1.gst-plugins-good
          gst_all_1.gst-plugins-bad
          gst_all_1.gst-libav
        ]
      }" \
      --prefix XDG_DATA_DIRS : "${gsettings-desktop-schemas}/share/gsettings-schemas/${gsettings-desktop-schemas.name}:${gtk4}/share/gsettings-schemas/${gtk4.name}:${adwaita-icon-theme}/share"

    wrapProgram $out/bin/sc-lock \
      --prefix LD_LIBRARY_PATH : "${lib.makeLibraryPath runtimeLibs}"

    wrapProgram $out/bin/sc-enrol \
      --prefix LD_LIBRARY_PATH : "${lib.makeLibraryPath runtimeLibs}"
    install -Dm444 -t $out/share/applications crates/sc-enrol/share/sc-enrol.desktop
    wrapProgram $out/bin/pwdxy-window \
      --prefix LD_LIBRARY_PATH : "${lib.makeLibraryPath runtimeLibs}"
    # The agent puts a copied password on the clipboard itself.
    wrapProgram $out/bin/webxy-vaultd \
      --prefix LD_LIBRARY_PATH : "${lib.makeLibraryPath [ wayland ]}"
    # So webxy can be chosen as the browser that opens links.
    install -Dm444 -t $out/share/applications crates/webxy/share/webxy.desktop
    install -Dm444 ${../packaging/files/springchick-files.desktop} \
      $out/share/applications/springchick-files.desktop
    sh ${../packaging/mimeapps.sh} ${shared-mime-info}/share/mime/packages/freedesktop.org.xml \
      > $out/share/applications/springchick-mimeapps.list
    install -Dm444 -t $out/share/icons/hicolor/scalable/apps crates/sc-enrol/share/sc-enrol.svg

    # The Sound tool follows PipeWire with pw-dump and changes it with
    # wpctl. Suffixed, so a system's own PipeWire is the one asked.
    wrapProgram $out/bin/sc-controls-sound \
      --suffix PATH : "${lib.makeBinPath [ pipewire wireplumber ]}"

    # The Switches tool sets dark mode with gsettings. Its hotspot is
    # nmcli's, which a system with NetworkManager has on its PATH.
    wrapProgram $out/bin/sc-controls-switches \
      --suffix PATH : "${lib.makeBinPath [ glib ]}"

    # The agent looks for the vault's core beside itself.
    ln -s ${webxy-vault-core}/bin/webxy-vault-core $out/bin/
    # Not among the others: the module puts them there where the vault is on.
    install -Dm444 -t $out/share/webxy \
      crates/webxy-vaultd/share/vault.toml \
      crates/pwdxy-window/share/pwdxy-window.desktop

    # How a drawer's tool is found: its manifest, and its icon beside it.
    install -Dm444 -t $out/share/springchick/controls \
      crates/sc-controls-wifi/share/wifi.toml \
      crates/sc-controls-wifi/share/wifi.svg \
      crates/sc-controls-tailscale/share/tailscale.toml \
      crates/sc-controls-tailscale/share/tailscale.svg \
      crates/sc-controls-battery/share/battery.toml \
      crates/sc-controls-battery/share/battery.svg \
      crates/sc-controls-agents/share/agents.toml \
      crates/sc-controls-agents/share/agents.svg \
      crates/sc-controls-bluetooth/share/bluetooth.toml \
      crates/sc-controls-bluetooth/share/bluetooth.svg \
      crates/sc-controls-sound/share/sound.toml \
      crates/sc-controls-sound/share/sound.svg \
      crates/sc-controls-displays/share/displays.toml \
      crates/sc-controls-displays/share/displays.svg \
      crates/sc-controls-switches/share/switches.toml \
      crates/sc-controls-switches/share/switches.svg

    # systemd starts a tool the first time something connects to its socket.
    install -Dm444 -t $out/lib/systemd/user \
      crates/sc-controls-wifi/systemd/sc-controls-wifi.socket \
      crates/sc-controls-wifi/systemd/sc-controls-wifi.service \
      crates/sc-controls-tailscale/systemd/sc-controls-tailscale.socket \
      crates/sc-controls-tailscale/systemd/sc-controls-tailscale.service \
      crates/sc-controls-battery/systemd/sc-controls-battery.socket \
      crates/sc-controls-battery/systemd/sc-controls-battery.service \
      crates/sc-controls-agents/systemd/sc-controls-agents.socket \
      crates/sc-controls-agents/systemd/sc-controls-agents.service \
      crates/sc-controls-bluetooth/systemd/sc-controls-bluetooth.socket \
      crates/sc-controls-bluetooth/systemd/sc-controls-bluetooth.service \
      crates/sc-controls-sound/systemd/sc-controls-sound.socket \
      crates/sc-controls-sound/systemd/sc-controls-sound.service \
      crates/sc-controls-displays/systemd/sc-controls-displays.socket \
      crates/sc-controls-displays/systemd/sc-controls-displays.service \
      crates/sc-controls-switches/systemd/sc-controls-switches.socket \
      crates/sc-controls-switches/systemd/sc-controls-switches.service
    substituteInPlace \
      $out/lib/systemd/user/sc-controls-wifi.service \
      $out/lib/systemd/user/sc-controls-tailscale.service \
      $out/lib/systemd/user/sc-controls-battery.service \
      $out/lib/systemd/user/sc-controls-agents.service \
      $out/lib/systemd/user/sc-controls-bluetooth.service \
      $out/lib/systemd/user/sc-controls-sound.service \
      $out/lib/systemd/user/sc-controls-displays.service \
      $out/lib/systemd/user/sc-controls-switches.service \
      --replace-fail '@bin@' "$out/bin"

    # xdg-open for links, suffixed so the system's own is the one asked.
    wrapProgram $out/bin/termxy \
      --prefix LD_LIBRARY_PATH : "${
        lib.makeLibraryPath [
          libGL
          libxkbcommon
          wayland
        ]
      }" \
      --suffix PATH : "${lib.makeBinPath [ xdg-utils ]}"
    install -Dm444 -t $out/lib/systemd/user crates/termxy/systemd/*
    substituteInPlace $out/lib/systemd/user/termxy.service \
      --replace-fail '@bin@' "$out/bin"

    ln -s ${predict} $out/share/springchick/predict

    # Starts springchick.service (Type=notify) instead of exec'ing the
    # compositor, so the service's BindsTo can raise graphical-session.target.
    install -Dm555 ${./springchick-session} $out/bin/springchick-session
    substituteInPlace $out/bin/springchick-session \
      --replace-fail '@springchick@' "$out/bin/springchick"

    install -Dm444 ${./springchick.desktop} \
      $out/share/wayland-sessions/springchick.desktop

    # For the init.lua of the user's Rex server: see docs/window-blocks.md.
    install -Dm444 -t $out/share/springchick/rex crates/sc-rex/share/wayland.lua

    install -Dm444 ${../config.example.toml} \
      $out/share/springchick/config.example.toml

    install -Dm444 ${../completions/springchick.fish} \
      $out/share/fish/vendor_completions.d/springchick.fish
    install -Dm444 ${../completions/springchick.bash} \
      $out/share/bash-completion/completions/springchick

    # The fonts are built into the binaries; the OFL travels with them.
    install -Dm444 ${../crates/sc-fonts/Inter-LICENSE.txt} \
      $out/share/licenses/springchick/Inter-LICENSE.txt
    install -Dm444 ${../crates/sc-fonts/IBMPlexMono-LICENSE.txt} \
      $out/share/licenses/springchick/IBMPlexMono-LICENSE.txt
  '';

  # Must match the desktop file's DesktopNames.
  passthru.providedSessions = [ "springchick" ];

  meta = {
    description = "iOS Springboard-style Wayland compositor";
    mainProgram = "springchick";
    license = lib.licenses.gpl2Only;
    platforms = lib.platforms.linux;
  };
}
