//! `springchick mcp`: a Model Context Protocol server on stdio, one JSON-RPC
//! message per line. Its tools are [`COMMANDS`]; a call becomes the same wire
//! line the command line would send.

use std::io::{BufRead, Write};

use serde_json::{json, Map, Value};

use crate::commands::{self, Arg, Command, Kind, COMMANDS};
use crate::wire;

/// The revisions whose tools and content blocks are the ones used here.
const PROTOCOLS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "\
Drives a running springchick compositor. Coordinates are physical output \
pixels: `layers` prints the output's size as out=WxH. A tool answers when its \
command has finished, `ok` first, or `err` and why. After anything that \
animates, call `settle` before `screenshot`. `windows` and `workspaces` say \
what is open; `open`, `focus`, `go` and `run` do what the omnibar's rows do. \
Under a session lock the shell's gestures answer `ok locked` and do nothing.";

/// Sends one line, answers its reply.
pub type Send<'a> = &'a mut dyn FnMut(&str) -> Result<String, String>;

pub fn serve(version: &str) -> std::process::ExitCode {
    let stdin = std::io::stdin().lock();
    let stdout = std::io::stdout().lock();
    run(stdin, stdout, version, &mut wire::send);
    std::process::ExitCode::SUCCESS
}

/// Until `input` ends.
pub fn run(input: impl BufRead, mut output: impl Write, version: &str, send: Send) {
    for line in input.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => handle(&message, version, send),
            Err(e) => Some(error(Value::Null, -32700, &e.to_string())),
        };
        if let Some(reply) = reply {
            if writeln!(output, "{reply}")
                .and_then(|()| output.flush())
                .is_err()
            {
                break;
            }
        }
    }
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// `None` for a notification, which gets no answer.
fn handle(message: &Value, version: &str, send: Send) -> Option<Value> {
    let method = message.get("method")?.as_str()?;
    let id = message.get("id")?.clone();
    let params = message.get("params").unwrap_or(&Value::Null);
    let result = match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let protocol = asked
                .filter(|p| PROTOCOLS.contains(p))
                .unwrap_or(PROTOCOLS[0]);
            json!({
                "protocolVersion": protocol,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "springchick", "version": version },
                "instructions": INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": COMMANDS.iter().map(tool).collect::<Vec<_>>() }),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let Some(cmd) = commands::find(name) else {
                return Some(error(id, -32602, &format!("unknown tool {name}")));
            };
            let empty = Map::new();
            let args = params
                .get("arguments")
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            match call(cmd, args, send) {
                Ok(content) => json!({ "content": [content], "isError": false }),
                Err(why) => json!({
                    "content": [{ "type": "text", "text": why }],
                    "isError": true,
                }),
            }
        }
        _ => return Some(error(id, -32601, &format!("no method {method}"))),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn tool(cmd: &Command) -> Value {
    let mut properties = Map::new();
    for arg in cmd.args {
        let mut schema = Map::new();
        let kind = match arg.kind {
            Kind::Px | Kind::Float => "number",
            Kind::Int | Kind::Layout => "integer",
            Kind::Flag => "boolean",
            _ => "string",
        };
        schema.insert("type".into(), kind.into());
        let mut help = arg.help.to_string();
        match arg.kind {
            Kind::OneOf(names) => {
                schema.insert("enum".into(), json!(names));
            }
            Kind::Action => {
                let names: Vec<_> = sc_config::ACTIONS.iter().map(|a| a.name).collect();
                schema.insert("enum".into(), json!(names));
            }
            Kind::Hint(names) => help = format!("{help}. Such as {}", names.join(", ")),
            _ => {}
        }
        if !help.is_empty() {
            schema.insert("description".into(), help.into());
        }
        properties.insert(arg.key(), schema.into());
    }
    let required: Vec<String> = cmd
        .args
        .iter()
        .filter(|a| a.required)
        .map(Arg::key)
        .collect();
    let description = match cmd.name {
        "screenshot" => {
            "Capture the next frame and return it as an image. With a path, \
                         write the PNG there instead"
        }
        _ => cmd.help,
    };
    json!({
        "name": cmd.name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
    })
}

