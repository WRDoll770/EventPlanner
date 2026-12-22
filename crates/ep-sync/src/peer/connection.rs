//! Die Seite von Server 1 auf der Leitung zu Server 2.

use std::{error::Error, fmt};

use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

use super::{FirstMessage, PATH, Part, SecondMessage};
use crate::client::{
    BadAddress, SEND_TIMEOUT, SETUP_TIMEOUT, SILENCE_TIMEOUT, Socket, SocketAddress as Address,
    open_socket,
};

/// Bringt eine Adresse in die Schreibweise für die Serverliste. Sie muss mit
/// `https://` beginnen oder auf den eigenen Rechner zeigen.
pub fn normalize_address(text: &str) -> Result<String, BadAddress> {
    Address::parse(text)?;
    Ok(text.trim().trim_end_matches('/').to_ascii_lowercase())
}

/// Verbindet sich mit dem Server unter dieser Adresse. Wer dort antwortet, muss
/// danach erst geprüft werden.
pub async fn connect(address: &str) -> Result<(PeerSender, PeerReceiver), ConnectError> {
    let address = Address::with_path(address, PATH).map_err(|error| ConnectError(error.into()))?;
    let socket = timeout(SETUP_TIMEOUT, open_socket(&address, None))
        .await
        .map_err(|error| ConnectError(error.into()))?
        .map_err(ConnectError)?;
    let (sink, stream) = socket.split();
    Ok((PeerSender(sink), PeerReceiver(stream)))
}

/// Der andere Server ist nicht erreichbar.
#[derive(Debug)]
pub struct ConnectError(Box<dyn Error + Send + Sync>);

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Der andere Server ist nicht erreichbar")
    }
}

impl Error for ConnectError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.0.as_ref())
    }
}

/// Die Verbindung ist abgebrochen, verstummt oder nicht mehr verständlich.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lost;

impl fmt::Display for Lost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Die Verbindung zum anderen Server ist abgebrochen")
    }
}

impl Error for Lost {}

pub struct PeerSender(SplitSink<Socket, Message>);

impl PeerSender {
    pub async fn send(&mut self, message: &FirstMessage) -> Result<(), Lost> {
        self.send_raw(Message::text(message.to_json())).await
    }

    pub async fn send_part(&mut self, part: &Part) -> Result<(), Lost> {
        self.send_raw(Message::binary(part.encode())).await
    }

    /// Ein Lebenszeichen. Der andere Server antwortet von selbst.
    pub async fn ping(&mut self) -> Result<(), Lost> {
        self.send_raw(Message::Ping(Vec::new().into())).await
    }

    async fn send_raw(&mut self, message: Message) -> Result<(), Lost> {
        timeout(SEND_TIMEOUT, self.0.send(message))
            .await
            .map_err(|_| Lost)?
            .map_err(|_| Lost)
    }
}

/// Was von Server 2 ankommt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecondFrame {
    Message(Box<SecondMessage>),
    /// Antwort auf [`FirstMessage::PartWanted`].
    Part(Part),
}

pub struct PeerReceiver(SplitStream<Socket>);

impl PeerReceiver {
    /// Wartet auf die nächste Nachricht, solange noch keine Dateien kommen dürfen.
    pub async fn receive(&mut self) -> Result<SecondMessage, Lost> {
        match self.receive_frame().await? {
            SecondFrame::Message(message) => Ok(*message),
            SecondFrame::Part(_) => Err(Lost),
        }
    }

    /// Wartet auf die nächste Nachricht oder das nächste Stück einer Datei. Auch
    /// jedes Lebenszeichen beginnt die Frist von vorn.
    pub async fn receive_frame(&mut self) -> Result<SecondFrame, Lost> {
        loop {
            let next = timeout(SILENCE_TIMEOUT, self.0.next())
                .await
                .map_err(|_| Lost)?;
            match next {
                Some(Ok(Message::Text(text))) => {
                    return SecondMessage::from_json(&text)
                        .map(|message| SecondFrame::Message(Box::new(message)))
                        .map_err(|_| Lost);
                }
                Some(Ok(Message::Binary(frame))) => {
                    return Part::decode(&frame).map(SecondFrame::Part).ok_or(Lost);
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => return Err(Lost),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_have_one_spelling() {
        for (text, expected) in [
            (" https://S2.example.com/ ", "https://s2.example.com"),
            ("http://127.0.0.1:8081", "http://127.0.0.1:8081"),
        ] {
            assert_eq!(normalize_address(text).unwrap(), expected);
        }
        for text in ["s2.example.com", "http://s2.example.com", ""] {
            assert!(normalize_address(text).is_err(), "{text}");
        }
    }
}
