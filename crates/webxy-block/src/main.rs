#![forbid(unsafe_code)]

mod page;
mod protocol;
mod proxy;
mod store;

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use page::{Page, Refusal};
use protocol::Incoming;
use proxy::Settings;
use store::Store;

const LOG_ENV: &str = "WEBXY_BLOCK_LOG";
const LOG_MOST: usize = 2000;

struct Out {
    inner: Mutex<(File, Option<File>)>,
}

impl Out {
    fn log(log: &mut Option<File>, way: &str, line: &str) {
        if let Some(file) = log {
            let mut end = line.len().min(LOG_MOST);
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            let more = if end < line.len() { " ..." } else { "" };
            let _ = writeln!(
                file,
                "[{}] {way} {}{more}",
                std::process::id(),
                &line[..end]
            );
        }
    }

    fn received(&self, line: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::log(&mut inner.1, "RECV", line);
    }

    fn write(&self, message: &Value, secret: bool) {
        let mut line = message.to_string();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if secret {
            let id = &message["id"];
            Self::log(
                &mut inner.1,
                "SEND",
                &format!("(the answer to {id}, which holds the token)"),
            );
        } else {
            Self::log(&mut inner.1, "SEND", &line);
        }
        line.push('\n');
        let _ = inner.0.write_all(line.as_bytes());
    }

    fn send(&self, message: &Value) {
        self.write(message, false);
    }

    fn answer(&self, id: &Value, answer: Result<Value, Refusal>) {
        match answer {
            Ok(result) => self.send(&protocol::reply(id, result)),
            Err(refusal) => self.send(&protocol::refuse(id, &refusal)),
        }
    }
}

struct Held {
    page: Page,
    seq: u64,
}

struct Plugin {
    out: Arc<Out>,
    blocks: HashMap<String, Held>,
    store: Store,
    settings: Arc<Settings>,
    /// One at a time reaches the proxy, so two windows opening together do
    /// not start two.
    reaching: Arc<Mutex<()>>,
}

impl Plugin {
    fn keep(&self, block: &str, page: &Page) {
        if let Err(err) = self.store.write(block, page) {
            eprintln!("webxy-block: {block} is not written down: {err}");
        }
    }

    fn hold(&mut self, block: String, page: Page) {
        self.keep(&block, &page);
        self.blocks.insert(block, Held { page, seq: 0 });
    }

    /// Reaching the proxy may take seconds, so it has a thread of its own:
    /// acks and pings are not held up.
    fn proxy(&self, id: Value) {
        let Some(log_dir) = self.store.dir().map(|dir| dir.to_owned()) else {
            let nowhere = Refusal::internal("the server gave no state folder for the proxy's log");
            return self.out.answer(&id, Err(nowhere));
        };
        let (out, settings, reaching) = (
            Arc::clone(&self.out),
            Arc::clone(&self.settings),
            Arc::clone(&self.reaching),
        );
        std::thread::spawn(move || {
            let reached = {
                let _one = reaching.lock().unwrap_or_else(|e| e.into_inner());
                proxy::reach(&settings, &log_dir)
            };
            match reached {
                Ok(reach) => {
                    let result = json!({
                        "address": reach.address,
                        "token": reach.token,
                        "pin": reach.pin,
                        "ca_pem": reach.ca_pem,
                        "profile": reach.profile,
                    });
                    out.write(&protocol::reply(&id, result), true);
                }
                Err(why) => out.answer(&id, Err(Refusal::internal(why))),
            }
        });
    }

