//! `org.springchick.agents`: the Agents tool as a service, one per user.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use sc_controls_agents::{Handle, ID, SOCKET};
use sc_controls_model::{SecretString, Session};
use sc_controls_server::{Server, Tool};

/// Its one verb, going to an agent's terminal, is the shell's.
struct Agents(Handle);

impl Tool for Agents {
    fn act(&self, _row: Option<&str>, _verb: &str) {}

    fn answer(&self, _row: &str, _text: SecretString) {}

    fn cancel(&self, _row: &str) {}

    fn sessions(&self, sessions: Option<Vec<Session>>) {
        self.0.sessions(sessions);
    }
}

fn main() -> ExitCode {
    let served = Server::listen(ID, SOCKET).and_then(|server| {
        let publisher = server.publisher();
        let tool = sc_controls_agents::watch(move |model| publisher.publish(Some(&model)));
        server.serve(Agents(tool))
    });
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{ID}: {e}");
            ExitCode::FAILURE
        }
    }
}
