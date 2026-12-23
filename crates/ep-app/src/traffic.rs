//! Dateien und Abgleich teilen sich den Anschluss einer Brücke. Der Abgleich geht vor.

use std::{
    pin::Pin,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll, ready},
    time::Duration,
};

use ep_sync::client::Line;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf, split},
    time::{Instant, sleep, timeout},
};

/// So lange muss der Abgleich still sein, bevor es mit Dateien weitergeht. Das ist etwas
/// länger, als eine Antwort des Hauptservers sonst braucht.
const QUIET: Duration = Duration::from_millis(300);
/// So lange warten Dateien höchstens am Stück. Ein langer Abgleich ließe sonst alle
/// Downloads abbrechen.
const LONGEST_WAIT: Duration = Duration::from_secs(1);
/// So viel geht danach auf einmal weiter.
const PIECE: usize = 64 * 1024;
/// So lange darf es dauern, dem Hauptserver das Ende zu melden.
const CLOSING_TIMEOUT: Duration = Duration::from_secs(5);

/// Was auf dem Anschluss einer Brücke gerade für andere läuft.
#[derive(Debug, Default)]
pub struct Traffic {
    last_sync: Mutex<Option<Instant>>,
    file_bytes: AtomicU64,
}

impl Traffic {
    /// So viele Bytes gingen für Dateien schon über dieses Gerät, in beide Richtungen.
    pub fn file_bytes(&self) -> u64 {
        self.file_bytes.load(Ordering::Relaxed)
    }

    pub fn forget_file_bytes(&self) {
        self.file_bytes.store(0, Ordering::Relaxed);
    }

    /// Alles, was über diese Leitung geht, hält Dateien auf.
    pub fn of_sync<L>(&self, line: L) -> SyncLine<'_, L> {
        SyncLine {
            line,
            traffic: self,
        }
    }

    fn saw_sync(&self) {
        let mut last = self
            .last_sync
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *last = Some(Instant::now());
    }

    /// Wie lange der Abgleich noch still sein muss.
    fn missing_quiet(&self) -> Duration {
        let last = self
            .last_sync
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        last.map_or(Duration::ZERO, |last| QUIET.saturating_sub(last.elapsed()))
    }

    async fn wait_for_turn(&self) {
        let waiting = async {
            loop {
                let missing = self.missing_quiet();
                if missing.is_zero() {
                    return;
                }
                sleep(missing).await;
            }
        };
        let _ = timeout(LONGEST_WAIT, waiting).await;
    }

    /// Reicht Tempshares unverändert weiter, bis eine der beiden Leitungen endet. Was zum
    /// Hauptserver geht, macht dem Abgleich Platz. Zurück kommen nur kurze Fragen.
    pub async fn splice_shares(&self, device: impl Line, server: impl Line) {
        self.splice_files(device, server, false).await;
    }

    /// Ebenso für Dateien aus Projekten, Chat und GDTF-Ablage. Hier machen auch die Platz, die vom
    /// Hauptserver kommen.
    pub async fn splice_small_files(&self, device: impl Line, server: impl Line) {
        self.splice_files(device, server, true).await;
    }

    async fn splice_files(&self, device: impl Line, server: impl Line, both_give_way: bool) {
        let (mut from_device, mut to_device) = split(device);
        let (mut from_server, mut to_server) = split(server);
        tokio::select! {
            () = self.pass(&mut from_device, &mut to_server, true) => {}
            () = self.pass(&mut from_server, &mut to_device, both_give_way) => {}
        }
        let _ = timeout(CLOSING_TIMEOUT, async {
            let _ = to_server.shutdown().await;
            let _ = to_device.shutdown().await;
        })
        .await;
    }

    async fn pass(
        &self,
        from: &mut (impl AsyncRead + Unpin),
        to: &mut (impl AsyncWrite + Unpin),
        gives_way: bool,
    ) {
        let mut buffer = vec![0; PIECE];
        loop {
            let count = from.read(&mut buffer).await.unwrap_or(0);
            if count == 0 {
                return;
            }
            if gives_way {
                self.wait_for_turn().await;
            }
            // Erst `flush` schickt auch den Rest, den eine verschlüsselte Leitung behält,
            // wenn das Netz gerade nicht alles nimmt.
            if to.write_all(&buffer[..count]).await.is_err() || to.flush().await.is_err() {
                return;
            }
            self.file_bytes.fetch_add(count as u64, Ordering::Relaxed);
        }
    }
}

/// Eine Leitung für den Abgleich, siehe [`Traffic::of_sync`].
pub struct SyncLine<'a, L> {
    line: L,
    traffic: &'a Traffic,
}

impl<L: AsyncRead + Unpin> AsyncRead for SyncLine<'_, L> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buffer.filled().len();
        let result = ready!(Pin::new(&mut self.line).poll_read(context, buffer));
        if buffer.filled().len() > before {
            self.traffic.saw_sync();
        }
        Poll::Ready(result)
    }
}

