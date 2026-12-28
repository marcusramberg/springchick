#![forbid(unsafe_code)]

mod core;
mod door;
mod drawer;
mod screen;
mod server;
mod shared;
mod touch;

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use rustix::process::{set_dumpable_behavior, DumpableBehavior};
use rustix::time::{clock_gettime, ClockId};
use sc_fingerprint::verify;
use screen::Heard;
use shared::Shared;
use webxy_vault::flow::{Client, Do, Event, Flow, Now, Screen, Sensor};
use webxy_vault::{sync, wire};

const USAGE: &str = "\
webxy-vaultd: keeps a KeePassXC vault for webxy's passkeys

  webxy-vaultd --vault FILE.kdbx [--server HOST] [--core PROGRAM] [--pin]

  --vault    the vault to use
  --server   the machine whose webxy-proxy keeps a copy that your other devices
             share, as Rex knows it. With no vault here, this one starts as
             that copy
  --core     the program that opens it (default: webxy-vault-core beside this one)
  --pin      offer to set a PIN without a touchscreen too

springchick's drawer asks for the vault's password, the first time a site wants
a passkey in webxy. A fingerprint, a PIN or the password approves each use after
that.
";

const TICK: Duration = Duration::from_secs(1);
/// How long a screen asked to lock has to say that it did.
const DOUBT: Duration = Duration::from_secs(5);

enum Input {
    Came(UnixStream),
    Flow(Event),
    Screen(Heard),
    Sync(sync::Event),
    CoreEnded,
}

struct Args {
    vault: PathBuf,
    server: Option<String>,
    core: Option<PathBuf>,
    pin: bool,
}

fn args() -> Result<Args, String> {
    let (mut vault, mut core, mut server, mut pin) = (None, None, None, false);
    let mut given = std::env::args_os().skip(1);
    while let Some(name) = given.next() {
        let slot = match name.to_str() {
            Some("--vault") => &mut vault,
            Some("--core") => &mut core,
            Some("--server") => &mut server,
            Some("--pin") => {
                pin = true;
                continue;
            }
            Some("--help" | "-h") => return Err(String::new()),
            _ => return Err(format!("{} is not an option", name.to_string_lossy())),
        };
        let value = given.next().ok_or("an option is missing its value")?;
        *slot = Some(PathBuf::from(value));
    }
    let named = |server: PathBuf| match server.into_os_string().into_string() {
        Ok(name) if !name.is_empty() && !name.starts_with('-') => Ok(name),
        _ => Err("--server is not the name of a machine"),
    };
    Ok(Args {
        vault: vault.ok_or("--vault is missing")?,
        server: server.map(named).transpose()?,
        core,
        pin,
    })
}

struct Sensors {
    to: Sender<verify::Cmd>,
    back: Sender<Input>,
}

impl Sensors {
    fn new(back: Sender<Input>) -> Self {
        let events = back.clone();
        let (to, _) = verify::watch(move |event| {
            let (read, sensor) = match event {
                verify::Event::Ready(read) => (read, Sensor::Ready),
                verify::Event::Matched(read) => (read, Sensor::Matched),
                verify::Event::Missed(read) => (read, Sensor::Missed),
                verify::Event::Retry(read) => (read, Sensor::Unclear),
                verify::Event::Off(read) => (read, Sensor::Off),
            };
            let _ = events.send(Input::Flow(Event::Finger(read, sensor)));
        });
        Self { to, back }
    }

    fn read(&self, read: u32) {
        if self.to.send(verify::Cmd::Start(read)).is_err() {
            let off = Event::Finger(read, Sensor::Off);
            let _ = self.back.send(Input::Flow(off));
        }
    }

    fn stop(&self) {
        let _ = self.to.send(verify::Cmd::Stop);
    }
}

fn now() -> Now {
    let now = clock_gettime(ClockId::Boottime);
    Now::new(now.tv_sec as u64, now.tv_nsec as u32)
}

