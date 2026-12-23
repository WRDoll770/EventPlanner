use std::{
    error::Error,
    fmt,
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use ep_core::Id;
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, ServerConfig,
    ServerConnection, SignatureScheme,
    client::{
        AlwaysResolvesClientRawPublicKeys, Resumption,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{CryptoProvider, aws_lc_rs, verify_tls13_signature_with_raw_key},
    pki_types::{CertificateDer, ServerName, SubjectPublicKeyInfoDer, UnixTime},
    version::TLS13,
};

use crate::{
    identity::{Identity, id_of_public_key},
    link::server_config,
};

/// So lange darf ein Gegenüber den ganzen Verbindungsaufbau hinziehen.
const SERVER_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PARALLEL_CONNECTIONS: usize = 64;

/// Beantwortet Verbindungen und beweist dabei den Besitz des Geräteschlüssels.
///
/// Nach dem Verbindungsaufbau wird sofort getrennt. Projektdaten überträgt
/// dieser Versuch nicht.
pub struct KeyServer {
    listener: TcpListener,
    config: Arc<ServerConfig>,
}

impl KeyServer {
    pub fn bind(address: SocketAddr, identity: &Identity) -> io::Result<Self> {
        Ok(Self {
            listener: TcpListener::bind(address)?,
            config: Arc::new(server_config(identity)?),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Nimmt Verbindungen an, bis das Programm endet.
    pub fn run(self) {
        // Jede laufende Verbindung hält eine Kopie. So lässt sich ihre Zahl begrenzen.
        let active = Arc::new(());
        for stream in self.listener.incoming() {
            let Ok(stream) = stream else {
                // Etwa zu viele offene Dateien. Kurz warten statt im Kreis zu laufen.
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            if Arc::strong_count(&active) > MAX_PARALLEL_CONNECTIONS {
                continue;
            }
            let guard = Arc::clone(&active);
            let config = Arc::clone(&self.config);
            thread::spawn(move || {
                // Ein Fehler betrifft nur diese eine Verbindung.
                let _ = answer(stream, config);
                drop(guard);
            });
        }
    }
}

fn answer(stream: TcpStream, config: Arc<ServerConfig>) -> io::Result<()> {
    let mut connection = ServerConnection::new(config).map_err(io::Error::other)?;
    let mut stream = DeadlineStream::new(stream, SERVER_HANDSHAKE_TIMEOUT);
    while connection.is_handshaking() {
        connection.complete_io(&mut stream)?;
    }
    Ok(())
}

/// Prüft, ob unter `address` wirklich das Gerät mit der Kennung `id` antwortet.
///
/// Das Gerät muss den öffentlichen Schlüssel zeigen, aus dem die Kennung
/// berechnet ist, und mit dem geheimen Schlüssel genau diese Verbindung
/// unterschreiben. Eine mitgeschnittene Antwort nützt einem Angreifer nichts.
pub fn check_device(id: Id, address: SocketAddr, timeout: Duration) -> Result<(), CheckError> {
    // Jedes Gerät verlangt auch von der Gegenseite einen Schlüssel. Ein neuer verrät
    // nicht, wer hier nachsieht.
    let throwaway = Identity::generate_pkcs8()
        .and_then(|pkcs8| Identity::from_pkcs8(&pkcs8))
        .map_err(|_| CheckError::Protocol(rustls::Error::FailedToGetRandomBytes))?;
    let config = client_config(Some(id), &throwaway).map_err(CheckError::Protocol)?;
    let mut connection =
        ClientConnection::new(Arc::new(config), unused_name()).map_err(CheckError::Protocol)?;

    let started = Instant::now();
    let stream = TcpStream::connect_timeout(&address, timeout).map_err(CheckError::Unreachable)?;
    let mut stream = DeadlineStream::new(stream, timeout.saturating_sub(started.elapsed()));
    while connection.is_handshaking() {
        connection
            .complete_io(&mut stream)
            .map_err(CheckError::from_io)?;
    }
    Ok(())
}

/// Einstellungen, um sich mit dem Schlüssel `own` genau mit dem Gerät `id` zu
/// verbinden. Ohne `id` beweist das Gegenüber nur, dass ihm irgendein Schlüssel gehört.
pub(crate) fn client_config(id: Option<Id>, own: &Identity) -> Result<ClientConfig, rustls::Error> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(&[&TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(ExpectedDevice { id, provider }))
        .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(
            own.certified_key(),
        )));
    config.enable_sni = false;
    // Eine fortgesetzte Sitzung würde den Schlüssel nicht noch einmal prüfen.
    config.resumption = Resumption::disabled();
    Ok(config)
}

/// Wird weder geprüft noch gesendet, rustls verlangt aber einen Namen.
pub(crate) fn unused_name() -> ServerName<'static> {
    ServerName::try_from("device.invalid").expect("fester, gültiger Name")
}

/// Nimmt nur den Schlüssel an, aus dem die erwartete Kennung berechnet ist. Ohne
/// Kennung nimmt es jeden.
#[derive(Debug)]
struct ExpectedDevice {
    id: Option<Id>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for ExpectedDevice {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // Bei Raw Public Keys (RFC 7250) steht hier der öffentliche Schlüssel.
        if self.id.is_none_or(|id| id_of_public_key(end_entity) == id) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(CertificateError::ApplicationVerificationFailure.into())
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 ist nicht erlaubt".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_raw_key_signature(&self.provider, message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

pub(crate) fn verify_raw_key_signature(
    provider: &CryptoProvider,
    message: &[u8],
    public_key: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, rustls::Error> {
    verify_tls13_signature_with_raw_key(
        message,
        &SubjectPublicKeyInfoDer::from(public_key.as_ref()),
        dss,
        &provider.signature_verification_algorithms,
    )
}

/// Warum ein Gerät nicht bestätigt wurde.
#[derive(Debug)]
pub enum CheckError {
    /// Es antwortet jemand, der den Schlüssel zu dieser Kennung nicht besitzt.
    WrongKey,
    /// Keine Verbindung, oder sie brach ab oder dauerte zu lange.
    Unreachable(io::Error),
    /// Das Gegenüber spricht nicht unser Protokoll.
    Protocol(rustls::Error),
}

impl CheckError {
    pub(crate) fn from_io(error: io::Error) -> Self {
        match error.get_ref().and_then(|inner| inner.downcast_ref()) {
            Some(rustls::Error::InvalidCertificate(_)) => Self::WrongKey,
            Some(other) => Self::Protocol(other.clone()),
            None => Self::Unreachable(error),
        }
    }
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongKey => f.write_str("abgelehnt, der Schlüssel passt nicht zur Kennung"),
            Self::Unreachable(error) => write!(f, "nicht erreichbar ({error})"),
            Self::Protocol(error) => write!(f, "antwortet nicht wie ein Gerät ({error})"),
        }
    }
}

impl Error for CheckError {}

/// Verbindung mit einer Frist für alles zusammen. Eine Frist je Lesevorgang
/// würde nicht reichen: Wer einzelne Bytes schickt, könnte ewig aufhalten.
struct DeadlineStream {
    stream: TcpStream,
    deadline: Instant,
}

impl DeadlineStream {
    fn new(stream: TcpStream, timeout: Duration) -> Self {
        Self {
            stream,
            deadline: Instant::now() + timeout,
        }
    }

    fn remaining(&self) -> io::Result<Duration> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            Err(io::ErrorKind::TimedOut.into())
        } else {
            Ok(remaining)
        }
    }
}

impl Read for DeadlineStream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(buffer)
    }
}

