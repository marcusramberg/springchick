//! `termxy dump`: prints a block's saved screen, as decoded here.

use std::error::Error;
use std::io::Write;

use libghostty_vt::Terminal;
use libghostty_vt::fmt::Formatter;
use libghostty_vt::kitty::graphics::PlacementIterator;
use sc_rex::term::{Item, Splitter};
use serde_json::json;

use crate::{rex, snapshot};

pub fn run(server: &str, block: &str, images: bool) -> Result<(), Box<dyn Error>> {
    let mut control = rex::control(server, None)?;
    let session = rex::find(&mut control, block)?
        .ok_or("no session holds this block")?
        .session;
    control.call("session.attach", json!({"session_id": session}))?;
    let mut data = rex::data(&mut control, server, &session, block)?;
    let mut splitter = Splitter::new(data.nonce());
    let mut saved = Vec::new();
    'stream: while let Some(chunk) = data.recv()? {
        for item in splitter.push(&chunk) {
            match item {
                Item::Snapshot(bytes) => saved.extend(bytes),
                Item::Message(_) | Item::Output(_) => break 'stream,
            }
        }
        if saved.len() > snapshot::MAX_BYTES {
            return Err(snapshot::Error::TooLarge.into());
        }
    }
    control.close();

    let terminal = snapshot::decode(&saved).map_err(|e| format!("snapshot: {e}"))?;
    let mut out = std::io::stdout().lock();
    if images {
        for line in placements(&terminal)? {
            writeln!(out, "{line}")?;
        }
    } else {
        out.write_all(&text(&terminal)?)?;
        writeln!(out)?;
    }
    Ok(())
}

pub fn text(terminal: &Terminal) -> Result<Vec<u8>, libghostty_vt::Error> {
    let mut formatter = Formatter::new(terminal)?;
    formatter.set_trim(true)?;
    Ok(formatter.format_alloc(None)?.to_vec())
}

fn placements(terminal: &Terminal) -> Result<Vec<String>, libghostty_vt::Error> {
    let graphics = terminal.kitty_graphics()?;
    let mut iterator = PlacementIterator::new()?;
    let mut placements = iterator.update(&graphics)?;
    let mut lines = Vec::new();
    while let Some(placement) = placements.next() {
        let id = placement.image_id()?;
        let Some(image) = graphics.image(id) else {
            continue;
        };
        lines.push(format!(
            "image {id}: {}x{} {:?}, {} bytes",
            image.width()?,
            image.height()?,
            image.format()?,
            image.data()?.map_or(0, <[u8]>::len),
        ));
    }
    Ok(lines)
}
