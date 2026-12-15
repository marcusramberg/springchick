//! `org.springchick.battery`: the Battery tool as a service, one per user.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use sc_controls_battery::{watch, ID, SOCKET};

fn main() -> ExitCode {
    sc_controls_server::run(ID, SOCKET, |publisher| {
        // It holds logind's inhibitor for as long as it keeps the computer
        // awake, so it stays up with no client attached.
        watch(move |model| publisher.publish(Some(&model)))
    })
}
