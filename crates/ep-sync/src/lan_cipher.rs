//! Verschlüsselt Dateien für den temporären Server in Stücken, nach dem Verfahren STREAM
//! mit ChaCha20-Poly1305. Den Ablauf beschreibt `docs/TEMPORAERER-SERVER.md`.

use std::{error::Error, fmt, ops::Range};

use aead_stream::{NewStream, StreamBE32, StreamPrimitive};
use chacha20poly1305::ChaCha20Poly1305;

/// So viel von der Datei steckt in einem Stück, nur im letzten weniger.
pub const PIECE: u64 = 64 * 1024;
/// Um so viel ist ein Stück verschlüsselt länger.
const TAG: u64 = 16;

/// Verschlüsselt oder öffnet einen Dateiinhalt, auch ab der Mitte.
///
/// Ein Schlüssel gilt nur für einen einzigen Inhalt. Darum darf der Anfang der Nonce immer
/// gleich sein, und jedes Stück sieht bei jeder Anfrage gleich aus. Das ist nur sicher,
/// solange nie etwas anderes mit demselben Schlüssel verschlüsselt wird.
pub struct FileCipher {
    stream: StreamBE32<ChaCha20Poly1305>,
    size: u64,
    pieces: u32,
}

impl FileCipher {
    /// `size` ist die Größe der Datei ohne Verschlüsselung. `None`, wenn sie dafür zu
    /// groß ist, also ab etwa 280 Terabyte.
    pub fn new(key: &[u8; 32], size: u64) -> Option<Self> {
        Some(Self {
            stream: StreamBE32::new(key.into(), &Default::default()),
            size,
            pieces: count(size)?,
        })
    }

    /// Eine leere Datei hat ein leeres Stück, damit auch bei ihr nichts unbemerkt fehlt.
    pub const fn pieces(&self) -> u32 {
        self.pieces
    }

    /// Wo das Stück in der Datei steht.
    pub fn plain(&self, number: u32) -> Range<u64> {
        let start = u64::from(number) * PIECE;
        start.min(self.size)..(start + PIECE).min(self.size)
    }

    /// Wo das Stück in der verschlüsselten Datei steht.
    pub fn sealed(&self, number: u32) -> Range<u64> {
        let plain = self.plain(number);
        let before = u64::from(number) * TAG;
        plain.start + before..plain.end + before + TAG
    }

    /// In welchem Stück diese Stelle der verschlüsselten Datei liegt.
    pub fn piece_at(&self, sealed: u64) -> u32 {
        let number = sealed / (PIECE + TAG);
        u32::try_from(number).map_or(self.pieces - 1, |number| number.min(self.pieces - 1))
    }

    /// In welchem Stück diese Stelle der Datei liegt. Nach dem Ende ist es das letzte.
    pub fn piece_of(&self, plain: u64) -> u32 {
        let number = plain / PIECE;
        u32::try_from(number).map_or(self.pieces - 1, |number| number.min(self.pieces - 1))
    }

    /// Verschlüsselt das Stück an Ort und Stelle.
    pub fn seal(&self, number: u32, piece: &mut Vec<u8>) -> Result<(), BadPiece> {
        self.check(piece.len(), self.plain(number), number)?;
        self.stream
            .encrypt_in_place(number, self.is_last(number), &[], piece)
            .map_err(|_| BadPiece)
    }

    /// Öffnet das Stück an Ort und Stelle. Das gelingt nur an seiner richtigen Stelle.
    pub fn open(&self, number: u32, piece: &mut Vec<u8>) -> Result<(), BadPiece> {
        self.check(piece.len(), self.sealed(number), number)?;
        self.stream
            .decrypt_in_place(number, self.is_last(number), &[], piece)
            .map_err(|_| BadPiece)
    }

    const fn is_last(&self, number: u32) -> bool {
        number + 1 == self.pieces
    }

    fn check(&self, length: usize, place: Range<u64>, number: u32) -> Result<(), BadPiece> {
        let fits = number < self.pieces && length as u64 == place.end - place.start;
        fits.then_some(()).ok_or(BadPiece)
    }
}

/// So groß ist eine Datei verschlüsselt. `None`, wenn sie zu groß ist.
pub fn sealed_size(size: u64) -> Option<u64> {
    Some(size + u64::from(count(size)?) * TAG)
}