    fn call(&mut self, id: Value, block: &str, method: &str, args: &Value) {
        let Some(held) = self.blocks.get_mut(block) else {
            let gone = Refusal::not_found(format!("this plugin holds no block {block}"));
            return self.out.answer(&id, Err(gone));
        };
        if method == "proxy" {
            return self.proxy(id);
        }
        match held.page.call(method, args) {
            Ok(outcome) => {
                let events: Vec<Value> = outcome
                    .events
                    .iter()
                    .map(|event| {
                        held.seq += 1;
                        protocol::event(block, held.seq, event.name(), event.payload())
                    })
                    .collect();
                if outcome.changed {
                    let page = held.page.clone();
                    self.keep(block, &page);
                }
                self.out.answer(&id, Ok(outcome.result));
                for event in &events {
                    self.out.send(event);
                }
            }
            Err(refusal) => self.out.answer(&id, Err(refusal)),
        }
    }

    fn handle(&mut self, incoming: Incoming) -> bool {
        match incoming {
            Incoming::Hello {
                api_revision,
                state_dir,
                settings,
            } => {
                match Settings::from(settings.as_ref()) {
                    Ok(settings) => self.settings = Arc::new(settings),
                    Err(why) => {
                        self.out.send(&protocol::bye(Some(&why)));
                        return false;
                    }
                }
                if let Some(dir) = state_dir {
                    if let Err(err) = std::fs::create_dir_all(&dir) {
                        eprintln!("webxy-block: {}: {err}", dir.display());
                    }
                    self.store = Store::at(dir);
                }
                self.out.send(&protocol::welcome(api_revision));
            }
            Incoming::Ping { id } => self.out.answer(&id, Ok(json!({}))),
            Incoming::Event { block, seq } => self.out.send(&protocol::ack(&block, &seq)),
            Incoming::Create {
                id,
                block,
                creator,
                flavor,
                options,
            } => {
                let made = if creator != protocol::CREATOR || flavor != protocol::FLAVOR {
                    Err(Refusal::bad(format!(
                        "this plugin makes {}.{} only, not {creator}.{flavor}",
                        protocol::CREATOR,
                        protocol::FLAVOR
                    )))
                } else {
                    Page::create(&options)
                };
                let answer = made.map(|page| {
                    self.hold(block, page);
                    json!({})
                });
                self.out.answer(&id, answer);
            }
            Incoming::Restore {
                id,
                block,
                options,
                dir,
            } => {
                let snapshot = dir.as_deref().and_then(store::read_snapshot);
                let written = self.store.read(&block);
                self.hold(block, page::restored(snapshot, written, &options));
                self.out.answer(&id, Ok(json!({})));
            }
            Incoming::Snapshot { id, block, dir } => {
                let answer = match (self.blocks.get(&block), dir) {
                    (None, _) => Err(Refusal::not_found(format!(
                        "this plugin holds no block {block}"
                    ))),
                    (Some(_), None) => Ok(json!({})),
                    (Some(held), Some(dir)) => store::write_snapshot(&dir, &held.page)
                        .map(|()| json!({}))
                        .map_err(|err| {
                            Refusal::internal(format!(
                                "writing the page into {}: {err}",
                                dir.display()
                            ))
                        }),
                };
                self.out.answer(&id, answer);
            }
            Incoming::Close { id, block } => {
                self.blocks.remove(&block);
                self.store.remove(&block);
                self.out.answer(&id, Ok(json!({})));
            }
            Incoming::Call {
                id,
                block,
                method,
                args,
            } => self.call(id, &block, &method, &args),
            Incoming::Ack | Incoming::Stopping => {}
            Incoming::Shutdown => {
                self.out.send(&protocol::bye(None));
                return false;
            }
            Incoming::Unknown { kind, id: Some(id) } => {
                let unknown = Refusal::bad(format!("webxy-block does not know the request {kind}"));
                self.out.answer(&id, Err(unknown));
            }
            Incoming::Unknown { id: None, .. } => {}
        }
        true
    }
}

