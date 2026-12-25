//! Beitritt über echte Verbindungen auf diesem Rechner.

use std::{
    collections::BTreeSet,
    io,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ep_core::{
    AccountName, DevicePass, Id, JoinState, PassRejected, Permission, TempServerPc, WallTime,
};
use ep_discovery::{
    CheckError, Errand, Guest, Host, Identity, JoinDesk, JoinFailed, Joined, PcStream,
    check_device, join, join_neighbour, join_to_share,
};
use ep_sync::{
    PublicKey, SecretKey, SignedPass,
    join::{Answer, Purpose},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    task::JoinHandle,
    time::{sleep, timeout},
};

const LIMIT: Duration = Duration::from_secs(20);
const NOW: WallTime = WallTime::from_unix_millis(1_000_000_000);

fn key(number: u8) -> SecretKey {
    SecretKey::from_bytes(&[number; 32])
}

fn main_server() -> SecretKey {
    key(1)
}

/// Auch seine Ausweise gelten.
fn second_server() -> SecretKey {
    key(9)
}

fn pc() -> SecretKey {
    key(2)
}

fn later(by: Duration) -> WallTime {
    WallTime::from_unix_millis(NOW.as_unix_millis() + u64::try_from(by.as_millis()).unwrap())
}

fn pass(device: &SecretKey, valid_until: WallTime) -> DevicePass {
    DevicePass {
        device: device.public().into(),
        account: Id::from_u128(5),
        name: AccountName::new("mia").unwrap(),
        is_admin: false,
        permissions: [Permission::EditProjects].into_iter().collect(),
        in_projects: [].into(),
        downloads_everywhere: false,
        issued_at: NOW,
        valid_until,
        temp_server: Some(TempServerPc {
            key: pc().public().into(),
            projects: BTreeSet::from([Id::from_u128(9)]),
        }),
    }
}

fn signed(device: &SecretKey) -> SignedPass {
    let pass = pass(device, later(DevicePass::LIFETIME));
    SignedPass::sign(&pass, &main_server())
}

struct Pc {
    address: SocketAddr,
    desk: JoinDesk,
    guests: mpsc::Receiver<Guest>,
}

impl Pc {
    async fn start() -> Self {
        Self::start_with(&pc()).await
    }

    async fn start_with(key: &SecretKey) -> Self {
        Self::run(key, |host| host).await
    }

    async fn start_as_gateway() -> Self {
        Self::run(&pc(), Host::as_gateway).await
    }

    async fn run(key: &SecretKey, change: impl FnOnce(Host) -> Host) -> Self {
        let desk = JoinDesk::new();
        let host = Host::bind(
            "127.0.0.1:0".parse().unwrap(),
            &Identity::from_secret_key(key).unwrap(),
            &[main_server().public(), second_server().public()],
            desk.clone(),
        )
        .await
        .unwrap();
        let address = host.local_addr().unwrap();
        let (sender, guests) = mpsc::channel(8);
        tokio::spawn(change(host).run(|| NOW, sender));
        Self {
            address,
            desk,
            guests,
        }
    }

    fn join(&self, device: &SecretKey, ask: bool) -> JoinHandle<Result<PcStream, JoinFailed>> {
        self.join_with(device, signed(device), ask)
    }

    fn join_with(
        &self,
        device: &SecretKey,
        pass: SignedPass,
        ask: bool,
    ) -> JoinHandle<Result<PcStream, JoinFailed>> {
        let (address, device) = (self.address, device.clone());
        tokio::spawn(async move {
            let servers = [main_server().public(), second_server().public()];
            join(
                address,
                &device,
                &pass,
                &servers,
                NOW,
                Errand::Sync { ask },
                || (),
            )
            .await
            .map(|joined| joined.stream)
        })
    }

    /// Wartet, bis das Gerät am PC in diesem Zustand ist.
    async fn wait_for(&self, device: &SecretKey, state: JoinState) {
        let mut changes = self.desk.changes();
        let device = device.public().id();
        let is_there = || {
            self.desk
                .devices()
                .iter()
                .any(|known| known.device == device && known.state == state)
        };
        timeout(LIMIT, async {
            while !is_there() {
                assert!(changes.next().await);
            }
        })
        .await
        .unwrap();
    }

    /// Lässt das Gerät herein und liefert beide Enden der Verbindung.
    async fn admit(&mut self, device: &SecretKey) -> (PcStream, Guest) {
        let joining = self.join(device, true);
        self.wait_for(device, JoinState::Requested).await;
        self.desk.accept(device.public().id()).unwrap();
        (finish(joining).await.unwrap(), self.guest().await)
    }

    async fn guest(&mut self) -> Guest {
        timeout(LIMIT, self.guests.recv()).await.unwrap().unwrap()
    }
}

async fn finish<T>(task: JoinHandle<T>) -> T {
    timeout(LIMIT, task).await.unwrap().unwrap()
}

async fn refusal<T: std::fmt::Debug>(task: JoinHandle<Result<T, JoinFailed>>) -> Answer {
    match finish(task).await {
        Err(JoinFailed::Refused(answer)) => answer,
        other => panic!("{other:?}"),
    }
}

/// Die Verbindung ist zu Ende, ohne dass noch etwas ankommt.
async fn assert_closed(stream: &mut PcStream) {
    let read = timeout(LIMIT, stream.read(&mut [0; 16])).await.unwrap();
    assert!(!matches!(read, Ok(1..)), "{read:?}");
}

#[tokio::test]
async fn accepted_device_exchanges_data_with_the_pc() {
    let mut pc = Pc::start().await;
    let device = key(3);
    let (mut stream, mut guest) = pc.admit(&device).await;

    assert_eq!(guest.device, device.public().id());
    assert_eq!(guest.pass, pass(&device, later(DevicePass::LIFETIME)));
    // Mehr, als in eine Nachricht des Beitritts oder ein Paket passt.
    let data = vec![7; 1_000_000];
    let (sent, received) = tokio::join!(
        async {
            stream.write_all(&data).await?;
            stream.flush().await
        },
        async {
            let mut received = vec![0; data.len()];
            guest.stream.read_exact(&mut received).await.unwrap();
            guest.stream.write_all(b"da").await.unwrap();
            guest.stream.flush().await.unwrap();
            received
        }
    );
    sent.unwrap();
    assert!(received == data);
    let mut answer = [0; 2];
    stream.read_exact(&mut answer).await.unwrap();
    assert_eq!(&answer, b"da");
}

#[tokio::test]
async fn nobody_gets_in_before_the_admin_decides() {
    let mut pc = Pc::start().await;
    let device = key(3);
    let is_waiting = Arc::new(AtomicUsize::new(0));
    let joining = tokio::spawn({
        let (address, device, is_waiting) = (pc.address, device.clone(), Arc::clone(&is_waiting));
        async move {
            let server = main_server().public();
            let count = || {
                is_waiting.fetch_add(1, Ordering::SeqCst);
            };
            join(
                address,
                &device,
                &signed(&device),
                &[server],
                NOW,
                Errand::Sync { ask: true },
                count,
            )
            .await
        }
    });
    pc.wait_for(&device, JoinState::Requested).await;
    let [asking] = &pc.desk.devices()[..] else {
        panic!("genau ein Gerät erwartet");
    };
    assert_eq!(asking.name.as_str(), "mia");
    assert_eq!(asking.account, Id::from_u128(5));

    sleep(Duration::from_millis(200)).await;
    assert!(!joining.is_finished());
    assert!(pc.guests.try_recv().is_err());
    assert_eq!(is_waiting.load(Ordering::SeqCst), 1);

    pc.desk.reject(device.public().id()).unwrap();
    assert_eq!(refusal(joining).await, Answer::Rejected);
    assert!(pc.guests.try_recv().is_err());
}

#[tokio::test]
async fn copied_id_does_not_make_a_pc_the_temp_server() {
    // Ein anderer Schlüssel hat immer auch eine andere Kennung. Der fremde PC kann
    // die echte nur in der Suche nennen.
    let stranger = Pc::start_with(&key(8)).await;
    let result = finish(stranger.join(&key(3), true)).await;
    assert!(
        matches!(result, Err(JoinFailed::Connect(CheckError::WrongKey))),
        "{result:?}"
    );
    // Er hat weder Namen noch Ausweis gesehen.
    assert_eq!(stranger.desk.devices(), []);
}

#[tokio::test]
async fn device_with_a_bad_pass_cannot_even_ask() {
    let pc = Pc::start().await;
    let device = key(3);
    let valid = pass(&device, later(DevicePass::LIFETIME));

    let from_elsewhere = SignedPass::sign(&valid, &key(7));
    let mut changed = signed(&device);
    changed.content = changed.content.replace("mia", "ida");
    let of_another_device = signed(&key(4));
    let expired = SignedPass::sign(&pass(&device, NOW), &main_server());
    for (pass, expected) in [
        (from_elsewhere, Answer::BadPass),
        (changed, Answer::BadPass),
        (of_another_device, Answer::BadPass),
        (expired, Answer::PassExpired),
    ] {
        assert_eq!(show(&pc, &device, &pass).await, expected);
    }
    assert_eq!(pc.desk.devices(), []);
}

#[tokio::test]
async fn pass_of_the_second_server_is_as_good_as_one_of_the_first() {
    let mut pc = Pc::start().await;
    let device = key(3);
    let valid = pass(&device, later(DevicePass::LIFETIME));
    let joining = pc.join_with(&device, SignedPass::sign(&valid, &second_server()), true);
    pc.wait_for(&device, JoinState::Requested).await;
    pc.desk.accept(device.public().id()).unwrap();
    finish(joining).await.unwrap();
    assert_eq!(pc.guests.recv().await.unwrap().pass, valid);
}

/// Zeigt den Ausweis, ohne ihn wie `join` vorher selbst zu prüfen.
async fn show(pc: &Pc, device: &SecretKey, pass: &SignedPass) -> Answer {
    let mut stream = raw::connect(pc.address, device).await;
    let hello = ep_sync::join::Hello {
        versions: vec![1],
        pass: pass.clone(),
        ask: true,
        purpose: Purpose::Sync,
    };
    raw::send(&mut stream, &hello.to_json()).await;
    raw::receive(&mut stream).await
}

/// Ein Gerät, das sich an keine Regel hält.
mod raw {
    use std::{net::SocketAddr, sync::Arc};

    use ep_discovery::PcStream;
    use ep_sync::{SecretKey, join::Answer};
    use rustls::{
        ClientConfig, DigitallySignedStruct, SignatureScheme,
        client::{
            AlwaysResolvesClientRawPublicKeys,
            danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        },
        crypto::aws_lc_rs::{default_provider, sign::any_eddsa_type},
        pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
        sign::CertifiedKey,
        version::TLS13,
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
    };
    use tokio_rustls::TlsConnector;

    #[derive(Debug)]
    struct Anyone;

    impl ServerCertVerifier for Anyone {
        fn verify_server_cert(
            &self,
            _end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp_response: &[u8],
            _now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            Ok(ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }

        fn verify_tls13_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Ok(HandshakeSignatureValid::assertion())
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            vec![SignatureScheme::ED25519]
        }

        fn requires_raw_public_keys(&self) -> bool {
            true
        }
    }

    pub async fn connect(address: SocketAddr, device: &SecretKey) -> PcStream {
        let key = any_eddsa_type(&PrivatePkcs8KeyDer::from(device.to_pkcs8())).unwrap();
        let shown = key.public_key().unwrap().as_ref().to_vec();
        let key = Arc::new(CertifiedKey::new(vec![shown.into()], key));
        let config = ClientConfig::builder_with_provider(Arc::new(default_provider()))
            .with_protocol_versions(&[&TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Anyone))
            .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(key)));
        let stream = TcpStream::connect(address).await.unwrap();
        TlsConnector::from(Arc::new(config))
            .connect("device.invalid".try_into().unwrap(), stream)
            .await
            .unwrap()
    }

    pub async fn send(stream: &mut PcStream, text: &str) {
        let length = u32::try_from(text.len()).unwrap();
        stream.write_u32(length).await.unwrap();
        stream.write_all(text.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
    }

    pub async fn receive(stream: &mut PcStream) -> Answer {
        let mut text = vec![0; stream.read_u32().await.unwrap().try_into().unwrap()];
        stream.read_exact(&mut text).await.unwrap();
        Answer::from_json(&text).unwrap()
    }
}

