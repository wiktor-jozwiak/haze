use katana_midi::{Cmd, Device, Event, Incoming, Link, Opened};
use std::time::Duration;

struct NoAmp;
impl Link for NoAmp {
    fn open(&mut self, _: Incoming) -> Result<Option<Opened>, String> {
        Ok(None)
    }
}

#[test]
fn no_amp_reports_not_found() {
    let (tx, rx) = std::sync::mpsc::channel();
    let dev = Device::spawn_with(Box::new(NoAmp), move |e| {
        let _ = tx.send(e);
    });
    dev.send(Cmd::Connect);
    let e = rx.recv_timeout(Duration::from_secs(2)).expect("an event");
    assert!(matches!(e, Event::Disconnected(ref m) if m == "No Katana found on USB"));
}
