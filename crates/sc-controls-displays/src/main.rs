//! `org.springchick.displays`: the Displays tool as a service, one per user.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use sc_controls_displays::{watch, ID, SOCKET};

fn main() -> ExitCode {
    sc_controls_server::run(ID, SOCKET, |publisher| {
        watch(move |model| publisher.publish(Some(&model)))
    })
}