#[tokio::test]
async fn device_checks_its_own_pass_before_connecting() {
    let device = key(3);
    // Hier hört niemand zu. Ein Versuch, sich zu verbinden, fiele auf.
    let address = "127.0.0.1:1".parse().unwrap();
    let try_with = async |pass: SignedPass, now| {
        let server = main_server().public();
        join(
            address,
            &device,
            &pass,
            &[server],
            now,
            Errand::Sync { ask: true },
            || (),
        )
        .await
        .unwrap_err()
    };

    let error = try_with(signed(&device), later(DevicePass::LIFETIME)).await;
    assert!(matches!(error, JoinFailed::Pass(PassRejected::Expired)));

    let nobody_chosen = DevicePass {
        temp_server: None,
        ..pass(&device, later(DevicePass::LIFETIME))
    };
    let error = try_with(SignedPass::sign(&nobody_chosen, &main_server()), NOW).await;
    assert!(matches!(
        error,
        JoinFailed::Pass(PassRejected::NotTempServer)
    ));

    let error = try_with(signed(&key(4)), NOW).await;
    assert!(matches!(error, JoinFailed::Pass(PassRejected::OtherDevice)));

    let foreign = SignedPass::sign(&pass(&device, later(DevicePass::LIFETIME)), &key(7));
    let error = try_with(foreign, NOW).await;
    assert!(matches!(error, JoinFailed::BadPass(_)));
}