/// The wire line a call stands for.
fn line(cmd: &Command, args: &Map<String, Value>) -> Result<String, String> {
    if let Some(stray) = args
        .keys()
        .find(|k| cmd.args.iter().all(|a| a.key() != **k))
    {
        return Err(format!("{}: no argument {stray}", cmd.name));
    }
    let mut line = vec![cmd.name.to_string()];
    for arg in cmd.args {
        let value = match args.get(&arg.key()) {
            None | Some(Value::Null) | Some(Value::Bool(false)) if arg.kind == Kind::Flag => {
                continue
            }
            Some(Value::Bool(true)) if arg.kind == Kind::Flag => {
                line.push(arg.name.to_string());
                continue;
            }
            None | Some(Value::Null) if arg.required => {
                return Err(format!("{}: missing {}", cmd.name, arg.key()))
            }
            None | Some(Value::Null) => continue,
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            Some(_) => return Err(format!("{}: {} is the wrong type", cmd.name, arg.key())),
        };
        line.push(commands::token(arg, &value)?);
    }
    Ok(line.join(" "))
}

/// One content block, or the error to show the model.
fn call(cmd: &Command, args: &Map<String, Value>, send: Send) -> Result<Value, String> {
    // An agent wants to see the frame, not have it on the clipboard.
    let mut args = args.clone();
    let mut shot = None;
    if cmd.name == "screenshot" && args.get("path").is_none_or(Value::is_null) {
        let path = shot_path(std::env::var_os("XDG_RUNTIME_DIR"))?;
        args.insert("path".into(), path.to_string_lossy().into());
        shot = Some(path);
    }
    let reply = send(&line(cmd, &args)?)?;
    if !wire::is_ok(&reply) {
        return Err(wire::lines(&reply));
    }
    match shot {
        None => Ok(json!({ "type": "text", "text": wire::lines(&reply) })),
        Some(path) => {
            let png = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let _ = std::fs::remove_file(&path);
            Ok(json!({ "type": "image", "data": base64(&png), "mimeType": "image/png" }))
        }
    }
}