impl Write for DeadlineStream {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

#[cfg(test)]
mod tests {
    use rustls::{
        SignatureAlgorithm,
        sign::{Signer, SigningKey},
    };

    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(5);

    fn new_identity() -> Identity {
        Identity::from_pkcs8(&Identity::generate_pkcs8().unwrap()).unwrap()
    }

    fn localhost() -> SocketAddr {
        "127.0.0.1:0".parse().unwrap()
    }

    fn start(identity: &Identity) -> SocketAddr {
        let server = KeyServer::bind(localhost(), identity).unwrap();
        let address = server.local_addr().unwrap();
        thread::spawn(move || server.run());
        address
    }

    /// Zeigt den öffentlichen Schlüssel des Opfers, unterschreibt aber mit dem eigenen.
    #[derive(Debug)]
    struct StolenPublicKey {
        victim: Arc<dyn SigningKey>,
        own: Arc<dyn SigningKey>,
    }

    impl SigningKey for StolenPublicKey {
        fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
            self.own.choose_scheme(offered)
        }

        fn public_key(&self) -> Option<SubjectPublicKeyInfoDer<'_>> {
            self.victim.public_key()
        }

        fn algorithm(&self) -> SignatureAlgorithm {
            self.own.algorithm()
        }
    }

    #[test]
    fn accepts_the_real_device_repeatedly() {
        let device = new_identity();
        let address = start(&device);
        for _ in 0..3 {
            check_device(device.id(), address, TIMEOUT).unwrap();
        }
    }

    #[test]
    fn rejects_copied_id_with_another_key() {
        let real = new_identity();
        let address = start(&new_identity());
        let result = check_device(real.id(), address, TIMEOUT);
        assert!(matches!(result, Err(CheckError::WrongKey)), "{result:?}");
    }

    #[test]
    fn rejects_copied_public_key_without_the_secret_key() {
        let real = new_identity();
        let fake = Identity::from_signing_key(Arc::new(StolenPublicKey {
            victim: Arc::clone(&real.certified_key().key),
            own: Arc::clone(&new_identity().certified_key().key),
        }))
        .unwrap();
        assert_eq!(fake.id(), real.id());

        let result = check_device(real.id(), start(&fake), TIMEOUT);
        assert!(matches!(result, Err(CheckError::WrongKey)), "{result:?}");
    }

    #[test]
    fn closed_port_is_unreachable() {
        // Der Port ist belegt, aber niemand nimmt dort an. Ein freigegebener Port
        // könnte schon einem anderen Test gehören.
        let listener = TcpListener::bind(localhost()).unwrap();
        let taken = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let address = taken.local_addr().unwrap();
        let result = check_device(new_identity().id(), address, TIMEOUT);
        assert!(
            matches!(result, Err(CheckError::Unreachable(_))),
            "{result:?}"
        );
    }

    #[test]
    fn other_protocol_is_not_a_device() {
        let listener = TcpListener::bind(localhost()).unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // Erst lesen: Ungelesene Daten beim Schließen brächen die Verbindung ab.
            let _ = stream.read(&mut [0; 4096]);
            stream
                .write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")
                .unwrap();
        });
        let result = check_device(new_identity().id(), address, TIMEOUT);
        assert!(matches!(result, Err(CheckError::Protocol(_))), "{result:?}");
    }

    #[test]
    fn slow_peer_cannot_hold_us_up() {
        let listener = TcpListener::bind(localhost()).unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // Kopf einer langen TLS-Nachricht, danach nur noch einzelne Bytes.
            let _ = stream.write_all(&[22, 3, 3, 0x40, 0]);
            while stream.write_all(&[2]).is_ok() {
                thread::sleep(Duration::from_millis(50));
            }
        });
        let started = Instant::now();
        let result = check_device(new_identity().id(), address, Duration::from_millis(400));
        assert!(
            matches!(result, Err(CheckError::Unreachable(_))),
            "{result:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