#[tokio::test]
async fn kicking_everyone_ends_open_connections_at_once() {
    let mut pc = Pc::start().await;
    let devices = [key(3), key(4)];
    let mut connected = Vec::new();
    for device in &devices {
        connected.push(pc.admit(device).await);
    }
    // Lesen und Schreiben hängen schon in verschiedenen Aufgaben.
    let mut waiting = Vec::new();
    let mut streams = Vec::new();
    for (stream, guest) in connected {
        let (mut reader, mut writer) = tokio::io::split(guest.stream);
        waiting.push(tokio::spawn(async move {
            reader.read(&mut [0; 16]).await.map(|_| ())
        }));
        waiting.push(tokio::spawn(async move {
            // Niemand liest, deshalb ist irgendwann der Puffer voll.
            loop {
                writer.write_all(&[0; 65536]).await?;
            }
        }));
        streams.push(stream);
    }
    sleep(Duration::from_millis(200)).await;
    assert!(waiting.iter().all(|task| !task.is_finished()));

    pc.desk.kick_all();
    for task in waiting {
        let error = finish(task).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    }

    // Von selbst kommt niemand zurück, erst nach einer neuen Anfrage.
    for device in &devices {
        assert_eq!(refusal(pc.join(device, false)).await, Answer::NotAsked);
    }
    assert_eq!(pc.desk.devices(), []);
    pc.admit(&devices[0]).await;
}

