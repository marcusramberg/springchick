//! `org.springchick.sound`: the Sound tool as a service, one per user.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use sc_controls_sound::{watch, ID, SOCKET};

fn main() -> ExitCode {
    sc_controls_server::run(ID, SOCKET, |publisher| {
        watch(move |model| publisher.publish(Some(&model)))
    })
}
