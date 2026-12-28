# webxy-vault-core: KeePassXC as nixpkgs has it, its security patches too, with
# only the program that `crates/webxy-vaultd/core` adds to its build.
{
  keepassxc,
  openssl,
  python3,
}:

keepassxc.overrideAttrs (old: {
  pname = "webxy-vault-core";
  outputs = [ "out" ];

  cmakeFlags = old.cmakeFlags ++ [
    "-DCMAKE_PROJECT_KeePassXC_INCLUDE=${../crates/webxy-vaultd/core}/hook.cmake"
    # Their code is in the window's half, and the vault's half would call it.
    "-DKPXC_FEATURE_SSHAGENT:BOOL=OFF"
    "-DKPXC_FEATURE_FDOSECRETS:BOOL=OFF"
    "-DKPXC_FEATURE_NETWORK:BOOL=OFF"
    "-DKPXC_FEATURE_DOCS:BOOL=OFF"
    "-DWITH_GUI_TESTS:BOOL=OFF"
  ];
  buildFlags = [ "webxy-vault-core" ];

  doCheck = false;
  dontWrapQtApps = true;
  dontWrapGApps = true;
  preFixup = "";
  installPhase = ''
    runHook preInstall
    install -Dm555 "$(find . -name webxy-vault-core -type f -perm -u+x)" $out/bin/webxy-vault-core
    runHook postInstall
  '';
  postInstall = "";

  doInstallCheck = true;
  nativeInstallCheckInputs = [
    openssl
    python3
  ];
  installCheckPhase = ''
    for check in check check_merge; do
      python3 ${../crates/webxy-vaultd/core}/$check.py $out/bin/webxy-vault-core ${keepassxc}/bin/keepassxc-cli &
      checks+=($!)
    done
    for check in "''${checks[@]}"; do
      wait $check
    done
  '';

  meta = old.meta // {
    description = "KeePassXC's vault and passkeys, for webxy-vaultd";
    mainProgram = "webxy-vault-core";
  };
})