impl<L: AsyncWrite + Unpin> AsyncWrite for SyncLine<'_, L> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.traffic.saw_sync();
        Pin::new(&mut self.line).poll_write(context, bytes)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.line).poll_flush(context)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.line).poll_shutdown(context)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ep_sync::client::splice;
    use tokio::io::{BufStream, DuplexStream, duplex};

    use super::*;

    /// Eine Leitung über die Brücke: das Ende beim Gerät und das beim Hauptserver.
    struct Ends {
        device: DuplexStream,
        server: DuplexStream,
    }

    fn files(traffic: &Arc<Traffic>) -> Ends {
        let ((device, near), (far, server)) = (duplex(PIECE), duplex(PIECE));
        let traffic = Arc::clone(traffic);
        tokio::spawn(async move { traffic.splice_shares(near, far).await });
        Ends { device, server }
    }

    fn small_files(traffic: &Arc<Traffic>) -> Ends {
        let ((device, near), (far, server)) = (duplex(PIECE), duplex(PIECE));
        let traffic = Arc::clone(traffic);
        tokio::spawn(async move { traffic.splice_small_files(near, far).await });
        Ends { device, server }
    }

    fn sync(traffic: &Arc<Traffic>) -> Ends {
        let ((device, near), (far, server)) = (duplex(PIECE), duplex(PIECE));
        let traffic = Arc::clone(traffic);
        tokio::spawn(async move { splice(traffic.of_sync(near), far).await });
        Ends { device, server }
    }

    async fn pass(from: &mut DuplexStream, to: &mut DuplexStream, bytes: &[u8]) {
        from.write_all(bytes).await.unwrap();
        let mut received = vec![0; bytes.len()];
        to.read_exact(&mut received).await.unwrap();
        assert_eq!(received, bytes);
    }

    #[tokio::test(start_paused = true)]
    async fn files_wait_until_the_sync_is_quiet() {
        let traffic = Arc::new(Traffic::default());
        let (mut files, mut sync) = (files(&traffic), sync(&traffic));
        let start = Instant::now();
        pass(&mut files.device, &mut files.server, b"frei").await;
        assert_eq!(start.elapsed(), Duration::ZERO);

        // Auch Antworten des Hauptservers zählen.
        for to_server in [true, false] {
            let start = Instant::now();
            if to_server {
                pass(&mut sync.device, &mut sync.server, b"neu").await;
            } else {
                pass(&mut sync.server, &mut sync.device, b"gespeichert").await;
            }
            assert_eq!(start.elapsed(), Duration::ZERO);
            pass(&mut files.device, &mut files.server, b"Film").await;
            assert!(start.elapsed() >= QUIET);
            assert!(start.elapsed() < 2 * QUIET);
        }
        // Fragen des Hauptservers sind klein und warten nie.
        pass(&mut sync.device, &mut sync.server, b"neu").await;
        let start = Instant::now();
        pass(&mut files.server, &mut files.device, b"mehr").await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        assert_eq!(traffic.file_bytes(), 4 * 4);
        traffic.forget_file_bytes();
        assert_eq!(traffic.file_bytes(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn small_files_give_way_in_both_directions() {
        let traffic = Arc::new(Traffic::default());
        let (mut files, mut sync) = (small_files(&traffic), sync(&traffic));
        for to_server in [true, false] {
            pass(&mut sync.device, &mut sync.server, b"neu").await;
            let start = Instant::now();
            if to_server {
                pass(&mut files.device, &mut files.server, b"Foto").await;
            } else {
                pass(&mut files.server, &mut files.device, b"Plan").await;
            }
            assert!(start.elapsed() >= QUIET);
            assert!(start.elapsed() < 2 * QUIET);
        }
        assert_eq!(traffic.file_bytes(), 2 * 4);
    }

    /// Eine verschlüsselte Leitung behält einen Rest für sich, wenn das Netz gerade nicht
    /// alles nimmt.
    #[tokio::test(start_paused = true)]
    async fn nothing_stays_behind_in_a_line_that_collects_bytes() {
        let traffic = Traffic::default();
        let ((mut device, near), (far, mut server)) = (duplex(PIECE), duplex(PIECE));
        let (near, far) = (BufStream::new(near), BufStream::new(far));
        let both = async {
            pass(&mut server, &mut device, b"das Ende vom Plan").await;
            pass(&mut device, &mut server, b"das Ende vom Foto").await;
        };
        tokio::select! {
            () = traffic.splice_small_files(near, far) => panic!("zu früh beendet"),
            done = timeout(LONGEST_WAIT, both) => done.unwrap(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_sync_only_slows_files_down() {
        let traffic = Arc::new(Traffic::default());
        let (mut files, mut sync) = (files(&traffic), sync(&traffic));
        tokio::spawn(async move {
            loop {
                pass(&mut sync.device, &mut sync.server, b"viel").await;
                sleep(QUIET / 3).await;
            }
        });
        sleep(QUIET).await;
        let start = Instant::now();
        for _ in 0..5 {
            pass(&mut files.device, &mut files.server, &[7; PIECE]).await;
        }
        assert!(start.elapsed() >= 4 * LONGEST_WAIT);
        assert!(start.elapsed() <= 6 * LONGEST_WAIT);
    }

    #[tokio::test]
    async fn both_lines_end_together() {
        let traffic = Arc::new(Traffic::default());
        let mut ends = files(&traffic);
        drop(ends.device);
        assert_eq!(ends.server.read(&mut [0; 8]).await.unwrap(), 0);
        let mut ends = files(&traffic);
        drop(ends.server);
        assert_eq!(ends.device.read(&mut [0; 8]).await.unwrap(), 0);
    }
}