/// With a server the vault may be yet to come from it.
fn placed(vault: &Path, may_lack: bool) -> Result<PathBuf, String> {
    let fail = |e: std::io::Error| format!("{}: {e}", vault.display());
    match vault.canonicalize() {
        Err(why) if may_lack && why.kind() == std::io::ErrorKind::NotFound => {}
        found => return found.map_err(fail),
    }
    let name = vault.file_name().ok_or("--vault is not a file")?;
    let dir = vault.parent().filter(|dir| !dir.as_os_str().is_empty());
    let dir = dir.unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(fail)?;
    Ok(dir.canonicalize().map_err(fail)?.join(name))
}

fn serve(
    Args {
        vault,
        server,
        core,
        pin,
    }: Args,
) -> Result<(), String> {
    let agent = std::env::current_exe().map_err(|e| format!("/proc/self/exe: {e}"))?;
    let core = core.unwrap_or_else(|| agent.with_file_name("webxy-vault-core"));
    let vault = placed(&vault, server.is_some())?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("$XDG_RUNTIME_DIR is not set")?;
    let door = door::listen(&PathBuf::from(runtime))?;

    let (tx, rx) = mpsc::channel::<Input>();
    let back = tx.clone();
    let ask = core::start(&core, &vault, move |answer| {
        let _ = back.send(match answer {
            core::Said::Flow(answer) => Input::Flow(Event::Core(answer)),
            core::Said::Sync(event) => Input::Sync(event),
            core::Said::Ended => Input::CoreEnded,
        });
    })
    .map_err(|e| format!("{}: {e}", core.display()))?;

    let publisher = drawer::serve(agent.clone(), tx.clone())
        .map_err(|e| format!("the drawer's socket: {e}"))?;
    let mut shared = match server {
        None => None,
        Some(server) => {
            let here = webxy_state::dir();
            let files = server::Files::at(&here)?;
            let back = tx.clone();
            let jobs = server::start(server.clone(), here, files.clone(), move |event| {
                let _ = back.send(Input::Sync(event));
            });
            Some(Shared::new(server, vault, files, jobs))
        }
    };
    let mut asked = None;
    let mut showed = None;

    let (heard, hears) = mpsc::channel();
    screen::watch(heard);
    let back = tx.clone();
    thread::spawn(move || {
        for heard in hears {
            let _ = back.send(Input::Screen(heard));
        }
    });
    let back = tx.clone();
    thread::spawn(move || {
        for stream in door.incoming().flatten() {
            let _ = back.send(Input::Came(stream));
        }
    });

    let mut flow = Flow::default();
    flow.lock_after(sc_config::VaultLock::TenMinutes.after());
    let mut sensors = Sensors::new(tx.clone());
    let mut clients: HashMap<Client, UnixStream> = HashMap::new();
    let mut last: Client = 0;
    let mut doubt: Option<Now> = None;
    loop {
        let input = match rx.recv_timeout(TICK) {
            Ok(input) => Some(input),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        let now = now();
        let mut todo = Vec::new();
        let mut synced = None;
        if doubt.is_some_and(|until| now >= until) {
            doubt = None;
            todo.extend(flow.distrust_screen());
            todo.extend(flow.on(Event::Screen(Screen::Open), now));
        }
        match input {
            None => todo.extend(flow.on(Event::Tick, now)),
            Some(Input::Sync(event)) => synced = Some(event),
            Some(Input::CoreEnded) => {
                return Err(format!("{} ended", core.display()));
            }
            Some(Input::Came(stream)) => {
                match door::admit(&stream, &agent, &door::WEBXY).and_then(|()| {
                    let hears = stream.try_clone().map_err(|e| e.to_string())?;
                    last += 1;
                    Ok((last, hears))
                }) {
                    Ok((client, hears)) => {
                        clients.insert(client, stream);
                        let back = tx.clone();
                        thread::spawn(move || {
                            door::hear(hears, |said| {
                                let _ = back.send(Input::Flow(Event::Said(client, said)));
                            });
                            let _ = back.send(Input::Flow(Event::Gone(client)));
                        });
                    }
                    Err(why) => eprintln!("webxy-vaultd: turned away: {why}"),
                }
            }
            Some(Input::Screen(heard)) => {
                doubt = (heard == Heard::AskedToLock).then(|| now + DOUBT);
                let screen = match heard {
                    Heard::Locked(false) => Screen::Open,
                    Heard::Locked(true) | Heard::AskedToLock => Screen::Locked,
                    Heard::Lost => {
                        todo.extend(flow.distrust_screen());
                        Screen::Unknown
                    }
                };
                todo.extend(flow.on(Event::Screen(screen), now));
            }
            Some(Input::Flow(event)) => {
                match event {
                    Event::Gone(client) => {
                        clients.remove(&client);
                    }
                    Event::Said(..) => {
                        flow.offers_pin(pin || touch::has_touchscreen());
                        match sc_config::try_load() {
                            Ok(config) => flow.lock_after(config.vault_lock.after()),
                            Err(why) => eprintln!(
                                "webxy-vaultd: the config was not read, and the lock stays as it was: {why}"
                            ),
                        }
                    }
                    _ => {}
                }
                todo.extend(flow.on(event, now));
            }
        }
        let sees = flow.sees(now);
        if let Some(shared) = &mut shared {
            if shared.on(synced, sees, now, &ask) {
                todo.extend(flow.shut());
            }
        }
        // Before the drawer opens on it.
        let question = flow.question();
        if question != asked {
            publisher.publish(Some(&drawer::model(question.as_ref())));
            asked = question;
            showed = None;
        }
        if let (Some(shared), None) = (&shared, &asked) {
            let shown = shared.shown(flow.sees(now), now);
            if showed.as_ref() != Some(&shown) {
                publisher.publish(Some(&drawer::server(&shown)));
                showed = Some(shown);
            }
        }
        for one in todo {
            let op = match one {
                Do::Tell(client, told) => {
                    if let Some(stream) = clients.get_mut(&client) {
                        let _ = stream.write_all(wire::line(&told).as_bytes());
                    }
                    continue;
                }
                Do::OpenDrawer(id) => {
                    drawer::open(id, tx.clone());
                    continue;
                }
                Do::Read(read) => {
                    sensors.read(read);
                    continue;
                }
                Do::StopReading => {
                    sensors.stop();
                    continue;
                }
                Do::FreshSensor => {
                    sensors = Sensors::new(tx.clone());
                    continue;
                }
                Do::Unlock(password) => core::Op::Unlock(password),
                Do::CheckPin(pin) => core::Op::CheckPin(pin),
                Do::SetPin(pin) => core::Op::SetPin(pin),
                Do::Find(ask) => core::Op::Find(ask),
                Do::Finish(credential) => core::Op::Finish(credential),
                Do::Logins(origin) => core::Op::Logins(origin),
                Do::Login { origin, id } => core::Op::Login { origin, id },
                Do::Compare(login) => core::Op::Compare(login),
                Do::Save(login, id) => core::Op::Save(login, id),
                Do::Drop => core::Op::Drop,
                Do::Forget => core::Op::Forget,
            };
            let _ = ask.send(op);
        }
    }
}

fn main() -> ExitCode {
    let given = match args() {
        Ok(given) => given,
        Err(why) if why.is_empty() => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(why) => {
            eprintln!("webxy-vaultd: {why}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    // Passwords pass through here: no core dumps, and no reading this memory.
    if let Err(why) = set_dumpable_behavior(DumpableBehavior::NotDumpable) {
        eprintln!("webxy-vaultd: its memory cannot be shut to other programs: {why}");
        return ExitCode::FAILURE;
    }
    match serve(given) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("webxy-vaultd: {why}");
            ExitCode::FAILURE
        }
    }
}