fn pipes() -> Result<(File, File), String> {
    let named = std::env::var("REX_PLUGIN_PIPES").map_err(|_| {
        "webxy-block is a Rex block plugin: a Rex server starts it, from\n  \
         rex.plugin { name = \"web\", command = { \"/path/to/webxy-block\" } }\n\
         in its init.lua (REX_PLUGIN_PIPES is not set)"
            .to_owned()
    })?;
    let numbers = named
        .split_once(',')
        .and_then(|(read, write)| Some((read.parse::<u32>().ok()?, write.parse::<u32>().ok()?)));
    let Some((read, write)) = numbers else {
        return Err(format!("REX_PLUGIN_PIPES is {named}, not <read>,<write>"));
    };
    // Opened again by name: taking a descriptor by its number is unsafe code.
    let read = format!("/proc/self/fd/{read}");
    let write = format!("/proc/self/fd/{write}");
    let input = File::open(&read).map_err(|e| format!("{read}: {e}"))?;
    let output = OpenOptions::new()
        .write(true)
        .open(&write)
        .map_err(|e| format!("{write}: {e}"))?;
    Ok((input, output))
}

fn main() -> ExitCode {
    let (input, output) = match pipes() {
        Ok(pipes) => pipes,
        Err(why) => {
            eprintln!("{why}");
            return ExitCode::from(2);
        }
    };
    let log = std::env::var_os(LOG_ENV).and_then(|path| {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)
            .ok()
    });
    let mut plugin = Plugin {
        out: Arc::new(Out {
            inner: Mutex::new((output, log)),
        }),
        blocks: HashMap::new(),
        store: Store::default(),
        settings: Arc::new(Settings::default()),
        reaching: Arc::new(Mutex::new(())),
    };
    for line in BufReader::new(input).split(b'\n') {
        let Ok(line) = line else { break };
        let line = String::from_utf8_lossy(&line);
        plugin.out.received(&line);
        let Some(incoming) = protocol::parse(&line) else {
            continue;
        };
        if !plugin.handle(incoming) {
            break;
        }
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    const BLOCK: &str = "block:1";

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("webxy-block-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn out(dir: &Path) -> Out {
        let sent = File::create(dir.join("sent")).unwrap();
        let log = File::create(dir.join("log")).unwrap();
        Out {
            inner: Mutex::new((sent, Some(log))),
        }
    }

    #[test]
    fn an_answer_that_holds_the_token_is_sent_and_not_logged() {
        let dir = folder("secret");
        let out = out(&dir);
        let answer = protocol::reply(&json!(4), json!({"token": "abcdef"}));
        out.write(&answer, true);
        let sent = std::fs::read_to_string(dir.join("sent")).unwrap();
        assert_eq!(sent, format!("{answer}\n"));
        let log = std::fs::read_to_string(dir.join("log")).unwrap();
        assert!(log.contains("the answer to 4"), "{log}");
        assert!(!log.contains("abcdef"), "{log}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_block_s_events_follow_the_answer_and_are_numbered_from_one() {
        let dir = folder("events");
        let mut plugin = Plugin {
            out: Arc::new(out(&dir)),
            blocks: HashMap::new(),
            store: Store::default(),
            settings: Arc::new(Settings::default()),
            reaching: Arc::new(Mutex::new(())),
        };
        plugin.hold(BLOCK.to_owned(), Page::create(&json!({})).unwrap());
        for id in [1, 2] {
            plugin.call(json!(id), BLOCK, "navigate", &json!({"url": "https://a/"}));
        }
        let sent = std::fs::read_to_string(dir.join("sent")).unwrap();
        let sent: Vec<(String, u64)> = sent
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .map(|line| {
                let kind = line["type"].as_str().unwrap().to_owned();
                let number = line.get("seq").unwrap_or(&line["id"]);
                (kind, number.as_u64().unwrap())
            })
            .collect();
        let said = |kind: &str, number| (kind.to_owned(), number);
        assert_eq!(
            sent,
            [
                said("reply", 1),
                said("block.action", 1),
                said("block.action", 2),
                said("reply", 2),
                said("block.action", 3),
                said("block.action", 4),
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