/// In the runtime directory, which only this user and so the compositor can
/// write. Not `/tmp`: the compositor would follow a link left under the name.
fn shot_path(runtime_dir: Option<std::ffi::OsString>) -> Result<std::path::PathBuf, String> {
    let dir = runtime_dir
        .filter(|dir| !dir.is_empty())
        .ok_or("screenshot: XDG_RUNTIME_DIR is not set, so it needs a path")?;
    let name = format!("springchick-mcp-{}.png", std::process::id());
    Ok(std::path::PathBuf::from(dir).join(name))
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | (b as u32) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each reply, and each line that went to the compositor.
    fn talk(requests: &[Value]) -> (Vec<Value>, Vec<String>) {
        let input: String = requests.iter().map(|r| format!("{r}\n")).collect();
        let mut output = Vec::new();
        let mut sent = Vec::new();
        let mut send = |line: &str| {
            sent.push(line.to_string());
            match line {
                "quit" => Err("cannot connect".to_string()),
                "focus 9" => Ok("err unknown window 9".to_string()),
                "windows" => Ok("ok *1 1 foot foot | 2 2 maps Maps".to_string()),
                _ => Ok("ok".to_string()),
            }
        };
        run(input.as_bytes(), &mut output, "1.2.3", &mut send);
        let replies = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        (replies, sent)
    }

    fn call(name: &str, arguments: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": name, "arguments": arguments } })
    }

    fn text(reply: &Value) -> (&str, bool) {
        let result = &reply["result"];
        (
            result["content"][0]["text"].as_str().unwrap(),
            result["isError"].as_bool().unwrap(),
        )
    }

    #[test]
    fn it_introduces_itself_and_lists_every_command() {
        let (replies, sent) = talk(&[
            json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize",
                    "params": { "protocolVersion": "2024-11-05" } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "resources/list" }),
        ]);
        // The notification got no answer.
        assert_eq!(replies.len(), 3);
        assert_eq!(replies[0]["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(replies[0]["result"]["serverInfo"]["version"], "1.2.3");
        let tools = replies[1]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), COMMANDS.len());
        let tap = tools.iter().find(|t| t["name"] == "tap").unwrap();
        assert_eq!(tap["inputSchema"]["required"], json!(["x", "y"]));
        assert_eq!(tap["inputSchema"]["properties"]["x"]["type"], "number");
        assert_eq!(replies[2]["error"]["code"], -32601);
        assert!(sent.is_empty());
    }

    #[test]
    fn an_unknown_protocol_gets_the_newest_one() {
        let (replies, _) = talk(&[json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize",
                    "params": { "protocolVersion": "1999-01-01" } })]);
        assert_eq!(replies[0]["result"]["protocolVersion"], PROTOCOLS[0]);
    }

    #[test]
    fn a_call_sends_the_commands_line() {
        let (replies, sent) = talk(&[
            call("tap", json!({ "x": 10, "y": 20.5 })),
            call("open", json!({ "app": "org.gnome.Maps", "new": true })),
            call("go", json!({ "workspace": "mail and chat" })),
            call("settle", json!({})),
            call("windows", json!({})),
        ]);
        assert_eq!(
            sent,
            [
                "tap 10 20.5",
                "open org.gnome.Maps new",
                "go mail and chat",
                "settle",
                "windows"
            ]
        );
        assert_eq!(text(&replies[0]), ("ok", false));
        assert_eq!(
            text(&replies[4]),
            ("ok *1 1 foot foot\n2 2 maps Maps", false)
        );
    }

    #[test]
    fn what_goes_wrong_is_told_to_the_model() {
        let (replies, sent) = talk(&[
            call("tap", json!({ "x": 10 })),
            call("tap", json!({ "x": 10, "y": 20, "z": 30 })),
            call("run", json!({ "action": "nonsense" })),
            call("go", json!({ "workspace": "a\nquit" })),
            call("focus", json!({ "window": 9 })),
            call("quit", json!({})),
            call("fly", json!({})),
        ]);
        assert_eq!(sent, ["focus 9", "quit"]);
        assert_eq!(text(&replies[0]), ("tap: missing y", true));
        assert_eq!(text(&replies[1]), ("tap: no argument z", true));
        assert!(text(&replies[2]).1);
        assert!(text(&replies[3]).1);
        assert_eq!(text(&replies[4]), ("err unknown window 9", true));
        assert_eq!(text(&replies[5]), ("cannot connect", true));
        assert_eq!(replies[6]["error"]["code"], -32602);
    }

    #[test]
    fn a_screenshot_with_no_path_goes_through_a_file() {
        let (replies, sent) = talk(&[
            call("screenshot", json!({})),
            call("screenshot", json!({ "path": null })),
            call("screenshot", json!({ "path": "/tmp/a.png" })),
        ]);
        // The fake compositor wrote nothing, so the first two fail either way.
        assert!(text(&replies[0]).1 && text(&replies[1]).1);
        assert_eq!(text(&replies[2]), ("ok", false));
        match std::env::var_os("XDG_RUNTIME_DIR") {
            Some(_) => {
                assert!(sent[0].starts_with("screenshot /"), "{sent:?}");
                assert_eq!(sent[..2], [sent[0].clone(), sent[0].clone()]);
            }
            None => assert_eq!(sent.len(), 1),
        }
        assert_eq!(sent.last().unwrap(), "screenshot /tmp/a.png");
    }

    #[test]
    fn a_screenshot_is_only_left_in_the_runtime_directory() {
        let path = shot_path(Some("/run/user/1000".into())).unwrap();
        assert!(path.starts_with("/run/user/1000"));
        assert!(shot_path(None).is_err());
        assert!(shot_path(Some("".into())).is_err());
    }

    #[test]
    fn base64_pads() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
