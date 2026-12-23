//! Nachrichten im lokalen Netz: vier Bytes Länge, danach der Text.
//!
//! Gelesen wird nie weiter als bis zum Ende der Nachricht. Nach dem Beitritt gehört
//! alles Weitere schon dem Abgleich.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub async fn write(
    stream: &mut (impl AsyncWrite + Unpin),
    text: &str,
    limit: usize,
) -> io::Result<()> {
    let length = u32::try_from(text.len())
        .ok()
        .filter(|_| text.len() <= limit)
        .ok_or_else(too_long)?;
    // Zusammen, damit nicht zwei Pakete daraus werden.
    let message = [&length.to_be_bytes()[..], text.as_bytes()].concat();
    stream.write_all(&message).await?;
    stream.flush().await
}

pub async fn read(stream: &mut (impl AsyncRead + Unpin), limit: usize) -> io::Result<Vec<u8>> {
    let length = stream.read_u32().await?;
    let length = usize::try_from(length)
        .ok()
        .filter(|length| *length <= limit)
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
        write(&mut stream, "eins", 4).await.unwrap();
        stream.extend_from_slice(b"danach");

        let mut rest = stream.as_slice();
        assert_eq!(read(&mut rest, 4).await.unwrap(), b"eins");
        assert_eq!(rest, b"danach");
    }

    #[tokio::test]
    async fn refuses_long_and_incomplete_messages() {
        let mut stream = Vec::new();
        let long = "x".repeat(11);
        assert!(write(&mut stream, &long, 10).await.is_err());
        assert!(stream.is_empty());

        let announced = 11_u32.to_be_bytes();
        let error = read(&mut announced.as_slice(), 10).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        let error = read(&mut &[0, 0, 0, 5, b'x'][..], 10).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }
}
