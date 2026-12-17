//! The specs' benches as PNGs: every drawer in each of its states and the
//! clock's, beside a rail, in both themes.
//!
//!     cargo run -p sc-controls-skia --example preview [DIR]
//!
//! DIR is `target/preview` unless given.

use std::path::Path;

use sc_controls_agents as ag;
use sc_controls_battery as bat;
use sc_controls_bluetooth as bt;
use sc_controls_displays as dsp;
use sc_controls_model::protocol::LinkState;
use sc_controls_model::{Point, SecretString, Session};
use sc_controls_shell::clock::{Clock, Face, Moment, Setup, Weekday, Zone};
use sc_controls_shell::{metrics, Key, Shell, DESK_DIM};
use sc_controls_skia::{drawer, icons, Fonts, Ink, Theme};
use sc_controls_sound as snd;
use sc_controls_switches as sw;
use sc_controls_tailscale as ts;
use sc_controls_wifi::{AccessPoint, Event, Icon, Snapshot, Tool};
use skia_safe::{surfaces, Canvas, Color, EncodedImageFormat, Font, Paint, RRect, Rect};

const SCALE: f32 = 2.0;
/// The bench's screen, logical px.
const SCREEN: (f32, f32) = (420.0, 500.0);
const RAIL: f32 = 32.0;

const OPEN: u32 = 0;
const PSK: u32 = 0x188;
const SAE: u32 = 0x488;
const EAP: u32 = 0x288;

fn ap(ssid: &str, strength: u8, rsn_flags: u32) -> AccessPoint {
    AccessPoint {
        ssid: ssid.into(),
        strength,
        flags: (rsn_flags != 0) as u32,
        wpa_flags: 0,
        rsn_flags,
    }
}

fn home() -> Snapshot {
    Snapshot {
        device: "wlan0".into(),
        enabled: true,
        hardware_enabled: true,
        hotspot: false,
        state: 100,
        connectivity: 4,
        active: Some(b"fjordnett-5G".to_vec()),
        access_points: vec![
            ap("fjordnett-5G", 92, SAE),
            ap("fjordnett", 81, PSK),
            ap("Kaffebrenneriet", 64, OPEN),
            ap("Telenor-7F21", 47, PSK),
            ap("eduroam", 38, EAP),
        ],
        saved: vec![b"fjordnett-5G".to_vec(), b"fjordnett".to_vec()],
    }
}

fn idle() -> Snapshot {
    Snapshot {
        state: 30,
        active: None,
        ..home()
    }
}

fn on(ssid: &str, base: Snapshot) -> Snapshot {
    let mut saved = base.saved.clone();
    saved.push(ssid.into());
    Snapshot {
        active: Some(ssid.into()),
        saved,
        ..base
    }
}

struct Wifi {
    name: &'static str,
    tool: Tool,
    keys: Vec<Key>,
}

enum Rail {
    Wifi(Icon),
    Tailscale(ts::Icon),
    Battery(bat::Icon),
    Agents(ag::Icon),
    Bluetooth(bt::Icon),
    Sound(snd::Icon),
    Displays(dsp::Icon),
}

