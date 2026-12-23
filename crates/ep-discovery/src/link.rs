//! Verschlüsselte Verbindung, bei der beide Seiten ihren Schlüssel beweisen.

use std::{io, net::SocketAddr, sync::Arc};

use ep_sync::PublicKey;
use rustls::{
    CertificateError, DigitallySignedStruct, DistinguishedName, ServerConfig, SignatureScheme,
    client::danger::HandshakeSignatureValid,
    crypto::{CryptoProvider, aws_lc_rs},
    pki_types::{CertificateDer, UnixTime},
    server::{
        AlwaysResolvesServerRawPublicKeys, NoServerSessionStorage,
        danger::{ClientCertVerified, ClientCertVerifier},
    },
    version::TLS13,
};
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, TlsConnector, client, server};

use crate::{
    CheckError, Identity,
    handshake::{client_config, unused_name, verify_raw_key_signature},
};

/// Verbindet sich nur mit dem Gerät, das den geheimen Schlüssel zu `expected` hat.
/// Eine Frist setzt der Aufrufer.
pub async fn connect(
    address: SocketAddr,
    own: &Identity,
    expected: PublicKey,
) -> Result<client::TlsStream<TcpStream>, CheckError> {
    // Die Kennung ist nur der Anfang einer Prüfsumme. Hier zählt der ganze Schlüssel.
    match connect_to(address, own, Some(expected)).await? {
        (stream, key) if key == expected => Ok(stream),
        _ => Err(CheckError::WrongKey),
    }
}

/// Verbindet sich mit irgendeinem Gerät und liefert den Schlüssel, den es bewiesen hat.
/// Wem er gehört, muss der Aufrufer prüfen. Eine Frist setzt er auch.
pub async fn connect_to_any(
    address: SocketAddr,
    own: &Identity,
) -> Result<(client::TlsStream<TcpStream>, PublicKey), CheckError> {
    connect_to(address, own, None).await
}

async fn connect_to(
    address: SocketAddr,
    own: &Identity,
    expected: Option<PublicKey>,
) -> Result<(client::TlsStream<TcpStream>, PublicKey), CheckError> {
    let id = expected.map(PublicKey::id);
    let config = client_config(id, own).map_err(CheckError::Protocol)?;
    let stream = TcpStream::connect(address)
        .await
        .map_err(CheckError::Unreachable)?;
    // Der Abgleich schickt viele kleine Nachrichten.
    stream.set_nodelay(true).map_err(CheckError::Unreachable)?;
    let stream = TlsConnector::from(Arc::new(config))
        .connect(unused_name(), stream)
        .await
        .map_err(CheckError::from_io)?;
    let key = peer_key(stream.get_ref().1.peer_certificates()).ok_or(CheckError::WrongKey)?;
    Ok((stream, key))
}

pub fn acceptor(own: &Identity) -> io::Result<TlsAcceptor> {
    Ok(TlsAcceptor::from(Arc::new(server_config(own)?)))
}

/// Verlangt auch von der Gegenseite einen Schlüssel.
pub fn server_config(own: &Identity) -> io::Result<ServerConfig> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let mut config = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(&[&TLS13])
        .map_err(io::Error::other)?
        .with_client_cert_verifier(Arc::new(AnyDevice { provider }))
        .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(
            own.certified_key(),
        )));
    // Eine fortgesetzte Sitzung würde den Schlüssel nicht noch einmal prüfen.
    config.send_tls13_tickets = 0;
    config.session_storage = Arc::new(NoServerSessionStorage {});
    Ok(config)
}

/// Liefert die Verbindung mit dem Schlüssel, den das Gerät bewiesen hat.
pub async fn accept(
    acceptor: &TlsAcceptor,
    stream: TcpStream,
) -> io::Result<(server::TlsStream<TcpStream>, PublicKey)> {
    stream.set_nodelay(true)?;
    let stream = acceptor.accept(stream).await?;
    let key = peer_key(stream.get_ref().1.peer_certificates())
        .ok_or_else(|| io::Error::from(io::ErrorKind::PermissionDenied))?;
    Ok((stream, key))
}

pub(crate) fn peer_key(shown: Option<&[CertificateDer<'_>]>) -> Option<PublicKey> {
    // Bei Raw Public Keys (RFC 7250) steht hier nur der öffentliche Schlüssel.
    match shown? {
        [key] => PublicKey::from_spki(key),
        _ => None,
    }
}

/// Nimmt jeden Geräteschlüssel an, wenn die Unterschrift stimmt. Wem er gehört,
/// zeigt danach der Ausweis.
#[derive(Debug)]
struct AnyDevice {
    provider: Arc<CryptoProvider>,
}

impl ClientCertVerifier for AnyDevice {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        match PublicKey::from_spki(end_entity) {
            Some(_) => Ok(ClientCertVerified::assertion()),
            None => Err(CertificateError::BadEncoding.into()),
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
        vec![SignatureScheme::ED25519]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}
