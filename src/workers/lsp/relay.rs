//! A server that is inside another program and is spoken to by its port: a
//! process of ours stands between, and so is started, ended and read as any
//! server is.

use std::io::{copy, stdin, stdout, Read, Write};
use std::net::{Shutdown, TcpStream};

/// What Murci is started with to be that process, before the address.
pub const RELAY: &str = "--relay";

/// Pass on what is said each way until either side is done. The code to exit with.
pub fn relay(address: &str) -> i32 {
    match pass_on(address) {
        Ok(()) => 0,
        Err(why) => {
            eprintln!("nothing answers at {address}: {why}");
            1
        }
    }
}

fn pass_on(address: &str) -> std::io::Result<()> {
    between(address, stdin(), Unbuffered(stdout()))
}

fn between(address: &str, mut asked: impl Read + Send + 'static, mut said: impl Write) -> std::io::Result<()> {
    let mut from = TcpStream::connect(address)?;
    let mut to = from.try_clone()?;
    std::thread::Builder::new().name("relay".into()).spawn(move || {
        if let Err(why) = copy(&mut asked, &mut to).and_then(|_| to.shutdown(Shutdown::Write)) {
            eprintln!("{why}");
        }
    })?;
    copy(&mut from, &mut said)?;
    Ok(())
}

/// Written out as it comes: what is waited for never ends in a line.
struct Unbuffered<W>(W);

impl<W: Write> Write for Unbuffered<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let written = self.0.write(bytes)?;
        self.0.flush()?;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_hear_each_other() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = server.local_addr().expect("an address").to_string();
        let answering = std::thread::spawn(move || -> std::io::Result<String> {
            let (mut client, _) = server.accept()?;
            let mut asked = String::new();
            client.read_to_string(&mut asked)?;
            client.write_all(b"answer")?;
            Ok(asked)
        });
        let mut said = Vec::new();
        between(&address, &b"question"[..], &mut said).expect("it passes on");
        assert_eq!((answering.join().expect("it ends").expect("it is asked"), said), ("question".into(), b"answer".to_vec()));
        // And nobody there is said, not waited for.
        assert!(between(&address, &b""[..], Vec::new()).is_err());
    }
}
