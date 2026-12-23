use std::io::Write;

pub fn write(mut to: impl Write, words: &str) {
    let _ = to.write_all(format!("{words}\n").as_bytes());
}

macro_rules! note {
    ($($words:tt)*) => {
        $crate::notes::write(std::io::stderr(), &format!($($words)*))
    };
}
pub(crate) use note;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;

    #[test]
    fn a_line_no_one_reads_is_lost_and_nothing_else_is() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        write(&ours, "webxy: heard");
        let mut heard = [0; 13];
        theirs.read_exact(&mut heard).unwrap();
        assert_eq!(&heard, b"webxy: heard\n");

        // Not only dropped: a child another test is starting may have a copy
        // for a moment.
        theirs.shutdown(Shutdown::Both).unwrap();
        assert!((&ours).write_all(b"x").is_err());
        write(&ours, "webxy: not heard");
    }
}
