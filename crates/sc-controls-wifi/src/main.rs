//! `org.springchick.wifi`: the Wi-Fi tool as a service, one per user.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use sc_controls_wifi::{watch, ID, SOCKET};

fn main() -> ExitCode {
    sc_controls_server::run(ID, SOCKET, |publisher| {
        // It is NetworkManager's secret agent for as long as it runs, so it
        // stays up with no client attached.
        watch(move |model| publisher.publish(model.as_ref()))
    })
}
