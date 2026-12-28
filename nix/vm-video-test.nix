# A page's video: in a window of its own over the desktop, and on the whole
# screen, with none of webxy's around it.
#
# Run:  nix build .#checks.x86_64-linux.vm-video -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest;

  # Its title is what a check can read of a page.
  page = pkgs.writeText "video.html" ''
    <!doctype html><title>video</title>
    <style>body { margin: 0; height: 100vh } video { width: 60% }</style>
    <div><video src="video.webm" loop></video></div>
    <script>
      const video = document.querySelector("video");
      const key = {
        s: () => video.play(),
        v: () => setTimeout(() => (video.volume /= 2), 2500),
        f: () => video.parentElement.requestFullscreen(),
        w: () => setTimeout(key.f, 2000),
        g: () => document.exitFullscreen(),
        p: () => video.requestPictureInPicture(),
        o: () => open("popup.html", "", "popup,width=640,height=480"),
      };
      addEventListener("keydown", (event) => event.altKey || key[event.key]?.());
      setInterval(() => {
        const out = document.pictureInPictureElement === video;
        const at = document.contains(video) ? "home" : "away";
        document.title = [
          "video", innerWidth + "x" + innerHeight, video.paused ? "stopped" : "plays",
          at, out ? "floats" : "sits", "at", video.currentTime.toFixed(1), "of", video.volume,
        ].join(" ");
      }, 100);
    </script>
  '';
  popup = pkgs.writeText "popup.html" ''
    <!doctype html><title>popup</title>
    <style>body { margin: 0 } iframe { border: 0; width: 100%; height: 95vh }</style>
    <iframe src="video.html"></iframe>
    <script>
      setInterval(() => {
        document.title = ["popup", opener ? "opened" : "alone", frames[0].document.title].join(" ");
      }, 100);
    </script>
  '';
  site = pkgs.runCommand "video-site" { nativeBuildInputs = [ pkgs.ffmpeg-headless ]; } ''
    mkdir $out
    cp ${page} $out/video.html
    cp ${popup} $out/popup.html
    ffmpeg -v error -f lavfi -i testsrc2=size=320x180:rate=15:duration=60 \
      -f lavfi -i sine=frequency=300:duration=60 \
      -c:v libvpx -b:v 300k -c:a libopus $out/video.webm
  '';