struct Scene {
    name: String,
    model: Option<sc_controls_model::Model<()>>,
    rail: Option<Rail>,
    keys: Vec<Key>,
    /// The time ages are said from, when not the clock's.
    now: Option<u64>,
    /// A slider held by a finger, and where.
    slide: Option<(&'static str, f32)>,
}

impl From<Wifi> for Scene {
    fn from(wifi: Wifi) -> Scene {
        let model = wifi.tool.model();
        Scene {
            name: wifi.name.into(),
            rail: model.as_ref().map(|m| Rail::Wifi(m.icon)),
            model: model.map(|m| m.map_icon(|_| ())),
            keys: wifi.keys,
            now: None,
            slide: None,
        }
    }
}

fn scene(name: &'static str, snapshot: Snapshot) -> Wifi {
    let mut tool = Tool::default();
    tool.snapshot(Some(snapshot), 0);
    Wifi {
        name,
        tool,
        keys: Vec::new(),
    }
}

/// The Tailscale spec's tailnet, with Mullvad's exit nodes on it.
fn tailnet() -> ts::Snapshot {
    const AT: u64 = 1_800_000_000;
    let peer = |id: &str, name: &str, os: &str, ip: &str, path: Option<ts::Path>| ts::Peer {
        id: id.into(),
        name: name.into(),
        address: format!("{name}.tail3f2a.ts.net"),
        os: os.into(),
        online: path.is_some(),
        path: path.unwrap_or_default(),
        ip: Some(ip.into()),
        ..ts::Peer::default()
    };
    let relay = |code: &str| Some(ts::Path::Relay(code.into()));
    let exit = |peer: ts::Peer| ts::Peer { exit: true, ..peer };
    let mut peers = vec![
        exit(peer(
            "nFx1",
            "fox",
            "linux",
            "100.101.7.12",
            Some(ts::Path::Direct),
        )),
        ts::Peer {
            ..exit(peer("nMw2", "meow", "linux", "100.88.41.3", relay("fra")))
        },
        peer(
            "nPx3",
            "pixel-9",
            "android",
            "100.73.12.90",
            Some(ts::Path::Idle),
        ),
        ts::Peer {
            seen: Some(AT - 3 * 3600),
            ..exit(peer("nNs4", "nas", "linux", "100.64.20.5", None))
        },
        ts::Peer {
            owner: Some("ingrid".into()),
            ..peer(
                "nIg5",
                "ingrid-mbp",
                "macOS",
                "100.97.3.44",
                Some(ts::Path::Idle),
            )
        },
        ts::Peer {
            seen: Some(AT - 3 * 86_400),
            ..peer("nWx6", "work-x1", "windows", "100.70.8.19", None)
        },
    ];
    let mullvad = [
        ("Germany", "DE", "Frankfurt", "de-fra-wg-007", 80),
        ("Germany", "DE", "Berlin", "de-ber-wg-002", 60),
        ("Netherlands", "NL", "Amsterdam", "nl-ams-wg-104", 75),
        ("Norway", "NO", "Oslo", "no-osl-wg-003", 90),
        ("Norway", "NO", "Stavanger", "no-svg-wg-001", 70),
        ("Sweden", "SE", "Stockholm", "se-sto-wg-012", 85),
        ("Sweden", "SE", "Gothenburg", "se-got-wg-004", 65),
        ("Sweden", "SE", "Malmö", "se-mma-wg-002", 60),
        ("USA", "US", "New York", "us-nyc-wg-301", 70),
        ("USA", "US", "Chicago", "us-chi-wg-105", 60),
        ("USA", "US", "Los Angeles", "us-lax-wg-401", 65),
        ("USA", "US", "Seattle", "us-sea-wg-002", 55),
    ];
    peers.extend(
        mullvad.map(|(country, code, city, name, priority)| ts::Peer {
            id: format!("mv-{name}"),
            name: name.into(),
            address: format!("{name}.mullvad.ts.net"),
            os: "linux".into(),
            online: true,
            exit: true,
            place: Some(ts::Place {
                country: country.into(),
                code: code.into(),
                city: city.into(),
                priority,
            }),
            ..ts::Peer::default()
        }),
    );
    let account = |id: &str, name: &str, tailnet: &str| ts::Account {
        id: id.into(),
        name: name.into(),
        tailnet: tailnet.into(),
    };
    ts::Snapshot {
        state: ts::Backend::Running,
        want: true,
        name: "arne-fw13".into(),
        at: AT,
        peers,
        suggested: Some("nMw2".into()),
        accounts: vec![
            account("personal", "personal", "tail3f2a.ts.net"),
            account("work", "work", "acme-corp.ts.net"),
        ],
        account: Some("personal".into()),
        ..ts::Snapshot::default()
    }
}

fn tailscale_scenes() -> Vec<Scene> {
    let tool = |snapshot: ts::Snapshot| {
        let mut tool = ts::Tool::default();
        tool.snapshot(ts::Daemon::Up(snapshot), 0);
        tool
    };
    let scene = |name: &str, tool: &ts::Tool, keys: Vec<Key>| {
        let model = tool.model();
        Scene {
            name: format!("ts-{name}"),
            rail: model.icon.map(Rail::Tailscale),
            model: Some(model.map_icon(|_| ())).filter(|m| m.absent.is_none()),
            keys,
            now: None,
            slide: None,
        }
    };
    let state = |state| ts::Snapshot {
        state,
        want: state != ts::Backend::Stopped,
        ..tailnet()
    };
    let logged_out = || ts::Snapshot {
        state: ts::Backend::NeedsLogin,
        want: false,
        peers: Vec::new(),
        accounts: Vec::new(),
        ..tailnet()
    };
    let through = |id: &str| ts::Snapshot {
        exit: Some(id.into()),
        ..tailnet()
    };
    let down = |n| vec![Key::Down; n];
    let mut scenes = vec![scene("home", &tool(tailnet()), Vec::new())];

    scenes.push(scene("exit", &tool(through("nFx1")), down(2)));
    scenes.push(scene("exit-down", &tool(through("nNs4")), Vec::new()));

    let mut city = tool(through("mv-no-svg-wg-001"));
    city.act(Some("mv:NO"), "longer", 0);
    city.act(Some("mv:NO"), "longer", 0);
    scenes.push(scene("mullvad", &city, down(5)));

    // Enter on a device copies its address, and the row says so.
    let mut copied = down(9);
    copied.push(Key::Enter);
    scenes.push(scene("copied", &tool(tailnet()), copied));

    let warning = "can't reach the coordination server (controlplane.tailscale.com)";
    scenes.push(scene(
        "health",
        &tool(ts::Snapshot {
            health: vec![warning.into()],
            ..tailnet()
        }),
        Vec::new(),
    ));

    let mut denied = tool(tailnet());
    denied.act(Some("exit:nFx1"), "use", 0);
    denied.event(ts::Event::Denied, 0);
    scenes.push(scene("not-operator", &denied, down(2)));

    let mut logout = tool(tailnet());
    logout.act(Some("acct:personal"), "logout", 0);
    scenes.push(scene("logout", &logout, down(16)));

    scenes.push(scene("logged-out", &tool(logged_out()), Vec::new()));
    let mut asking = tool(logged_out());
    asking.act(Some("login"), "login", 0);
    scenes.push(scene("login-asking", &asking, Vec::new()));
    let url = "https://login.tailscale.com/a/7f3c19a2b4e8";
    asking.event(ts::Event::LoginUrl(url.into()), 0);
    scenes.push(scene("login-link", &asking, Vec::new()));
    asking.snapshot(ts::Daemon::Up(tailnet()), 0);
    scenes.push(scene("logged-in", &asking, Vec::new()));

    scenes.push(scene("off", &tool(state(ts::Backend::Stopped)), Vec::new()));
    scenes.push(scene(
        "starting",
        &tool(state(ts::Backend::Starting)),
        Vec::new(),
    ));
    let waiting = ts::Snapshot {
        peers: Vec::new(),
        ..state(ts::Backend::NeedsMachineAuth)
    };
    scenes.push(scene("needs-approval", &tool(waiting), Vec::new()));
    let mut gone = ts::Tool::default();
    gone.snapshot(ts::Daemon::Down, 0);
    scenes.push(scene("stopped", &gone, Vec::new()));
    scenes
}

/// The Battery spec's day, a reading each quarter of an hour, down to `end`.
fn day(now: u64, end: f32, charging: bool) -> Vec<Point> {
    let mut points = Vec::new();
    // From and to so many quarters ago, and the charge at each.
    let mut stretch = |from: u32, to: u32, start: f32, stop: f32, charging: bool| {
        for back in (to + 1..=from).rev() {
            let done = (from - back) as f32 / (from - to) as f32;
            let percent = (start + done * (stop - start)).round();
            points.push(Point(now - u64::from(back) * 900, percent, charging));
        }
    };
    stretch(62, 52, 100.0, 78.0, false);
    stretch(38, 30, 76.0, 38.0, false);
    stretch(30, 24, 38.0, 86.0, true);
    stretch(24, 0, 86.0, end, false);
    points.push(Point(now, end, charging));
    points
}

fn battery_scenes() -> Vec<Scene> {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = since.map_or(0, |since| since.as_millis() as u64);
    let laptop = |percent: f64, state: u32| bat::Snapshot {
        battery: Some(bat::Battery {
            percent,
            state,
            on_battery: state == bat::DISCHARGING,
            to_empty: (percent * 180.0) as u64,
            to_full: ((100.0 - percent) * 78.0) as u64,
            health: Some(bat::Health {
                capacity: 91.0,
                full: 51.9,
                design: 57.0,
            }),
            critical: Some(bat::Critical {
                percent: 2.0,
                action: "HybridSleep".into(),
            }),
        }),
        profiles: Some(bat::Profiles {
            active: "balanced".into(),
            offered: ["power-saver", "balanced", "performance"]
                .map(String::from)
                .into(),
            ..bat::Profiles::default()
        }),
        inhibitors: Vec::new(),
        history: day(now / 1000, percent as f32, state == bat::CHARGING),
        // Oslo's, in winter.
        offset: 3600,
    };
    let tool = |snapshot: bat::Snapshot| {
        let mut tool = bat::Tool::default();
        tool.snapshot(Some(snapshot), now);
        tool
    };
    let scene = |name: &str, tool: &bat::Tool, keys: Vec<Key>| {
        let model = tool.model();
        Scene {
            name: format!("bat-{name}"),
            rail: model.icon.map(Rail::Battery),
            model: Some(model.map_icon(|_| ())).filter(|m| m.absent.is_none()),
            keys,
            now: None,
            slide: None,
        }
    };
    let on_battery = || laptop(64.0, bat::DISCHARGING);
    let profiles = |change: fn(&mut bat::Profiles)| {
        let mut snapshot = on_battery();
        if let Some(profiles) = &mut snapshot.profiles {
            change(profiles);
        }
        snapshot
    };
    let mut scenes = vec![scene("laptop", &tool(on_battery()), Vec::new())];

    let mut awake = tool(on_battery());
    awake.act(Some("awake"), "toggle", now);
    scenes.push(scene("awake", &awake, vec![Key::Down; 3]));
    awake.act(Some("awake"), "toggle", now);
    scenes.push(scene("awake-off", &awake, vec![Key::Down; 3]));

    let low = tool(laptop(6.0, bat::DISCHARGING));
    scenes.push(scene("low", &low, Vec::new()));
    let charging = tool(laptop(64.0, bat::CHARGING));
    scenes.push(scene("charging", &charging, Vec::new()));
    scenes.push(scene("full", &tool(laptop(100.0, bat::FULL)), Vec::new()));
    let pending = tool(laptop(80.0, bat::PENDING));
    scenes.push(scene("not-charging", &pending, Vec::new()));

    let mut hot = tool(profiles(|p| {
        p.degraded = "high-operating-temperature".into()
    }));
    hot.act(Some("performance"), "use", now);
    scenes.push(scene("too-hot", &hot, vec![Key::Char('3')]));
    let held = profiles(|p| {
        p.active = "performance".into();
        p.holds = vec![bat::Hold {
            profile: "performance".into(),
            app: "com.valvesoftware.Steam".into(),
            reason: "game running".into(),
        }];
    });
    scenes.push(scene("held", &tool(held), Vec::new()));
    let mut denied = tool(on_battery());
    let call = denied.act(Some("power-saver"), "use", now).remove(0);
    denied.event(bat::Event::Denied(call), now);
    scenes.push(scene("not-allowed", &denied, Vec::new()));

    let video = bat::Snapshot {
        inhibitors: vec![bat::Inhibitor {
            what: "idle".into(),
            who: "Firefox".into(),
            why: "playing video".into(),
        }],
        ..on_battery()
    };
    scenes.push(scene("video", &tool(video), vec![Key::Down; 3]));
    let bare = bat::Snapshot {
        profiles: None,
        ..on_battery()
    };
    scenes.push(scene("no-profiles", &tool(bare), Vec::new()));
    // A desktop: no drawer, and nothing on the rail.
    let desktop = tool(bat::Snapshot::default());
    scenes.push(scene("desktop", &desktop, Vec::new()));
    scenes
}

fn agent_scenes() -> Vec<Scene> {
    const HERE: &str = "/run/user/1000/rex/server.sock";
    const FOX: &str = "https://fox.tail3f2a.ts.net";
    const MEOW: &str = "https://meow.tail3f2a.ts.net";
    const NOW: u64 = 1_797_108_380;
    let session = |id: &str, server: &str, host: Option<&str>, place: &str| Session {
        id: id.into(),
        server: server.into(),
        host: host.map(Into::into),
        place: Some(place.into()),
        link: LinkState::Up,
    };
    let told = |fox: LinkState| {
        let mut sessions = vec![
            session("s1", HERE, None, "ws 2"),
            session("s3", FOX, Some("fox"), "ws 4"),
            session("s5", MEOW, Some("meow"), "ws 5"),
        ];
        sessions[1].link = fox;
        sessions
    };
    let agent = |app: &str, state: &str, ago: u64, msg: &str| ag::Record {
        state: state.into(),
        app: Some(app.into()),
        msg: Some(msg.into()).filter(|m: &String| !m.is_empty()),
        at: NOW - ago,
        ..ag::Record::default()
    };
    let bench = || {
        let mut tool = ag::Tool::new(HERE);
        for server in [HERE, FOX, MEOW] {
            tool.up(server, ag::Snapshot::default());
        }
        tool.sessions(Some(told(LinkState::Up)));
        let mut asks = agent("claude-code", "blocked", 40, "Run cargo test?");
        asks.kind = Some("permission".into());
        tool.status(HERE, "s1", "b7", "", asks);
        tool.title(HERE, "s1", "b7", "springchick · rail");
        let mut builds = agent("codex", "working", 5, "Building /controls/agents");
        builds.progress = Some(62);
        tool.status(FOX, "s3", "b2", "", builds);
        tool.title(FOX, "s3", "b2", "fjordxy-web");
        let done = agent("claude-code", "done", 190, "Tests passed, 48 files changed");
        tool.status(HERE, "s1", "b9", "", done);
        tool.title(HERE, "s1", "b9", "springchick/controls");
        let failed = agent("claude-code", "error", 720, "API error 529, overloaded");
        tool.status(MEOW, "s5", "b4", "", failed);
        tool.title(MEOW, "s5", "b4", "fjordxy/login");
        tool.status(HERE, "s1", "b1", "", agent("codex", "idle", 4000, ""));
        tool.title(HERE, "s1", "b1", "dotfiles");
        tool.status(
            FOX,
            "s3",
            "b5",
            "",
            agent("claude-code", "idle", 90_000, ""),
        );
        tool.title(FOX, "s3", "b5", "springchick-ci");
        tool
    };
    let scene = |name: &str, tool: &ag::Tool, keys: Vec<Key>| {
        let model = tool.model();
        Scene {
            name: format!("ag-{name}"),
            rail: model.icon.map(Rail::Agents),
            model: Some(model.map_icon(|_| ())).filter(|m| m.absent.is_none()),
            keys,
            now: Some(NOW),
            slide: None,
        }
    };
    let mut scenes = vec![scene("bench", &bench(), Vec::new())];
    scenes.push(scene("moved", &bench(), vec![Key::Char('j'); 2]));
    for (name, link) in [
        ("reconnecting", LinkState::Reconnecting),
        ("offline", LinkState::Offline),
    ] {
        let mut tool = bench();
        tool.sessions(Some(told(link)));
        scenes.push(scene(name, &tool, Vec::new()));
    }
    let mut calm = ag::Tool::new(HERE);
    calm.up(HERE, ag::Snapshot::default());
    calm.sessions(Some(told(LinkState::Up)));
    calm.status(
        HERE,
        "s1",
        "b9",
        "",
        agent("claude-code", "working", 12, "Reading files"),
    );
    calm.title(HERE, "s1", "b9", "springchick/controls");
    calm.status(HERE, "s1", "b1", "", agent("codex", "done", 300, ""));
    calm.title(HERE, "s1", "b1", "dotfiles");
    scenes.push(scene("calm", &calm, Vec::new()));
    let mut none = ag::Tool::new(HERE);
    none.up(HERE, ag::Snapshot::default());
    none.sessions(Some(Vec::new()));
    scenes.push(scene("none", &none, Vec::new()));
    scenes
}

fn bluetooth_scenes() -> Vec<Scene> {
    const XM5: &str = "AC:80:0A:3F:12:9E";
    const K3: &str = "DC:2C:26:41:7B:05";
    const MX: &str = "E4:1F:7A:90:3C:D8";
    const PIXEL: &str = "5C:3A:45:8E:21:F4";
    const JBL: &str = "B8:F6:53:0D:77:A1";
    const K8: &str = "D4:3F:EB:62:19:3A";
    const IPHONE: &str = "3C:28:6D:A0:5E:17";
    let device = |address: &str, alias: &str, icon: &str| bt::Device {
        address: address.into(),
        alias: alias.into(),
        named: true,
        icon: Some(icon.into()),
        ..bt::Device::default()
    };
    let paired = |address, alias, icon| bt::Device {
        paired: true,
        trusted: true,
        ..device(address, alias, icon)
    };
    let nearby = |address, alias, icon, rssi| bt::Device {
        rssi: Some(rssi),
        ..device(address, alias, icon)
    };
    let desk = |battery: u8| bt::Snapshot {
        adapter: "hci0".into(),
        powered: true,
        blocked: None,
        discovering: false,
        devices: vec![
            bt::Device {
                connected: true,
                battery: Some(battery),
                ..paired(XM5, "WH-1000XM5", "audio-headphones")
            },
            paired(K3, "Keychron K3", "input-keyboard"),
            paired(MX, "MX Master 3S", "input-mouse"),
        ],
    };
    let found = || {
        let mut snapshot = desk(80);
        snapshot.devices.extend([
            nearby(PIXEL, "Pixel 9", "phone", -48),
            nearby(JBL, "JBL Flip 6", "audio-card", -60),
            nearby(K8, "Keychron K8", "input-keyboard", -55),
        ]);
        snapshot
    };
    let tool = |snapshot: bt::Snapshot| {
        let mut tool = bt::Tool::default();
        tool.snapshot(Ok(snapshot), 0);
        tool
    };
    let scene = |name: &str, tool: &bt::Tool, keys: Vec<Key>| {
        let model = tool.model();
        Scene {
            name: format!("bt-{name}"),
            rail: model
                .absent
                .is_none()
                .then_some(Rail::Bluetooth(model.icon)),
            model: Some(model.map_icon(|_| ())).filter(|m| m.absent.is_none()),
            keys,
            now: None,
            slide: None,
        }
    };
    let asked = |tool: &mut bt::Tool, ask| {
        tool.event(bt::Event::Asked(ask), 700);
    };
    let mut scenes = vec![scene("desk", &tool(desk(80)), Vec::new())];

    let mut scanning = tool(desk(80));
    scanning.act(None, "scan", 0);
    scanning.snapshot(Ok(found()), 3_500);
    scenes.push(scene("scanning", &scanning, vec![Key::Down; 3]));

    let mut phone = tool(found());
    phone.act(Some(PIXEL), "pair", 0);
    let code = bt::Ask::Confirm {
        device: PIXEL.into(),
        passkey: 482_913,
    };
    asked(&mut phone, code);
    scenes.push(scene("phone", &phone, Vec::new()));

    let mut keyboard = tool(found());
    keyboard.act(Some(K8), "pair", 0);
    let typing = bt::Ask::Display {
        device: K8.into(),
        passkey: 291_604,
        entered: 2,
    };
    asked(&mut keyboard, typing);
    scenes.push(scene("keyboard", &keyboard, Vec::new()));

    let mut passkey = tool(found());
    passkey.act(Some(K8), "pair", 0);
    asked(&mut passkey, bt::Ask::Passkey { device: K8.into() });
    scenes.push(scene(
        "passkey",
        &passkey,
        vec![Key::Char('1'), Key::Char('3')],
    ));

    let mut pin = tool(found());
    pin.act(Some(JBL), "pair", 0);
    asked(&mut pin, bt::Ask::Pin { device: JBL.into() });
    scenes.push(scene("pin", &pin, Vec::new()));

    let mut speaker = tool(found());
    speaker.act(Some(JBL), "pair", 0);
    scenes.push(scene("pairing", &speaker, Vec::new()));

    // A phone asks with the drawer closed: the rune alone, amber.
    let mut with_iphone = desk(80);
    with_iphone
        .devices
        .push(nearby(IPHONE, "Ingrid's iPhone", "phone", -50));
    let mut incoming = tool(with_iphone);
    let code = bt::Ask::Confirm {
        device: IPHONE.into(),
        passkey: 617_250,
    };
    asked(&mut incoming, code);
    let closed = Scene {
        model: None,
        ..scene("incoming-closed", &incoming, Vec::new())
    };
    scenes.push(closed);
    scenes.push(scene("incoming", &incoming, Vec::new()));

    scenes.push(scene("low", &tool(desk(12)), Vec::new()));

    let mut asleep = tool(desk(80));
    asleep.act(Some(MX), "connect", 0);
    asleep.event(
        bt::Event::Done {
            op: bt::Op::Connect,
            device: MX.into(),
            result: Err(bt::Failure::new(
                "org.bluez.Error.Failed",
                "br-connection-page-timeout",
            )),
        },
        2_200,
    );
    scenes.push(scene("failed", &asleep, vec![Key::Down, Key::Down]));

    let mut forget = tool(desk(80));
    forget.act(Some(K3), "forget", 0);
    scenes.push(scene("forget", &forget, vec![Key::Down]));

    let off = bt::Snapshot {
        powered: false,
        devices: Vec::new(),
        ..desk(80)
    };
    scenes.push(scene("off", &tool(off.clone()), Vec::new()));
    let mut blocked = tool(bt::Snapshot {
        blocked: Some(bt::Blocked::Airplane),
        ..off
    });
    blocked.act(None, "power", 0);
    scenes.push(scene("blocked", &blocked, Vec::new()));

    // No adapter: no drawer, and nothing on the rail.
    let mut none = bt::Tool::default();
    none.snapshot(Err(bt::Absent::Adapter), 0);
    scenes.push(scene("none", &none, Vec::new()));
    scenes
}

fn sound_scenes() -> Vec<Scene> {
    const NOW: u64 = 1_797_108_380_000;
    let device = |id: u32, name: &str, label: &str, volume: f32, place| snd::Device {
        id,
        name: name.into(),
        label: label.into(),
        volume,
        muted: false,
        place,
    };
    let speakers = device(
        50,
        "alsa_output.speaker",
        "Speakers",
        0.58,
        snd::Place::BuiltIn(Some("speakers".into())),
    );
    let music = |mode| snd::Place::Bluetooth {
        mode: Some(mode),
        codec: Some(match mode {
            snd::Mode::Music => "LDAC".into(),
            snd::Mode::Calls => "mSBC".into(),
        }),
    };
    let headphones = device(
        51,
        "bluez_output.AC_80_0A.1",
        "WH-1000XM5",
        0.45,
        music(snd::Mode::Music),
    );
    let display = device(
        52,
        "alsa_output.hdmi",
        "LG 27UL850",
        1.0,
        snd::Place::Display {
            port: "DisplayPort",
            name: Some("LG 27UL850".into()),
        },
    );
    let mic = device(
        53,
        "alsa_input.mic",
        "Built-in microphone",
        0.7,
        snd::Place::BuiltIn(Some("microphone".into())),
    );
    let stream = |id: u32, app: &str, volume: f32, sink: u32| snd::Stream {
        id,
        app: app.into(),
        volume,
        muted: false,
        sink: Some(sink),
    };
    let desk = || snd::Snapshot {
        sinks: vec![speakers.clone(), headphones.clone(), display.clone()],
        sources: vec![mic.clone()],
        default_sink: Some(speakers.name.clone()),
        default_source: Some(mic.name.clone()),
        streams: vec![
            stream(60, "Firefox", 1.0, 50),
            stream(61, "Spotify", 0.8, 50),
        ],
        recording: Vec::new(),
    };
    let on_headphones = || snd::Snapshot {
        default_sink: Some(headphones.name.clone()),
        streams: vec![
            stream(60, "Firefox", 1.0, 51),
            stream(61, "Spotify", 0.8, 51),
        ],
        ..desk()
    };
    let tool = |snapshot: snd::Snapshot| {
        let mut tool = snd::Tool::default();
        tool.snapshot(Some(snapshot), NOW);
        tool
    };
    let scene = |name: &str, tool: &snd::Tool, keys: Vec<Key>, slide| {
        let model = tool.model().expect("PipeWire has said something");
        Scene {
            name: format!("snd-{name}"),
            rail: model.icon.map(Rail::Sound),
            model: Some(model.map_icon(|_| ())).filter(|m| m.absent.is_none()),
            keys,
            now: None,
            slide,
        }
    };
    let mut scenes = vec![scene("desk", &tool(desk()), Vec::new(), None)];
    scenes.push(scene("output", &tool(desk()), vec![Key::Char('j')], None));
    scenes.push(scene("mic", &tool(desk()), vec![Key::Char('j'); 4], None));
    scenes.push(scene(
        "drag",
        &tool(desk()),
        Vec::new(),
        Some(("volume", 0.31)),
    ));
    scenes.push(scene("bluetooth", &tool(on_headphones()), Vec::new(), None));

    // An app joins a call: the headphones switch to calls, microphone and all.
    let calls = {
        let mut snapshot = on_headphones();
        snapshot.sinks[1].place = music(snd::Mode::Calls);
        let mut theirs = headphones.clone();
        theirs.id = 54;
        theirs.name = "bluez_input.AC_80_0A.0".into();
        theirs.volume = 0.8;
        theirs.place = music(snd::Mode::Calls);
        snapshot.default_source = Some(theirs.name.clone());
        snapshot.sources.push(theirs);
        snapshot.recording = vec!["Firefox".into()];
        snapshot
    };
    scenes.push(scene("calls", &tool(calls), vec![Key::Char('j'); 4], None));

    let mut muted = desk();
    muted.sinks[0].muted = true;
    scenes.push(scene("muted", &tool(muted), Vec::new(), None));
    let mut boosted = desk();
    boosted.sinks[0].volume = 1.2;
    scenes.push(scene("over", &tool(boosted), Vec::new(), None));
    let recording = snd::Snapshot {
        recording: vec!["Zoom".into()],
        ..desk()
    };
    scenes.push(scene("recording", &tool(recording), Vec::new(), None));
    let quiet = snd::Snapshot {
        streams: Vec::new(),
        ..desk()
    };
    scenes.push(scene("quiet", &tool(quiet), Vec::new(), None));
    let none = snd::Snapshot {
        sinks: Vec::new(),
        default_sink: None,
        streams: vec![snd::Stream {
            sink: None,
            ..stream(60, "Firefox", 1.0, 0)
        }],
        ..desk()
    };
    scenes.push(scene("no-output", &tool(none), Vec::new(), None));

    // The headphones walk away, and the sound goes back to the speakers.
    let mut gone = tool(on_headphones());
    let mut left = desk();
    left.sinks.remove(1);
    gone.snapshot(Some(left), NOW + 1000);
    scenes.push(scene("gone", &gone, Vec::new(), None));

    let mut failed = tool(desk());
    let call = failed.act(Some("volume"), "more", NOW).remove(0);
    failed.event(snd::Event::Failed(call), NOW);
    scenes.push(scene("failed", &failed, Vec::new(), None));
    // PipeWire stopped: no drawer, and nothing on the rail.
    let mut stopped = snd::Tool::default();
    stopped.snapshot(None, NOW);
    scenes.push(scene("stopped", &stopped, Vec::new(), None));
    scenes
}

fn display_scenes() -> Vec<Scene> {
    use dsp::Mode;
    let screen = |name: &str, model: &str, (w, h): (i32, i32), scale: f64| dsp::Screen {
        name: name.into(),
        description: model.into(),
        make: String::new(),
        model: model.into(),
        enabled: true,
        mode: Some(Mode {
            w,
            h,
            refresh: 60_000,
        }),
        scale,
    };
    let builtin = || screen("eDP-1", "BOE 0x0BCA", (2256, 1504), 1.5);
    let lg = || screen("DP-3", "LG 27UL850", (3840, 2160), 2.0);
    let dell = || screen("DP-1", "Dell U2720Q", (3840, 2160), 2.0);
    let benq = || screen("HDMI-A-1", "BenQ GW2780", (1920, 1080), 1.0);
    let tool = |screens: Vec<dsp::Screen>, lid: bool, backlight: Option<f32>| {
        let mut tool = dsp::Tool::default();
        tool.backlight(backlight);
        tool.screens(Some(screens), lid, 0);
        tool
    };
    let scene = |name: &str, tool: &dsp::Tool, now: u64, keys: Vec<Key>| {
        let model = tool.model(now);
        Scene {
            name: format!("dsp-{name}"),
            rail: model.icon.map(Rail::Displays),
            model: Some(model.map_icon(|_| ())).filter(|m| m.absent.is_none()),
            keys,
            now: None,
            slide: None,
        }
    };
    let mut scenes = vec![scene(
        "laptop",
        &tool(vec![builtin()], false, Some(0.6)),
        0,
        Vec::new(),
    )];
    let docked = || tool(vec![builtin(), lg()], false, Some(0.6));
    scenes.push(scene("docked", &docked(), 0, Vec::new()));

    // "only LG" picked and not yet applied.
    let mut picked = docked();
    picked.act(Some("show"), "longer", 0);
    picked.act(Some("show"), "longer", 0);
    scenes.push(scene("picked", &picked, 0, vec![Key::Down]));

    // Applied, and waiting to be kept, three seconds in.
    let mut waiting = docked();
    waiting.act(Some("show"), "longer", 0);
    waiting.act(Some("show"), "longer", 0);
    waiting.act(Some("show"), "apply", 0);
    let mut off = builtin();
    off.enabled = false;
    waiting.screens(Some(vec![off.clone(), lg()]), false, 0);
    waiting.event(dsp::Event::Applied(true), 0);
    scenes.push(scene("keep", &waiting, 3000, Vec::new()));

    let mut failed = docked();
    failed.act(Some("show"), "longer", 0);
    failed.act(Some("show"), "longer", 0);
    failed.act(Some("show"), "apply", 0);
    failed.event(dsp::Event::Applied(false), 0);
    scenes.push(scene("failed", &failed, 0, Vec::new()));

    let mut scale = docked();
    scale.act(Some("scale"), "shorter", 0);
    scenes.push(scene("scale", &scale, 0, vec![Key::Down, Key::Down]));

    scenes.push(scene(
        "lid-closed",
        &tool(vec![off, lg()], true, Some(0.6)),
        0,
        Vec::new(),
    ));

    let mut unplugged = docked();
    let mut gone = builtin();
    gone.enabled = false;
    unplugged.screens(Some(vec![gone, lg()]), false, 0);
    unplugged.screens(Some(vec![builtin()]), false, 0);
    scenes.push(scene("unplugged", &unplugged, 0, Vec::new()));

    let mut lowest = docked();
    lowest.backlight(Some(0.02));
    lowest.act(Some("brightness"), "less", 0);
    scenes.push(scene("lowest", &lowest, 0, Vec::new()));

    scenes.push(scene(
        "desktop-two",
        &tool(vec![dell(), benq()], false, None),
        0,
        Vec::new(),
    ));
    // One monitor and no backlight: no drawer, and nothing on the rail.
    scenes.push(scene(
        "desktop-one",
        &tool(vec![dell()], false, None),
        0,
        Vec::new(),
    ));
    scenes
}

fn switch_scenes() -> Vec<Scene> {
    use sw::Switch;
    let said = |on: &[Switch], missing: &[Switch]| {
        let mut said = sw::Snapshot([Some(false); 7]);
        on.iter().for_each(|s| said.set(*s, Some(true)));
        missing.iter().for_each(|s| said.set(*s, None));
        said
    };
    let tool = |said: sw::Snapshot| {
        let mut tool = sw::Tool::default();
        tool.snapshot(said);
        tool
    };
    let scene = |name: &str, tool: &sw::Tool, keys: Vec<Key>| {
        let model = tool.model();
        Scene {
            name: format!("sw-{name}"),
            rail: None,
            model: Some(model.map_icon(|_| ())).filter(|m| m.absent.is_none()),
            keys,
            now: None,
            slide: None,
        }
    };
    let phone = || tool(said(&[Switch::RotationLock, Switch::Dark], &[]));
    let mut scenes = vec![scene("phone", &phone(), Vec::new())];

    let flying = tool(said(&[Switch::Airplane, Switch::Torch], &[]));
    scenes.push(scene("airplane", &flying, vec![Key::Down, Key::Down]));

    let mut starting = phone();
    starting.act(Some("hotspot"), "toggle", 0);
    scenes.push(scene("hotspot", &starting, vec![Key::Down, Key::Down]));

    let mut failed = phone();
    let calls = failed.act(Some("torch"), "toggle", 0);
    failed.event(sw::Event::Failed(calls[0]), 0);
    scenes.push(scene("failed", &failed, Vec::new()));

    // A desk: one radio, and nothing that turns or shines.
    let desk = said(
        &[Switch::Dark],
        &[
            Switch::Mobile,
            Switch::Torch,
            Switch::RotationLock,
            Switch::Silent,
        ],
    );
    scenes.push(scene("desktop", &tool(desk), Vec::new()));
    scenes
}

fn scenes() -> Vec<Scene> {
    let wifi = wifi_scenes().into_iter().map(Scene::from);
    wifi.chain(tailscale_scenes())
        .chain(battery_scenes())
        .chain(agent_scenes())
        .chain(bluetooth_scenes())
        .chain(sound_scenes())
        .chain(display_scenes())
        .chain(switch_scenes())
        .collect()
}

fn wifi_scenes() -> Vec<Wifi> {
    let mut scenes = vec![scene("home", home())];

    let mut cafe = scene("cafe", home());
    cafe.tool.act(Some("Kaffebrenneriet"), "connect", 0);
    let portal = Snapshot {
        connectivity: 2,
        ..on("Kaffebrenneriet", home())
    };
    cafe.tool.snapshot(Some(portal), 0);
    scenes.push(cafe);

    scenes.push(scene(
        "no-internet",
        Snapshot {
            connectivity: 3,
            ..home()
        },
    ));

    let mut connecting = scene("connecting", home());
    connecting.tool.act(Some("fjordnett"), "connect", 0);
    let joining = Snapshot {
        state: 50,
        ..on("fjordnett", home())
    };
    connecting.tool.snapshot(Some(joining), 0);
    connecting.keys = vec![Key::Down];
    scenes.push(connecting);

    scenes.push(scene(
        "off",
        Snapshot {
            enabled: false,
            state: 20,
            active: None,
            access_points: Vec::new(),
            ..home()
        },
    ));
    scenes.push(scene(
        "blocked",
        Snapshot {
            hardware_enabled: false,
            state: 20,
            active: None,
            access_points: Vec::new(),
            ..home()
        },
    ));
    scenes.push(scene(
        "hotspot",
        Snapshot {
            hotspot: true,
            active: None,
            access_points: Vec::new(),
            ..home()
        },
    ));

    let mut expired = scene("expired", idle());
    expired.tool.event(
        Event::SecretsWanted {
            ssid: b"fjordnett-5G".to_vec(),
        },
        0,
    );
    expired.keys = "hunter".chars().map(Key::Char).collect();
    scenes.push(expired);

    let mut wrong = scene("wrong-password", home());
    wrong.keys = vec![Key::Down, Key::Down, Key::Down];
    wrong.tool.act(Some("Telenor-7F21"), "connect", 0);
    let guess = SecretString::from("not-the-one".to_string());
    wrong.tool.answer("Telenor-7F21", guess, 0);
    wrong.tool.event(Event::Failed { reason: 8 }, 0);
    scenes.push(wrong);

    let mut forget = scene("forget", home());
    forget.keys = vec![Key::Down];
    forget.tool.act(Some("fjordnett"), "forget", 0);
    scenes.push(forget);

    let mut block = home();
    let names = [
        "Telenor-4C21",
        "Altibox_88F2",
        "Get-5G-1A07",
        "NETGEAR-Hansen",
        "Telia-0D3B",
        "Lyse-77A1",
        "Altibox_03C9",
        "Telenor-B6E4",
        "iPhone (Sander)",
        "Get-2G-9F10",
        "DIRECT-7a-HP LaserJet Pro MFP M28w",
        "Telenor-21FA",
        "Nordnett",
        "Altibox_51D0",
        "Telia-E2C8",
        "Kjellerbod",
        "Get-5G-6C33",
        "Lyse-0B92",
        "TP-Link_4E1A",
        "Telenor-9D07",
        "Altibox_C410",
        "Ice-Wifi-2B",
    ];
    for (i, name) in names.into_iter().enumerate() {
        let flags = match i {
            _ if i % 7 == 3 => OPEN,
            _ if i % 3 == 0 => SAE,
            _ => PSK,
        };
        block
            .access_points
            .push(ap(name, 78 - ((i * 37) % 60) as u8, flags));
    }
    let mut top = scene("block", block.clone());
    top.keys = Vec::new();
    scenes.push(top);
    let mut middle = scene("block-scrolled", block);
    middle.keys = vec![Key::Down; 9];
    scenes.push(middle);

    scenes
}

/// The clock's drawer at one moment, with what a shell knows besides.
struct Dial {
    name: &'static str,
    now: Moment,
    setup: Setup,
    synced: Option<bool>,
}

/// The clock spec's boxes each ticked, and the night the year turns in week 53.
fn clock_scenes() -> Vec<Dial> {
    // 14:32:07 on 12 December 2026, in Oslo.
    let spec = Moment {
        unix: 1_797_082_327,
        offset: 3600,
    };
    let zones = || {
        let zone = |id, name| Zone::new(id, name).expect("a zone the tz database has");
        vec![
            zone("America/New_York", None),
            zone("Asia/Tokyo", None),
            zone("Asia/Kolkata", Some("the Bengaluru office, upstairs")),
        ]
    };
    let dial = |name, first, zones, synced| Dial {
        name,
        now: spec,
        setup: Setup { first, zones },
        synced,
    };
    vec![
        dial("clock", Weekday::Mon, Vec::new(), Some(true)),
        dial("clock-sunday", Weekday::Sun, Vec::new(), Some(true)),
        dial("clock-not-synced", Weekday::Mon, Vec::new(), Some(false)),
        dial("clock-zones", Weekday::Mon, zones(), None),
        dial("clock-all", Weekday::Sun, zones(), Some(false)),
        Dial {
            now: Moment {
                unix: 1_798_758_007,
                offset: 3600,
            },
            ..dial("clock-new-year", Weekday::Mon, Vec::new(), None)
        },
    ]
}

/// The bench's own colours, around the drawer's.
struct Bench {
    theme: Theme,
    desk: u32,
    sunken: u32,
    border: u32,
}

const DARK: Bench = Bench {
    theme: Theme::DARK,
    desk: 0x0b0a09,
    sunken: 0x0e0c0a,
    border: 0x2c2924,
};

const LIGHT: Bench = Bench {
    theme: Theme::LIGHT,
    desk: 0xd9d3c6,
    sunken: 0xede8de,
    border: 0xdbd6cc,
};

fn rgb(rgb: u32, alpha: f32) -> Paint {
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(Color::from(((alpha * 255.0) as u32) << 24 | rgb));
    paint
}

fn save(canvas_of: impl FnOnce(&Canvas), (w, h): (f32, f32), path: &Path) {
    let size = ((w * SCALE) as i32, (h * SCALE) as i32);
    let mut surface = surfaces::raster_n32_premul(size).expect("a surface");
    canvas_of(surface.canvas());
    let image = surface.image_snapshot();
    let png = image
        .encode(None, EncodedImageFormat::PNG, None)
        .expect("a png");
    std::fs::write(path, png.as_bytes()).expect("the preview written");
}

/// The rail, the dimmed desk, and the drawer with its foot by the icon.
fn screen(canvas: &Canvas, scene: &Scene, bench: &Bench, fonts: &Fonts) {
    let (w, h) = SCREEN;
    let theme = &bench.theme;
    let model = scene.model.as_ref();
    canvas.save();
    canvas.scale((SCALE, SCALE));
    let dim = if model.is_some() { DESK_DIM } else { 1.0 };
    canvas.draw_rect(Rect::from_wh(w, h), &rgb(0, 1.0));
    canvas.draw_rect(Rect::from_wh(w, h), &rgb(bench.desk, dim));
    canvas.draw_rect(Rect::from_wh(RAIL, h), &rgb(bench.sunken, 1.0));
    canvas.draw_rect(Rect::from_xywh(RAIL, 0.0, 1.0, h), &rgb(bench.border, 1.0));
    for i in 0..3 {
        let paint = match i {
            0 => rgb(theme.primary, 1.0),
            _ => rgb(theme.fg, 0.18),
        };
        canvas.draw_circle((RAIL / 2.0, 17.0 + 20.0 * i as f32), 3.0, &paint);
    }
    if let Some(rail) = &scene.rail {
        let (icon_w, icon_h) = match rail {
            Rail::Wifi(_) => icons::WIFI,
            Rail::Tailscale(_) => icons::TAILSCALE,
            Rail::Battery(_) => icons::BATTERY,
            Rail::Agents(_) => icons::AGENTS,
            Rail::Bluetooth(_) => icons::BLUETOOTH,
            Rail::Sound(_) => icons::SOUND,
            Rail::Displays(_) => icons::DISPLAYS,
        };
        // The battery's grid is taller than the others' 19 px of button.
        let lit_h = (icon_h + 6.0).max(19.0);
        let lit = Rect::from_xywh((RAIL - 22.0) / 2.0, h - 14.0 - lit_h, 22.0, lit_h);
        if model.is_some() {
            canvas.draw_rrect(RRect::new_rect_xy(lit, 3.0, 3.0), &rgb(theme.fg, 0.16));
        }
        canvas.save();
        canvas.translate((lit.center_x() - icon_w / 2.0, lit.center_y() - icon_h / 2.0));
        match rail {
            Rail::Wifi(icon) => icons::wifi(canvas, icon, &Ink::new(theme), Some(0.6)),
            Rail::Tailscale(icon) => icons::tailscale(canvas, icon, &Ink::new(theme), Some(0.6)),
            Rail::Battery(icon) => icons::battery(canvas, icon, &Ink::new(theme), None),
            Rail::Agents(icon) => icons::agents(canvas, icon, &Ink::new(theme)),
            Rail::Bluetooth(icon) => icons::bluetooth(canvas, icon, &Ink::new(theme)),
            Rail::Sound(icon) => icons::sound(canvas, icon, &Ink::new(theme)),
            Rail::Displays(icon) => icons::displays(canvas, icon, &Ink::new(theme)),
        }
        canvas.restore();
    }
    canvas.restore();

    let Some(model) = model else {
        return;
    };
    let mut shell = Shell::default();
    if let Some(now) = scene.now {
        shell.at(now);
    }
    for key in &scene.keys {
        shell.key(model, *key);
    }
    if let Some((row, level)) = scene.slide {
        shell.slide(model, row, level);
    }
    shell.tick(1.0);
    let layout = shell.layout(model, fonts, h - 2.0 * metrics::MARGIN);
    canvas.save();
    canvas.translate((
        (RAIL + metrics::MARGIN) * SCALE,
        (h - metrics::MARGIN - layout.height) * SCALE,
    ));
    drawer(canvas, &layout, fonts, theme, SCALE, shell.entering());
    canvas.restore();
}

/// The rail with the clock lit on its top magnet, its drawer hanging from it.
fn clock_screen(canvas: &Canvas, dial: &Dial, bench: &Bench, fonts: &Fonts) {
    let (w, h) = SCREEN;
    let theme = &bench.theme;
    let face = Face::at(dial.now, &dial.setup, dial.synced);
    canvas.save();
    canvas.scale((SCALE, SCALE));
    canvas.draw_rect(Rect::from_wh(w, h), &rgb(0, 1.0));
    canvas.draw_rect(Rect::from_wh(w, h), &rgb(bench.desk, DESK_DIM));
    canvas.draw_rect(Rect::from_wh(RAIL, h), &rgb(bench.sunken, 1.0));
    canvas.draw_rect(Rect::from_xywh(RAIL, 0.0, 1.0, h), &rgb(bench.border, 1.0));

    // Hours over minutes, each on a line of 20 px, the minutes fainter.
    let lit = Rect::from_xywh((RAIL - 26.0) / 2.0, metrics::MARGIN, 26.0, 40.0);
    canvas.draw_rrect(RRect::new_rect_xy(lit, 3.0, 3.0), &rgb(theme.fg, 0.16));
    let mut font = Font::from_typeface(&fonts.mono, 13.0);
    font.set_subpixel(true);
    let (_, sizes) = font.metrics();
    let baseline = (20.0 - (sizes.descent - sizes.ascent)) / 2.0 - sizes.ascent;
    let lines = [
        (&face.time[..2], rgb(theme.fg, 1.0)),
        (&face.time[3..], rgb(theme.fg_muted, 0.5)),
    ];
    for (i, (digits, paint)) in lines.iter().enumerate() {
        let x = lit.center_x() - font.measure_str(digits, None).0 / 2.0;
        let y = lit.top() + 20.0 * i as f32 + baseline;
        canvas.draw_str(digits, (x, y), &font, paint);
    }
    for i in 0..3 {
        let paint = match i {
            0 => rgb(theme.primary, 1.0),
            _ => rgb(theme.fg, 0.18),
        };
        let y = lit.bottom() + 12.0 + 8.0 + 3.0 + 20.0 * i as f32;
        canvas.draw_circle((RAIL / 2.0, y), 3.0, &paint);
    }
    canvas.restore();

    let mut clock = Clock::default();
    clock.tick(1.0);
    let layout = clock.layout(&face, fonts);
    canvas.save();
    canvas.translate(((RAIL + metrics::MARGIN) * SCALE, metrics::MARGIN * SCALE));
    sc_controls_skia::clock(canvas, &layout, fonts, theme, SCALE, clock.entering());
    canvas.restore();
}

/// Every state of each icon, as the specs' tables have them.
fn icon_sheet(canvas: &Canvas, bench: &Bench) {
    use sc_controls_wifi::State;
    let icon = |state, strength, online, status| Icon {
        state,
        strength,
        online,
        status,
    };
    let states = [
        (icon(State::Off, None, None, None), None),
        (icon(State::Searching, None, None, None), None),
        (icon(State::Connecting, None, None, None), Some(0.3)),
        (icon(State::Connecting, None, None, None), Some(0.6)),
        (icon(State::Connecting, None, None, None), None),
        (icon(State::Connected, Some(92), Some(true), None), None),
        (icon(State::Connected, Some(50), Some(true), None), None),
        (icon(State::Connected, Some(20), Some(true), None), None),
        (icon(State::Connected, Some(92), Some(false), None), None),
        (icon(State::Connected, Some(64), Some(false), None), None),
        (icon(State::Searching, None, None, Some(Tone::Failed)), None),
        (
            icon(State::Searching, None, None, Some(Tone::Attention)),
            None,
        ),
        (icon(State::Hotspot, None, None, None), None),
    ];
    canvas.scale((SCALE * 2.0, SCALE * 2.0));
    canvas.draw_rect(Rect::from_wh(1000.0, 186.0), &rgb(bench.theme.surface, 1.0));
    let ink = Ink::new(&bench.theme);
    let tile = |i: usize, row: usize| {
        let tile = Rect::from_xywh(6.0 + 32.0 * i as f32, 6.0 + 28.0 * row as f32, 26.0, 22.0);
        canvas.draw_rrect(RRect::new_rect_xy(tile, 3.0, 3.0), &rgb(bench.sunken, 1.0));
        tile
    };
    for (i, (icon, t)) in states.iter().enumerate() {
        let tile = tile(i, 0);
        canvas.save();
        canvas.translate((tile.left() + 5.5, tile.top() + 4.5));
        icons::wifi(canvas, icon, &ink, *t);
        canvas.restore();
    }

    let dots = |state, exit_node, status| ts::Icon {
        state,
        exit_node,
        status,
    };
    let states = [
        (dots(ts::State::Off, false, None), None),
        (dots(ts::State::Starting, false, None), Some(0.1)),
        (dots(ts::State::Starting, false, None), Some(0.5)),
        (dots(ts::State::Starting, false, None), None),
        (dots(ts::State::NeedsLogin, false, None), None),
        (dots(ts::State::Running, false, None), None),
        (dots(ts::State::Running, true, None), None),
        (dots(ts::State::Running, true, Some(Tone::Attention)), None),
        (dots(ts::State::Running, false, Some(Tone::Failed)), None),
    ];
    for (i, (icon, t)) in states.iter().enumerate() {
        let tile = tile(i, 1);
        canvas.save();
        canvas.translate((tile.left() + 6.5, tile.top() + 4.5));
        icons::tailscale(canvas, icon, &ink, *t);
        canvas.restore();
    }

    let grid = |percent, state, awake| bat::Icon {
        percent,
        state,
        awake,
    };
    let states = [
        (grid(64, bat::State::Discharging, false), None),
        (grid(22, bat::State::Discharging, false), None),
        (grid(6, bat::State::Discharging, false), None),
        (grid(64, bat::State::Charging, false), None),
        (grid(64, bat::State::Charging, false), Some(0.5)),
        (grid(100, bat::State::Plugged, false), None),
        (grid(100, bat::State::Discharging, false), None),
        (grid(64, bat::State::Discharging, true), None),
        (grid(64, bat::State::Charging, true), None),
        (grid(0, bat::State::Discharging, false), None),
    ];
    for (i, (icon, t)) in states.iter().enumerate() {
        let tile = tile(i, 2);
        canvas.save();
        canvas.translate((tile.left() + 6.5, tile.top() + 2.0));
        icons::battery(canvas, icon, &ink, *t);
        canvas.restore();
    }

    use sc_controls_model::Tone;
    let tips = [
        Some(Tone::Failed),
        Some(Tone::Attention),
        Some(Tone::Progress),
        None,
    ];
    for (i, status) in tips.into_iter().enumerate() {
        let tile = tile(i, 3);
        canvas.save();
        canvas.translate((tile.left() + 5.0, tile.top() + 2.5));
        icons::agents(canvas, &ag::Icon { status }, &ink);
        canvas.restore();
    }

    let runes = [
        (bt::State::Off, None),
        (bt::State::Idle, None),
        (bt::State::Connected, None),
        (bt::State::Idle, Some(Tone::Progress)),
        (bt::State::Connected, Some(Tone::Attention)),
        (bt::State::Idle, Some(Tone::Failed)),
        (bt::State::Off, Some(Tone::Failed)),
    ];
    for (i, (state, status)) in runes.into_iter().enumerate() {
        let tile = tile(i, 4);
        canvas.save();
        canvas.translate((tile.left() + 7.5, tile.top() + 3.5));
        icons::bluetooth(canvas, &bt::Icon { state, status }, &ink);
        canvas.restore();
    }

    let speaker = |volume, muted, status| snd::Icon {
        volume,
        muted,
        status,
    };
    let states = [
        speaker(0.7, false, None),
        speaker(0.3, false, None),
        speaker(0.0, false, None),
        speaker(0.6, true, None),
        speaker(1.2, false, Some(Tone::Attention)),
        speaker(0.6, false, Some(Tone::Failed)),
        speaker(0.0, true, None),
    ];
    for (i, icon) in states.iter().enumerate() {
        let tile = tile(i, 5);
        canvas.save();
        canvas.translate((tile.left() + 5.5, tile.top() + 4.5));
        icons::sound(canvas, icon, &ink);
        canvas.restore();
    }

    // The screens share the robot's row.
    let stands = [
        (false, None),
        (true, None),
        (true, Some(Tone::Attention)),
        (false, Some(Tone::Failed)),
    ];
    for (i, (external, status)) in stands.into_iter().enumerate() {
        let tile = tile(i + 5, 3);
        canvas.save();
        canvas.translate((tile.left() + 5.5, tile.top() + 4.0));
        icons::displays(canvas, &dsp::Icon { external, status }, &ink);
        canvas.restore();
    }
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or("target/preview".into());
    let dir = Path::new(&dir);
    std::fs::create_dir_all(dir).expect("the preview's directory");
    let fonts = Fonts::system();
    println!(
        "set in {}, {}",
        fonts.mono.family_name(),
        fonts.sans.family_name()
    );
    for (look, bench) in [("dark", &DARK), ("light", &LIGHT)] {
        for scene in scenes() {
            let path = dir.join(format!("{}-{look}.png", scene.name));
            save(
                |canvas| screen(canvas, &scene, bench, &fonts),
                SCREEN,
                &path,
            );
        }
        for dial in clock_scenes() {
            let path = dir.join(format!("{}-{look}.png", dial.name));
            save(
                |canvas| clock_screen(canvas, &dial, bench, &fonts),
                SCREEN,
                &path,
            );
        }
        let path = dir.join(format!("icons-{look}.png"));
        save(|canvas| icon_sheet(canvas, bench), (844.0, 348.0), &path);
    }
    println!("previews are in {}", dir.display());
}
