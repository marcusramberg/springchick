//! `org.springchick.bluetooth`: the Bluetooth tool as a service, one per
//! user. systemd starts it the first time something connects to its socket;
//! everything that shows or drives it after that is a client.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use sc_controls_bluetooth::{Handle, ID, SOCKET};
use sc_controls_model::SecretString;
use sc_controls_server::{Server, Tool};

/// The running tool, as its clients' calls reach it.
struct Bluetooth(Handle);

impl Tool for Bluetooth {
    fn act(&self, row: Option<&str>, verb: &str) {
        self.0.act(row, verb);
    }

    fn answer(&self, row: &str, text: SecretString) {
        self.0.answer(row, text);
    }

    fn cancel(&self, row: &str) {
        self.0.cancel(row);
    }

    fn visible(&self, open: bool) {
        self.0.visible(open);
    }
}

fn main() -> ExitCode {
    let served = Server::listen(ID, SOCKET).and_then(|server| {
        let publisher = server.publisher();
        // It is BlueZ's pairing agent for as long as it runs, so it stays up
        // with no client attached.
        let tool = sc_controls_bluetooth::watch(move |model| publisher.publish(Some(&model)));
        server.serve(Bluetooth(tool))
    });
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{ID}: {e}");
            ExitCode::FAILURE
        }
    }
}