#[tokio::test]
async fn rejecting_or_blocking_ends_only_that_connection() {
    let mut pc = Pc::start().await;
    let (rejected, blocked, stays) = (key(3), key(4), key(5));
    let (mut rejected_stream, rejected_guest) = pc.admit(&rejected).await;
    let (mut blocked_stream, blocked_guest) = pc.admit(&blocked).await;
    let (mut stream, mut guest) = pc.admit(&stays).await;

    pc.desk.reject(rejected.public().id()).unwrap();
    pc.desk.block(blocked.public().id());
    for mut gone in [rejected_guest, blocked_guest] {
        let error = gone.stream.write_all(b"x").await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
        let error = gone.stream.read(&mut [0]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
    }
    assert_closed(&mut rejected_stream).await;
    assert_closed(&mut blocked_stream).await;

    guest.stream.write_all(b"da").await.unwrap();
    guest.stream.flush().await.unwrap();
    let mut data = [0; 2];
    stream.read_exact(&mut data).await.unwrap();

    // Abgelehnt heißt: noch einmal fragen geht. Gesperrt heißt: auch das nicht.
    assert_eq!(refusal(pc.join(&rejected, false)).await, Answer::Rejected);
    assert_eq!(refusal(pc.join(&blocked, true)).await, Answer::Blocked);
    pc.admit(&rejected).await;
    pc.desk.unblock(blocked.public().id()).unwrap();
    assert_eq!(refusal(pc.join(&blocked, false)).await, Answer::NotAsked);
    pc.admit(&blocked).await;
}

#[tokio::test]
async fn blocking_a_waiting_device_tells_it() {
    let pc = Pc::start().await;
    let device = key(3);
    let joining = pc.join(&device, true);
    pc.wait_for(&device, JoinState::Requested).await;
    pc.desk.block(device.public().id());
    assert_eq!(refusal(joining).await, Answer::Blocked);
}

#[tokio::test]
async fn accepted_device_returns_without_asking_again() {
    let mut pc = Pc::start().await;
    let device = key(3);
    drop(pc.admit(&device).await);

    finish(pc.join(&device, false)).await.unwrap();
    assert_eq!(pc.guest().await.device, device.public().id());
}

#[tokio::test]
async fn open_request_survives_a_lost_connection() {
    let mut pc = Pc::start().await;
    let device = key(3);
    let joining = pc.join(&device, true);
    pc.wait_for(&device, JoinState::Requested).await;
    joining.abort();
    assert!(joining.await.unwrap_err().is_cancelled());

    pc.desk.accept(device.public().id()).unwrap();
    finish(pc.join(&device, false)).await.unwrap();
    // Ein alter Versuch kann noch vor dem neuen ankommen. Beide sind dieses Gerät.
    assert_eq!(pc.guest().await.device, device.public().id());
}

#[tokio::test]
async fn connection_ends_when_the_pass_expires() {
    let mut pc = Pc::start().await;
    let soon = later(Duration::from_secs(2));
    let (guest, waits) = (key(3), key(4));
    let short = |device| SignedPass::sign(&pass(device, soon), &main_server());

    let joining = pc.join_with(&guest, short(&guest), true);
    let waiting = pc.join_with(&waits, short(&waits), true);
    pc.wait_for(&guest, JoinState::Requested).await;
    pc.desk.accept(guest.public().id()).unwrap();
    let _stream = finish(joining).await.unwrap();

    let mut stream = pc.guest().await.stream;
    let read = timeout(LIMIT, stream.read(&mut [0])).await.unwrap();
    assert_eq!(read.unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
    assert_eq!(refusal(waiting).await, Answer::PassExpired);
}

#[tokio::test]
async fn silent_strangers_do_not_block_others_for_long() {
    let mut pc = Pc::start().await;
    let mut strangers = Vec::new();
    for _ in 0..80 {
        strangers.push(TcpStream::connect(pc.address).await.unwrap());
    }
    // Nach der Frist sind die Plätze wieder frei, obwohl die Fremden noch da sind.
    sleep(Duration::from_secs(6)).await;
    pc.admit(&key(3)).await;
    drop(strangers);
}

#[tokio::test]
async fn garbage_does_not_disturb_the_pc() {
    let mut pc = Pc::start().await;
    let mut plain = TcpStream::connect(pc.address).await.unwrap();
    plain.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();

    let mut no_json = raw::connect(pc.address, &key(4)).await;
    raw::send(&mut no_json, "hallo").await;
    assert_closed(&mut no_json).await;

    let mut too_long = raw::connect(pc.address, &key(4)).await;
    too_long.write_u32(u32::MAX).await.unwrap();
    too_long.flush().await.unwrap();
    assert_closed(&mut too_long).await;

    let mut newer = raw::connect(pc.address, &key(4)).await;
    let hello = ep_sync::join::Hello {
        versions: vec![1000],
        pass: signed(&key(4)),
        ask: true,
        purpose: Purpose::Sync,
    };
    raw::send(&mut newer, &hello.to_json()).await;
    assert_eq!(raw::receive(&mut newer).await, Answer::Version);

    assert_eq!(pc.desk.devices(), []);
    pc.admit(&key(3)).await;
}

#[tokio::test]
async fn search_can_check_the_pc_on_the_same_port() {
    let pc = Pc::start().await;
    let (address, id) = (pc.address, self::pc().public().id());
    let check = move |id| check_device(id, address, Duration::from_secs(5));
    let (real, other) = tokio::task::spawn_blocking(move || (check(id), check(Id::from_u128(1))))
        .await
        .unwrap();
    real.unwrap();
    assert!(matches!(other, Err(CheckError::WrongKey)));
}

#[tokio::test]
async fn unreachable_pc_is_reported() {
    // Der Port ist belegt, aber niemand nimmt dort an. Ein freigegebener Port
    // könnte schon einem anderen Test gehören.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let taken = TcpStream::connect(listener.local_addr().unwrap())
        .await
        .unwrap();
    let address = taken.local_addr().unwrap();
    let device = key(3);
    let server: PublicKey = main_server().public();
    let result = join(
        address,
        &device,
        &signed(&device),
        &[server],
        NOW,
        Errand::Sync { ask: true },
        || (),
    )
    .await;
    assert!(
        matches!(result, Err(JoinFailed::Connect(CheckError::Unreachable(_)))),
        "{result:?}"
    );
}

/// Tritt mit einem bestimmten Zweck bei und liefert, ob der PC nur weiterreicht.
async fn enter(pc: &Pc, device: &SecretKey, errand: Errand) -> Result<Joined, JoinFailed> {
    let servers = [main_server().public()];
    let pass = signed(device);
    let joining = join(pc.address, device, &pass, &servers, NOW, errand, || ());
    timeout(LIMIT, joining).await.unwrap()
}

#[tokio::test]
async fn gateway_needs_no_decision_but_a_genuine_pass() {
    let mut pc = Pc::start_as_gateway().await;
    let device = key(3);
    let reach = Errand::Bridge(Purpose::Reach("https://planer.example.com".to_owned()));
    for errand in [Errand::Sync { ask: true }, reach] {
        assert!(enter(&pc, &device, errand).await.unwrap().is_gateway);
        assert_eq!(pc.guests.recv().await.unwrap().device, device.public().id());
    }
    // Beim lokalen Admin bleibt nichts stehen.
    assert_eq!(pc.desk.devices(), []);

    // Wer selbst einen Hauptserver erreicht oder Dateien teilt, ist hier falsch.
    let help = Errand::Help { ask: true };
    let refused = enter(&pc, &device, help.clone()).await.unwrap_err();
    assert!(matches!(refused, JoinFailed::Refused(Answer::NotNeeded)));
    let sharing = finish(join_sharing(&pc, &device)).await.unwrap_err();
    assert!(matches!(sharing, JoinFailed::Refused(Answer::NotNeeded)));

    let old = pass(&device, NOW);
    let old = show(&pc, &device, &SignedPass::sign(&old, &main_server())).await;
    assert_eq!(old, Answer::PassExpired);
    let forged = pass(&device, later(DevicePass::LIFETIME));
    let forged = show(&pc, &device, &SignedPass::sign(&forged, &key(8))).await;
    assert_eq!(forged, Answer::BadPass);

    // Am temporären Server entscheidet auch über Helfer der lokale Admin.
    let pc = Pc::start().await;
    let refused = enter(&pc, &device, Errand::Help { ask: false }).await;
    assert!(matches!(
        refused.unwrap_err(),
        JoinFailed::Refused(Answer::NotAsked)
    ));
    let (joined, ()) = tokio::join!(enter(&pc, &device, help), async {
        pc.wait_for(&device, JoinState::Requested).await;
        pc.desk.accept(device.public().id()).unwrap();
    });
    assert!(!joined.unwrap().is_gateway);
}

#[tokio::test]
async fn blocked_device_leaves_the_gateway_at_once() {
    let mut pc = Pc::start_as_gateway().await;
    let device = key(3);
    let errand = Errand::Sync { ask: false };
    let _joined = enter(&pc, &device, errand.clone()).await.unwrap();
    let mut stream = pc.guests.recv().await.unwrap().stream;
    pc.desk.kick_all();
    stream.write_all(b"noch da").await.unwrap();
    pc.desk.block(device.public().id());
    let mut buffer = [0; 8];
    let ended = timeout(LIMIT, stream.read(&mut buffer)).await.unwrap();
    assert_eq!(ended.unwrap_err().kind(), io::ErrorKind::ConnectionAborted);
    let refused = enter(&pc, &device, errand).await.unwrap_err();
    assert!(matches!(refused, JoinFailed::Refused(Answer::Blocked)));
}

/// Tritt bei, um Dateien zu teilen.
fn join_sharing(pc: &Pc, device: &SecretKey) -> JoinHandle<Result<PcStream, JoinFailed>> {
    let (address, device) = (pc.address, device.clone());
    tokio::spawn(async move {
        let servers = [main_server().public()];
        join_to_share(address, &device, &signed(&device), &servers, NOW).await
    })
}

#[tokio::test]
async fn sharing_needs_an_accepted_device_and_never_asks() {
    let mut pc = Pc::start().await;
    let device = key(3);
    assert_eq!(refusal(join_sharing(&pc, &device)).await, Answer::NotAsked);
    assert!(pc.desk.devices().is_empty());

    let (_stream, syncing) = pc.admit(&device).await;
    assert_eq!(syncing.purpose, Purpose::Sync);
    let mut sharing = finish(join_sharing(&pc, &device)).await.unwrap();
    let guest = pc.guest().await;
    assert_eq!(guest.purpose, Purpose::TempShare);
    assert_eq!(guest.device, device.public().id());
    assert_eq!(guest.own_address, pc.address);

    // Rauswerfen beendet auch diese Verbindung.
    let permit = guest.stream.permit();
    pc.desk.kick_all();
    timeout(LIMIT, permit.ended()).await.unwrap();
    drop(guest);
    assert_closed(&mut sharing).await;
}

fn neighbour() -> SecretKey {
    key(4)
}

/// Ein Gerät, das nicht der festgelegte PC ist und trotzdem weiterreicht. Es zeigt die
/// Karte aus `shown`.
async fn start_neighbour(shown: &SignedPass) -> Pc {
    let card = shown.card().unwrap();
    Pc::run(&neighbour(), |host| host.as_neighbour(card)).await
}

async fn meet(pc: &Pc, device: &SecretKey, pass: &SignedPass) -> Result<PcStream, JoinFailed> {
    let servers = [main_server().public()];
    let purpose = Purpose::Sync;
    let joining = join_neighbour(pc.address, device, pass, &servers, NOW, purpose);
    timeout(LIMIT, joining).await.unwrap()
}

fn signed_by(server: &SecretKey, device: &SecretKey) -> SignedPass {
    SignedPass::sign(&pass(device, later(DevicePass::LIFETIME)), server)
}

#[tokio::test]
async fn neighbours_accept_each_other_without_a_designated_pc() {
    let mut neighbour = start_neighbour(&signed(&neighbour())).await;
    let device = key(3);
    let mut stream = meet(&neighbour, &device, &signed(&device)).await.unwrap();
    let mut guest = neighbour.guest().await;
    assert_eq!(guest.pass, pass(&device, later(DevicePass::LIFETIME)));
    stream.write_all(b"hallo").await.unwrap();
    let mut buffer = [0; 5];
    guest.stream.read_exact(&mut buffer).await.unwrap();
    assert_eq!(&buffer, b"hallo");
}

#[tokio::test]
async fn neighbour_without_a_genuine_card_never_sees_a_pass() {
    let device = key(3);
    // Eine Karte von einem fremden Hauptserver, und die abgeschriebene eines anderen Geräts.
    for shown in [signed_by(&key(8), &neighbour()), signed(&key(5))] {
        let mut stranger = start_neighbour(&shown).await;
        let result = meet(&stranger, &device, &signed(&device)).await;
        assert!(
            matches!(result, Err(JoinFailed::Connect(CheckError::WrongKey))),
            "{result:?}"
        );
        let guest = timeout(Duration::from_millis(200), stranger.guests.recv()).await;
        assert!(guest.is_err(), "{guest:?}");
    }
}

#[tokio::test]
async fn stranger_gets_no_answer_from_a_neighbour() {
    let neighbour = start_neighbour(&signed(&neighbour())).await;
    let device = key(3);
    let expired = SignedPass::sign(&pass(&device, NOW), &main_server());
    for shown in [signed_by(&key(8), &device), signed(&key(5)), expired] {
        let mut stream = raw::connect(neighbour.address, &device).await;
        raw::send(&mut stream, &shown.card().unwrap().to_json()).await;
        assert_closed(&mut stream).await;
    }
    // Wer gleich seinen Ausweis zeigt, erfährt auch nichts.
    let mut stream = raw::connect(neighbour.address, &device).await;
    raw::send(&mut stream, "{}").await;
    assert_closed(&mut stream).await;
}