fn count(size: u64) -> Option<u32> {
    size.div_ceil(PIECE).max(1).try_into().ok()
}

/// Das Stück ist beschädigt, gehört an eine andere Stelle oder zu einer anderen Datei.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadPiece;

impl fmt::Display for BadPiece {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Ein Stück der verschlüsselten Datei stimmt nicht")
    }
}

impl Error for BadPiece {}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7; 32];

    fn cipher(size: usize) -> FileCipher {
        FileCipher::new(&KEY, size as u64).unwrap()
    }

    fn file(size: usize) -> Vec<u8> {
        (0..size).map(|place| (place % 251) as u8).collect()
    }

    fn cut(bytes: &[u8], place: Range<u64>) -> Vec<u8> {
        bytes[place.start as usize..place.end as usize].to_vec()
    }

    fn seal(file: &[u8]) -> Vec<u8> {
        let cipher = cipher(file.len());
        let mut sealed = Vec::new();
        for number in 0..cipher.pieces() {
            let mut piece = cut(file, cipher.plain(number));
            cipher.seal(number, &mut piece).unwrap();
            assert_eq!(cipher.sealed(number).start, sealed.len() as u64);
            sealed.extend(piece);
        }
        sealed
    }

    fn open(sealed: &[u8], size: usize) -> Result<Vec<u8>, BadPiece> {
        let cipher = cipher(size);
        let mut file = Vec::new();
        for number in 0..cipher.pieces() {
            let mut piece = cut(sealed, cipher.sealed(number));
            cipher.open(number, &mut piece)?;
            file.extend(piece);
        }
        Ok(file)
    }

    #[test]
    fn every_size_comes_back_unchanged() {
        const PIECE: usize = super::PIECE as usize;
        for (size, pieces) in [
            (0, 1),
            (1, 1),
            (PIECE - 1, 1),
            (PIECE, 1),
            (PIECE + 1, 2),
            (2 * PIECE, 2),
            (2 * PIECE + 5, 3),
        ] {
            let plain = file(size);
            let sealed = seal(&plain);
            assert_eq!(cipher(size).pieces(), pieces);
            assert_eq!(sealed_size(size as u64), Some(sealed.len() as u64));
            assert_eq!(sealed, seal(&plain), "jedes Mal gleich");
            assert_eq!(open(&sealed, size).unwrap(), plain);
        }
    }

    #[test]
    fn any_place_lies_in_the_piece_that_covers_it() {
        let cipher = cipher(3 * PIECE as usize - 7);
        for number in 0..3 {
            let place = cipher.sealed(number);
            assert_eq!(cipher.piece_at(place.start), number);
            assert_eq!(cipher.piece_at(place.end - 1), number);
        }
        assert_eq!(cipher.piece_at(u64::MAX), 2);
    }

    #[test]
    fn swapped_missing_and_changed_pieces_are_noticed() {
        let size = 3 * PIECE as usize;
        let sealed = seal(&file(size));
        let three = cipher(size);
        let piece = |number| cut(&sealed, three.sealed(number));

        assert_eq!(three.open(0, &mut piece(1)), Err(BadPiece));
        // Als wäre die Datei schon nach zwei Stücken zu Ende.
        let two = cipher(size - PIECE as usize);
        assert_eq!(two.open(1, &mut piece(1)), Err(BadPiece));
        let four = cipher(size + 1);
        assert_eq!(four.open(2, &mut piece(2)), Err(BadPiece));
        assert_eq!(three.open(3, &mut piece(2)), Err(BadPiece));
        let mut changed = piece(1);
        changed[9] ^= 1;
        assert_eq!(three.open(1, &mut changed), Err(BadPiece));
        let mut short = piece(2);
        short.pop();
        assert_eq!(three.open(2, &mut short), Err(BadPiece));
        let other = FileCipher::new(&[8; 32], size as u64).unwrap();
        assert_eq!(other.open(0, &mut piece(0)), Err(BadPiece));
    }

    #[test]
    fn sizes_beyond_the_counter_are_refused() {
        let largest = u64::from(u32::MAX) * PIECE;
        assert!(FileCipher::new(&KEY, largest).is_some());
        for size in [largest + 1, u64::MAX] {
            assert!(FileCipher::new(&KEY, size).is_none());
            assert_eq!(sealed_size(size), None);
        }
    }
}
