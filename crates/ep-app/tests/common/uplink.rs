//! Der Anschluss einer App ans Internet. Er lässt sich trennen und stören.

use std::{
    io,
    sync::{Arc, Mutex},
    time::Duration,
};

use ep_sync::client::{Direct, Line, Opening, Way};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, duplex, split},
    sync::watch,
    time::{Instant, sleep_until},
};

#[derive(Clone)]
pub struct Uplink {
    is_connected: Arc<watch::Sender<bool>>,
    seen: Arc<Mutex<Seen>>,
}

#[derive(Default)]
struct Seen {
    /// Alles, was hier zum Hauptserver ging.
    sent: Vec<u8>,
    /// So viele Bytes gehen noch durch, bevor der Anschluss ausfällt.
    left: Option<usize>,
    /// Verändert auf neuen Verbindungen jedes Byte nach dem ersten Kilobyte.
    spoils: bool,
    opened: usize,
    /// So viele Bytes schafft der Anschluss in einer Sekunde, für alle Verbindungen und
    /// beide Richtungen zusammen.
    speed: Option<u32>,
    /// Bis dahin ist er damit beschäftigt.
    busy_until: Option<Instant>,
}

impl Default for Uplink {
    fn default() -> Self {
        Self {
            is_connected: Arc::new(watch::Sender::new(true)),
            seen: Arc::default(),
        }
    }
}

impl Uplink {
    /// Trennt auch alle offenen Verbindungen.
    pub fn connect(&self, is_connected: bool) {
        self.is_connected.send_replace(is_connected);
    }

    pub fn is_connected(&self) -> bool {
        *self.is_connected.borrow()
    }

    pub fn fail_after(&self, bytes: usize) {
        self.seen.lock().unwrap().left = Some(bytes);
    }

    pub fn spoil_new_lines(&self, spoils: bool) {
        self.seen.lock().unwrap().spoils = spoils;
    }

    pub fn limit(&self, bytes_per_second: u32) {
        self.seen.lock().unwrap().speed = Some(bytes_per_second);
    }

    /// Wartet, bis der Anschluss `count` Bytes geschafft hat.
    async fn transmit(&self, count: usize) {
        let end = {
            let mut seen = self.seen.lock().unwrap();
            let Some(speed) = seen.speed else {
                return;
            };
            let start = seen.busy_until.unwrap_or_else(Instant::now);
            let time = Duration::from_secs(1) * u32::try_from(count).unwrap() / speed;
            let end = start.max(Instant::now()) + time;
            seen.busy_until = Some(end);
            end
        };
        sleep_until(end).await;
    }

    pub fn sent(&self) -> Vec<u8> {
        self.seen.lock().unwrap().sent.clone()
    }

    pub fn opened(&self) -> usize {
        self.seen.lock().unwrap().opened
    }

    fn pass(&self, bytes: &[u8]) {
        let mut seen = self.seen.lock().unwrap();
        seen.sent.extend_from_slice(bytes);
        let Some(left) = &mut seen.left else {
            return;
        };
        *left = left.saturating_sub(bytes.len());
        if *left == 0 {
            seen.left = None;
            drop(seen);
            self.connect(false);
        }
    }
}

impl Way for Uplink {
    fn open<'a>(&'a self, server: &'a str) -> Opening<'a> {
        Box::pin(async move {
            if !self.is_connected() {
                return Err(io::ErrorKind::NetworkUnreachable.into());
            }
            let line = Direct.open(server).await?;
            let spoils = {
                let mut seen = self.seen.lock().unwrap();
                seen.opened += 1;
                seen.spoils
            };
            let (near, far) = duplex(64 * 1024);
            tokio::spawn(self.clone().run(far, line, spoils));
            Ok(Box::new(near) as Box<dyn Line>)
        })
    }
}

impl Uplink {
    async fn run(self, device: impl Line, server: impl Line, spoils: bool) {
        let mut is_connected = self.is_connected.subscribe();
        let (mut from_device, mut to_device) = split(device);
        let (mut from_server, mut to_server) = split(server);
        let sending = async {
            let mut buffer = vec![0; 4096];
            let mut passed = 0;
            loop {
                let count = from_device.read(&mut buffer).await.unwrap_or(0);
                if count == 0 {
                    return;
                }
                let bytes = &mut buffer[..count];
                self.pass(bytes);
                self.transmit(bytes.len()).await;
                if spoils && passed > 1024 {
                    bytes.iter_mut().for_each(|byte| *byte ^= 1);
                }
                passed += count;
                // Erst hier zeigt sich, ob der Anschluss gerade ausgefallen ist.
                if !self.is_connected() || to_server.write_all(bytes).await.is_err() {
                    return;
                }
            }
        };
        let receiving = async {
            let mut buffer = vec![0; 4096];
            loop {
                let count = from_server.read(&mut buffer).await.unwrap_or(0);
                if count == 0 {
                    return;
                }
                self.transmit(count).await;
                if to_device.write_all(&buffer[..count]).await.is_err() {
                    return;
                }
            }
        };
        tokio::select! {
            () = sending => {}
            () = receiving => {}
            _ = is_connected.wait_for(|is_connected| !is_connected) => {}
        }
    }
}
