//! Verschlüsselte Verbindung zwischen zwei Apps, die nur den Link eines Tempshares
//! gemeinsam kennen.
//!
//! Beide beweisen dabei, dass sie ihn haben, siehe [`ShareKeys`]. Wer mitliest, sieht
//! weder Inhalt noch Dateinamen noch den Link.

use std::{io, sync::Arc};

use ep_sync::{
    PublicKey,
    temp_share::{Link, ShareKeys},
};
use rustls::{ClientConfig, server::Acceptor};
use tokio::net::TcpStream;
use tokio_rustls::{LazyConfigAcceptor, server::TlsStream};

use crate::{
    Identity,
    handshake::client_config,
    link::{peer_key, server_config},
};

/// Nimmt die Verbindung eines Empfängers an, wenn er einen von `links` kennt. Eine
/// Frist setzt der Aufrufer.
pub async fn accept_recipient(
    stream: TcpStream,
    links: impl IntoIterator<Item = Link>,
) -> io::Result<TlsStream<TcpStream>> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let start = LazyConfigAcceptor::new(Acceptor::default(), stream).await?;
    let name = start.client_hello().server_name().map(str::to_owned);
    let keys = links
        .into_iter()
        .map(ShareKeys::new)
        .find(|keys| Some(&keys.name) == name.as_ref())
        .ok_or_else(denied)?;
    let config = server_config(&identity(&keys.sender)?)?;
    let stream = start.into_stream(Arc::new(config)).await?;
    if peer_key(stream.get_ref().1.peer_certificates()) == Some(keys.recipient.public()) {
        Ok(stream)
    } else {
        Err(denied())
    }
}

/// Einstellungen, um sich als Empfänger mit dem Absender zu `keys` zu verbinden. Als
/// Name des Servers gehört [`ShareKeys::name`] dazu.
pub fn recipient_config(keys: &ShareKeys) -> io::Result<ClientConfig> {
    let sender: PublicKey = keys.sender.public();
    let own = identity(&keys.recipient)?;
    let mut config = client_config(Some(sender.id()), &own).map_err(io::Error::other)?;
    config.enable_sni = true;
    Ok(config)
}

fn identity(key: &ep_sync::SecretKey) -> io::Result<Identity> {
    Identity::from_secret_key(key).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use ep_sync::temp_share::ShareKey;
    use rustls::pki_types::ServerName;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    use tokio_rustls::TlsConnector;

    use super::*;

    fn link(number: u8) -> Link {
        ShareKey::from_bytes([number; 32]).link()
    }

    /// Verbindet einen Empfänger, der sich mit `keys` ausweist, mit einem Absender, der
    /// `offered` teilt. Liefert, was beim Empfänger ankommt.
    async fn meet(keys: ShareKeys, offered: Vec<Link>) -> io::Result<String> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let sending = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let mut stream = accept_recipient(stream, offered).await?;
            stream.write_all(b"Hallo").await?;
            stream.shutdown().await
        });
        let config = Arc::new(recipient_config(&keys)?);
        let name = ServerName::try_from(keys.name).unwrap();
        let stream = TcpStream::connect(address).await?;
        let mut text = String::new();
        let receiving = async {
            let mut stream = TlsConnector::from(config).connect(name, stream).await?;
            stream.read_to_string(&mut text).await
        };
        let received = receiving.await;
        sending.await.unwrap()?;
        received?;
        Ok(text)
    }

    #[tokio::test]
    async fn both_sides_know_the_link() {
        let offered = vec![link(1), link(2)];
        let text = meet(ShareKeys::new(link(2)), offered).await.unwrap();
        assert_eq!(text, "Hallo");
    }

    #[tokio::test]
    async fn an_unknown_link_gets_nothing() {
        for offered in [vec![], vec![link(1)]] {
            assert!(meet(ShareKeys::new(link(2)), offered).await.is_err());
        }
    }

    #[tokio::test]
    async fn the_name_alone_is_not_enough() {
        // Den Namen sieht jeder, der mitliest.
        let overheard = ShareKeys::new(link(1)).name;
        // Ein Empfänger ohne den Link.
        let mut recipient = ShareKeys::new(link(1));
        recipient.recipient = ShareKeys::new(link(2)).recipient;
        assert!(meet(recipient, vec![link(1)]).await.is_err());
        // Ein Absender ohne den Link: Sein Schlüssel passt nicht zu dem erwarteten.
        let mut wanted = ShareKeys::new(link(2));
        wanted.name = overheard;
        assert!(meet(wanted, vec![link(1)]).await.is_err());
    }
}