in
mkSessionsTest {
  name = "springchick-video";

  extraPythonPackages = p: [ p.pillow ];

  extraMachineConfig = {
    programs.springchick.vault.enable = true;
    environment.systemPackages = [ pkgs.keepassxc ];
    systemd.services.video-site = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${pkgs.darkhttpd}/bin/darkhttpd ${site} --port 8001 --addr 127.0.0.1";
    };
    virtualisation.qemu.options = [
      "-device qemu-xhci,id=xhci"
      "-device usb-mouse,bus=xhci.0"
    ];
  };

  testScript = builtins.readFile ./vault.py + ''
    from PIL import Image


    def title() -> str:
        return next((w.title for w in on_desktop() if w.title.startswith("video")), "")


    def popup() -> str:
        return next((w.title for w in on_desktop() if w.title.startswith("popup")), "")


    def bar(name: str) -> bytes:
        """The end of the address bar, where the button comes."""
        machine.screenshot(name)
        seen = Image.open(f"{machine.out_dir}/{name}.png").convert("L")
        return seen.crop((560, 0, 660, 44)).tobytes()


    def is_now(what: str) -> None:
        wait(f"the video {what}", lambda: what in title())


    def second() -> float:
        return float(title().split(" at ")[1].split(" ")[0])


    def goes_on() -> None:
        was = second()
        wait("the video goes on", lambda: second() != was)


    def panel() -> tuple[int, int, int, int]:
        """The left and the top of the panel, and its width and height."""
        at = re.search(r"@(-?\d+),(-?\d+)\+(\d+)x(\d+)", desktop("pip"))
        assert at is not None, "there is no panel"
        x, y, w, h = map(int, at.groups())
        return x, y, w, h


    def picture(name: str) -> bytes:
        """What is in the middle of the panel, where the play button comes."""
        machine.screenshot(name)
        x, y, w, h = panel()
        seen = Image.open(f"{machine.out_dir}/{name}.png").convert("L")
        x, y = x + w // 2, y + h // 2
        return seen.crop((x - 40, y - 14, x + 40, y + 14)).tobytes()


    def mouse(step: str, times: int) -> None:
        assert isinstance(machine, QemuMachine)
        for _ in range(times):
            machine.send_monitor_command(f"mouse_move {step}")
            time.sleep(0.05)
        time.sleep(1)


    def tap(x: int, y: int) -> None:
        desktop(f"tap {x} {y}")
        time.sleep(1)


    def tap_middle() -> None:
        x, y, w, h = panel()
        tap(x + w // 2, y + h // 2)


    def tap_corner(from_right: int) -> None:
        x, y, w, _ = panel()
        tap(x + w - from_right, y + 18)


    def no_panel() -> None:
        wait("the panel is gone", lambda: desktop("pip") == "")


    def windows_and_blocks(count: int) -> None:
        wait(f"{count} windows and blocks", lambda: len(on_desktop()) == len(ids()) == count)


    machine.wait_for_open_port(8001)
    new_vault(machine, VAULT)
    machine.succeed(AGENT.format("start"))
    machine.wait_until_succeeds(f"test -S {RUN}/webxy/vault.sock", timeout=20)
    desktop("page http://127.0.0.1:8001/video.html")
    wait("the page is there", lambda: "stopped home sits" in title(), 60)
    tap(400, 700)

    with subtest("a popup's video is that window's to float, and not its opener's"):
        before = bar("before")
        desktop("key o")
        wait("the popup is there", lambda: "opened video" in popup(), 30)
        time.sleep(2)
        tap(640, 500)
        desktop("key s")
        wait("its video plays", lambda: "plays home sits" in popup())
        time.sleep(1)
        machine.screenshot("popup")
        tap(940, 180)
        wait("its button floats it", lambda: "plays away floats" in popup())
        panel()
        chord("Alt_L", "p")
        wait("Alt+P brings it back", lambda: "plays home sits" in popup())
        no_panel()
        desktop("run close-app")
        wait("the popup is gone", lambda: popup() == "")
        time.sleep(1)
        assert bar("after") == before, "the opener's address bar has changed"
        tap(400, 700)

    desktop("key s")
    is_now("plays")

    with subtest("a video on the whole screen has nothing around it"):
        inside = title().split()[1]
        assert inside != "1280x800"
        desktop("key f")
        is_now("1280x800")
        desktop("key g")
        is_now(inside)

    with subtest("webxy asks about a password only where its address bar shows"):
        desktop("key f")
        is_now("1280x800")
        chord("Control_L", "Shift_L", "l")
        time.sleep(3)
        machine.screenshot("asked")
        is_now(inside)
        desktop("key Escape")
        tap(400, 700)

    with subtest("a page gets no whole screen while it asks, and gets it after"):
        desktop("key w")
        chord("Control_L", "Shift_L", "l")
        time.sleep(4)
        assert title().split()[1] == inside, title()
        desktop("key Escape")
        tap(400, 700)
        desktop("key f")
        is_now("1280x800")
        desktop("key g")
        is_now(inside)

    with subtest("Alt+P floats the video over the desktop, and it is no window of a workspace"):
        chord("Alt_L", "p")
        is_now("plays away floats")
        panel()
        goes_on()
        windows_and_blocks(1)
        assert front().startswith("video")

    with subtest("a video keeps what the click that started it allows"):
        desktop("key v")
        is_now("of 0.5")
        time.sleep(1)
        is_now("plays away")
        goes_on()

    with subtest("the first tap shows the buttons, and the next one is on them"):
        tap_middle()
        is_now("plays")
        tap_middle()
        is_now("stopped")
        tap_middle()
        is_now("plays")

    with subtest("back to the page, the video goes on"):
        tap_corner(58)
        is_now("plays home sits")
        no_panel()
        goes_on()

    with subtest("a video floats while another page is on its way"):
        # In one breath, or that page has the key.
        asks = [f"page {SITE}/one.html", "keydown Alt_L", "key p", "keyup Alt_L"]
        tester("; ".join(f"springchick {ask}" for ask in asks))
        is_now("plays away floats")
        wait("there is a panel", lambda: desktop("pip") != "", 2)
        wait("the other page is there", lambda: has("one"))
        windows_and_blocks(2)
        panel()
        desktop(f"focus {window('one')}")
        desktop("run close-app")
        windows_and_blocks(1)
        chord("Alt_L", "p")
        is_now("plays home sits")

    with subtest("a page's own button floats it, and closing the panel stops it"):
        desktop("key p")
        is_now("plays away floats")
        tap_middle()
        tap_corner(18)
        is_now("stopped home sits")
        no_panel()

    with subtest("a stopped video stays so where it goes, and has its picture"):
        chord("Alt_L", "p")
        is_now("stopped away floats")
        time.sleep(2)
        is_now("stopped away floats")
        assert max(picture("stopped")) > 100

    with subtest("a mouse over the panel shows the buttons"):
        assert isinstance(machine, QemuMachine)
        # The PS/2 mouse comes before the USB one.
        mice = machine.send_monitor_command("info mice").splitlines()
        usb = [m for m in mice if "#" in m and "absolute" not in m][-1]
        machine.send_monitor_command(f"mouse_set {usb.split('#')[1].split(':')[0]}")
        bare = picture("bare")
        mouse("200 -200", 20)
        mouse("-20 20", 3)
        assert picture("mouse-over") != bare
        mouse("-200 200", 10)
        assert picture("mouse-gone") == bare

    with subtest("a page that closes takes its panel along"):
        desktop("run close-app")
        wait("the page is gone", lambda: title() == "")
        no_panel()
        windows_and_blocks(0)

    nothing_crashed()
  '';
}
