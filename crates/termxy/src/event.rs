//! What the blocks' and servers' threads tell the main one.

use std::sync::Arc;

use libghostty_vt::mouse::Shape;
use sc_rex::transfer::{Item, Takes};
use serde_json::Value;

use crate::frame::{Frame, Pixels};
use crate::hints::Shown;
use crate::notices::About;
use crate::server::Route;

pub enum Event {
    Frame {
        block: String,
        frame: Box<Frame>,
    },
    /// Pixels a frame's placements show, sent once for each version of them.
    Image {
        block: String,
        pixels: Arc<Pixels>,
    },
    Title {
        block: String,
        title: String,
    },
    /// The program set the clipboard, or a selection was made.
    Copy {
        text: String,
        to: Clipboard,
    },
    Notify {
        block: String,
        title: String,
        body: String,
    },
    Shape {
        block: String,
        shape: Shape,
    },
    /// What was found on the screen, which stands still until it is told
    /// [`HintsDone`](crate::term::Command::HintsDone).
    Hints {
        block: String,
        shown: Shown,
    },
    /// Open a link that was clicked.
    Open {
        block: String,
        uri: String,
    },
    /// The server of this block answers, or no longer does.
    Link {
        block: String,
        up: bool,
    },
    Closed {
        block: String,
        why: Why,
    },
    /// A program asks this client for something: `client_perform_requested`.
    Asked {
        route: Route,
        request: Value,
    },
    /// What the clipboard held, for a block it is pasted in.
    Pasted {
        block: String,
        text: String,
    },
    Takes {
        block: String,
        takes: Takes,
    },
    /// What the press with this serial would drag. An error is for the person.
    Lifted {
        serial: u32,
        items: Result<Vec<Item>, String>,
    },
    /// Why a drag or a drop came to nothing, for the person.
    Undropped {
        block: String,
        why: String,
    },
    /// Someone pressed a notification, which `token` lets the compositor know.
    Pressed {
        about: About,
        token: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clipboard {
    Standard,
    Primary,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Why {
    Exited(i64),
    Gone,
    /// The compositor asked the window to close.
    Asked,
    Snapshot(String),
}
