//! Nachrichten beim Beitritt: vier Bytes Länge, danach der Text.
//!
//! Gelesen wird nie weiter als bis zum Ende der Nachricht. Was danach kommt, gehört
//! schon dem Abgleich.

use std::io;

use ep_sync::join::MAX_MESSAGE;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub async fn write(stream: &mut (impl AsyncWrite + Unpin), text: &str) -> io::Result<()> {
    let length = u32::try_from(text.len())
        .ok()
        .filter(|_| text.len() <= MAX_MESSAGE)
        .ok_or_else(too_long)?;
    // Zusammen, damit nicht zwei Pakete daraus werden.
    let message = [&length.to_be_bytes()[..], text.as_bytes()].concat();
    stream.write_all(&message).await?;
    stream.flush().await
}

pub async fn read(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let length = stream.read_u32().await?;
    let length = usize::try_from(length)
        .ok()
        .filter(|length| *length <= MAX_MESSAGE)
        .ok_or_else(too_long)?;
    let mut text = vec![0; length];
    stream.read_exact(&mut text).await?;
    Ok(text)
}

fn too_long() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Nachricht zu lang")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn leaves_everything_after_the_message_untouched() {
        let mut stream = Vec::new();
        write(&mut stream, "eins").await.unwrap();
        stream.extend_from_slice(b"danach");

        let mut rest = stream.as_slice();
        assert_eq!(read(&mut rest).await.unwrap(), b"eins");
        assert_eq!(rest, b"danach");
    }

    #[tokio::test]
    async fn refuses_long_and_incomplete_messages() {
        let mut stream = Vec::new();
        let long = "x".repeat(MAX_MESSAGE + 1);
        assert!(write(&mut stream, &long).await.is_err());
        assert!(stream.is_empty());

        let announced = u32::try_from(MAX_MESSAGE + 1).unwrap().to_be_bytes();
        let error = read(&mut announced.as_slice()).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        let error = read(&mut &[0, 0, 0, 5, b'x'][..]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }
}
