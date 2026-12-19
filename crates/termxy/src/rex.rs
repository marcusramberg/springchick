//! Finding and opening blocks on a Rex server.

use std::time::Duration;

use sc_rex::{Control, Data, Error, Link};

pub const NAME: &str = "termxy";
pub const HANDSHAKE: Duration = Duration::from_secs(5);

pub fn control(server: &str, token: Option<&str>) -> Result<Control<Link>, Error> {
    let link = sc_rex::connect(server).map_err(Error::Io)?;
    link.set_timeout(Some(HANDSHAKE)).map_err(Error::Io)?;
    Control::open(link, NAME, token)
}

pub fn data(
    control: &mut Control<Link>,
    server: &str,
    session: &str,
    block: &str,
) -> Result<Data<Link>, Error> {
    let link = sc_rex::connect(server).map_err(Error::Io)?;
    link.set_timeout(Some(HANDSHAKE)).map_err(Error::Io)?;
    control.terminal(link, session, block)
}
