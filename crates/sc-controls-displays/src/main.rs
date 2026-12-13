//! `org.springchick.displays`: the Displays tool as a service, one per
//! user. systemd starts it the first time something connects to its
//! socket; everything that shows or drives it after that is a client.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use sc_controls_displays::{Handle, ID, SOCKET};
use sc_controls_model::SecretString;
use sc_controls_server::{Server, Tool};

/// The running tool, as its clients' calls reach it.
struct Displays(Handle);

impl Tool for Displays {
    fn act(&self, row: Option<&str>, verb: &str) {
        self.0.act(row, verb);
    }

    /// It asks nothing that is typed.
    fn answer(&self, _row: &str, _text: SecretString) {}

    fn cancel(&self, row: &str) {
        self.0.cancel(row);
    }

    fn set(&self, row: &str, level: f32) {
        self.0.set(row, level);
    }

    fn visible(&self, open: bool) {
        self.0.visible(open);
    }
}

fn main() -> ExitCode {
    let served = Server::listen(ID, SOCKET).and_then(|server| {
        let publisher = server.publisher();
        let tool = sc_controls_displays::watch(move |model| publisher.publish(Some(&model)));
        server.serve(Displays(tool))
    });
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{ID}: {e}");
            ExitCode::FAILURE
        }
    }
}
