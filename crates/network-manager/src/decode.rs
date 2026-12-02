//! Undoing a content encoding while the body arrives.
//!
//! The engine asks every server for the plain file. A server that compresses the body anyway sends
//! something else than the file, and it is decoded here as a browser would before saving it. The
//! decoders work in place: compressed bytes in, plain bytes out into a buffer the caller owns, so
//! that a small body that expands a thousandfold still passes through a fixed amount of memory.

use flate2::{Crc, Decompress, FlushDecompress, Status};

/// The longest gzip header accepted. A real one is ten bytes plus, at most, a file name.
const MAX_GZIP_HEADER: usize = 64 * 1024;

const GZIP_MAGIC: [u8; 2] = [0x1F, 0x8B];
const FLAG_HEADER_CRC: u8 = 0x02;
const FLAG_EXTRA: u8 = 0x04;
const FLAG_NAME: u8 = 0x08;
const FLAG_COMMENT: u8 = 0x10;
const FLAG_RESERVED: u8 = 0xE0;

/// Why an encoded body could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum DecodeError {
    #[error("the body is not in the gzip format")]
    NotGzip,
    #[error("the compressed data is damaged")]
    Damaged,
    #[error("the decoded data does not match its checksum")]
    Checksum,
}

/// How far one call got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Progress {
    /// Bytes of the input that were used up.
    pub consumed: usize,
    /// Bytes written to the output.
    pub produced: usize,
}

pub(crate) enum Decoder {
    Gzip(GzipDecoder),
    Deflate(DeflateDecoder),
}

impl Decoder {
    pub(crate) fn gzip() -> Self {
        Self::Gzip(GzipDecoder::new())
    }

    pub(crate) fn deflate() -> Self {
        Self::Deflate(DeflateDecoder::new())
    }

    /// Decodes as much of `input` as fits into `output`. A call that neither consumes nor produces
    /// anything means the decoder is waiting for more input, or for room in the output.
    pub(crate) fn decode(&mut self, input: &[u8], output: &mut [u8]) -> Result<Progress, DecodeError> {
        match self {
            Self::Gzip(decoder) => decoder.decode(input, output),
            Self::Deflate(decoder) => decoder.decode(input, output),
        }
    }

    /// Whether the encoded stream has come to its proper end. A body that stops before that was cut
    /// short.
    pub(crate) fn is_complete(&self) -> bool {
        match self {
            Self::Gzip(decoder) => decoder.state == GzipState::Done,
            Self::Deflate(decoder) => decoder.state == DeflateState::Done,
        }
    }
}

/// Runs the inflater once and reports what it used and made.
fn inflate(
    inflater: &mut Decompress,
    input: &[u8],
    output: &mut [u8],
) -> Result<(usize, usize, Status), DecodeError> {
    let in_before = inflater.total_in();
    let out_before = inflater.total_out();
    let status = inflater
        .decompress(input, output, FlushDecompress::None)
        .map_err(|_| DecodeError::Damaged)?;
    let used = usize::try_from(inflater.total_in() - in_before).map_err(|_| DecodeError::Damaged)?;
    let made = usize::try_from(inflater.total_out() - out_before).map_err(|_| DecodeError::Damaged)?;
    Ok((used, made, status))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GzipState {
    Header,
    Body,
    Trailer,
    Done,
}

/// The gzip format (RFC 1952): a header, a deflate stream, and a checksum with the length.
pub(crate) struct GzipDecoder {
    state: GzipState,
    /// Header or trailer bytes collected so far.
    collected: Vec<u8>,
    inflater: Decompress,
    checksum: Crc,
}

impl GzipDecoder {
    fn new() -> Self {
        Self {
            state: GzipState::Header,
            collected: Vec::new(),
            inflater: Decompress::new(false),
            checksum: Crc::new(),
        }
    }

    fn decode(&mut self, input: &[u8], output: &mut [u8]) -> Result<Progress, DecodeError> {
        let mut consumed = 0;
        let mut produced = 0;
        loop {
            match self.state {
                GzipState::Header => {
                    let Some(byte) = input.get(consumed) else { break };
                    self.collected.push(*byte);
                    consumed += 1;
                    if header_is_complete(&self.collected)? {
                        self.collected.clear();
                        self.state = GzipState::Body;
                    } else if self.collected.len() > MAX_GZIP_HEADER {
                        return Err(DecodeError::Damaged);
                    }
                }
                GzipState::Body => {
                    if produced == output.len() {
                        break;
                    }
                    let (used, made, status) =
                        inflate(&mut self.inflater, &input[consumed..], &mut output[produced..])?;
                    self.checksum.update(&output[produced..produced + made]);
                    consumed += used;
                    produced += made;
                    if status == Status::StreamEnd {
                        self.state = GzipState::Trailer;
                    } else if used == 0 && made == 0 {
                        break;
                    }
                }
                GzipState::Trailer => {
                    let Some(byte) = input.get(consumed) else { break };
                    self.collected.push(*byte);
                    consumed += 1;
                    if let [c0, c1, c2, c3, s0, s1, s2, s3] = self.collected[..] {
                        let checksum = u32::from_le_bytes([c0, c1, c2, c3]);
                        let length = u32::from_le_bytes([s0, s1, s2, s3]);
                        if checksum != self.checksum.sum() || length != self.checksum.amount() {
                            return Err(DecodeError::Checksum);
                        }
                        self.collected.clear();
                        self.state = GzipState::Done;
                    }
                }
                GzipState::Done => {
                    let Some(byte) = input.get(consumed) else { break };
                    if *byte == GZIP_MAGIC[0] {
                        // Another member follows; its content continues the file.
                        self.inflater.reset(false);
                        self.checksum.reset();
                        self.state = GzipState::Header;
                    } else {
                        // Anything else after the end is ignored, as browsers do.
                        consumed = input.len();
                        break;
                    }
                }
            }
        }
        Ok(Progress { consumed, produced })
    }
}

/// Whether `header` holds a whole gzip header. An error when it cannot be the start of one.
fn header_is_complete(header: &[u8]) -> Result<bool, DecodeError> {
    for (position, expected) in [GZIP_MAGIC[0], GZIP_MAGIC[1], 8].into_iter().enumerate() {
        match header.get(position) {
            None => return Ok(false),
            Some(byte) if *byte != expected => return Err(DecodeError::NotGzip),
            Some(_) => {}
        }
    }
    let Some(flags) = header.get(3).copied() else {
        return Ok(false);
    };
    if flags & FLAG_RESERVED != 0 {
        return Err(DecodeError::NotGzip);
    }
    // Ten fixed bytes: magic, method, flags, time, extra flags, operating system.
    let mut position = 10;
    if flags & FLAG_EXTRA != 0 {
        let (Some(low), Some(high)) = (header.get(position), header.get(position + 1)) else {
            return Ok(false);
        };
        position += 2 + usize::from(u16::from_le_bytes([*low, *high]));
    }
    for flag in [FLAG_NAME, FLAG_COMMENT] {
        if flags & flag != 0 {
            // A text that ends with a zero byte.
            let Some(rest) = header.get(position..) else {
                return Ok(false);
            };
            let Some(end) = rest.iter().position(|byte| *byte == 0) else {
                return Ok(false);
            };
            position += end + 1;
        }
    }
    if flags & FLAG_HEADER_CRC != 0 {
        position += 2;
    }
    Ok(header.len() >= position)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeflateState {
    /// Waiting for the first two bytes, which tell the two formats apart.
    Sniffing,
    /// Feeding the bytes that were held back for sniffing.
    Replaying {
        fed: usize,
    },
    Running,
    Done,
}

/// `Content-Encoding: deflate`: the zlib format (RFC 1950) by definition, and a bare deflate stream
/// (RFC 1951) from the servers that took the name literally. Browsers accept both, so both are
/// accepted here.
pub(crate) struct DeflateDecoder {
    state: DeflateState,
    first_bytes: Vec<u8>,
    inflater: Decompress,
}

impl DeflateDecoder {
    fn new() -> Self {
        Self {
            state: DeflateState::Sniffing,
            first_bytes: Vec::with_capacity(2),
            inflater: Decompress::new(true),
        }
    }

    fn decode(&mut self, input: &[u8], output: &mut [u8]) -> Result<Progress, DecodeError> {
        let mut consumed = 0;
        let mut produced = 0;
        loop {
            match self.state {
                DeflateState::Sniffing => {
                    let Some(byte) = input.get(consumed) else { break };
                    self.first_bytes.push(*byte);
                    consumed += 1;
                    if let [first, second] = self.first_bytes[..] {
                        self.inflater = Decompress::new(is_zlib_header(first, second));
                        self.state = DeflateState::Replaying { fed: 0 };
                    }
                }
                DeflateState::Replaying { fed } => {
                    if produced == output.len() {
                        break;
                    }
                    let (used, made, status) = inflate(
                        &mut self.inflater,
                        &self.first_bytes[fed..],
                        &mut output[produced..],
                    )?;
                    produced += made;
                    self.state = if status == Status::StreamEnd {
                        DeflateState::Done
                    } else if fed + used == self.first_bytes.len() {
                        DeflateState::Running
                    } else if used == 0 && made == 0 {
                        // Two bytes that the inflater will not take are not a deflate stream.
                        return Err(DecodeError::Damaged);
                    } else {
                        DeflateState::Replaying { fed: fed + used }
                    };
                }
                DeflateState::Running => {
                    if produced == output.len() {
                        break;
                    }
                    let (used, made, status) =
                        inflate(&mut self.inflater, &input[consumed..], &mut output[produced..])?;
                    consumed += used;
                    produced += made;
                    if status == Status::StreamEnd {
                        self.state = DeflateState::Done;
                    } else if used == 0 && made == 0 {
                        break;
                    }
                }
                DeflateState::Done => {
                    consumed = input.len();
                    break;
                }
            }
        }
        Ok(Progress { consumed, produced })
    }
}

/// A zlib stream starts with a two-byte header that names deflate with a window of at most 32 KiB,
/// asks for no preset dictionary, and is a multiple of 31 when read as one number.
fn is_zlib_header(first: u8, second: u8) -> bool {
    first & 0x0F == 8
        && first >> 4 <= 7
        && second & 0x20 == 0
        && u16::from_be_bytes([first, second]).is_multiple_of(31)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use flate2::Compression;
    use proptest::prelude::*;
    use test_support::encoding::{gzip, raw_deflate, zlib};

    use super::*;

    /// Feeds `encoded` in pieces of `piece` bytes and collects the output through a buffer of
    /// `room` bytes. Returns the decoded bytes and whether the stream came to its end.
    fn decode_all(
        mut decoder: Decoder,
        encoded: &[u8],
        piece: usize,
        room: usize,
    ) -> Result<(Vec<u8>, bool), DecodeError> {
        let mut decoded = Vec::new();
        let mut output = vec![0_u8; room];
        for chunk in encoded.chunks(piece.max(1)) {
            let mut rest = chunk;
            loop {
                let progress = decoder.decode(rest, &mut output)?;
                decoded.extend_from_slice(&output[..progress.produced]);
                rest = &rest[progress.consumed..];
                if progress.consumed == 0 && progress.produced == 0 {
                    assert!(
                        rest.is_empty(),
                        "the decoder stopped with input left and room in the output"
                    );
                    break;
                }
            }
        }
        // Whatever the decoder still holds comes out without further input.
        loop {
            let progress = decoder.decode(&[], &mut output)?;
            decoded.extend_from_slice(&output[..progress.produced]);
            if progress.produced == 0 {
                break;
            }
        }
        Ok((decoded, decoder.is_complete()))
    }

    fn sample(length: usize) -> Vec<u8> {
        // Compressible, but not trivially so.
        (0..length)
            .map(|index| ((index / 7) ^ (index % 251)) as u8)
            .collect()
    }

    #[test]
    fn decodes_gzip_whatever_the_size_of_the_pieces() {
        let plain = sample(100_000);
        let encoded = gzip(&plain);
        for (piece, room) in [
            (1, 1),
            (1, 4096),
            (7, 13),
            (4096, 1),
            (65_536, 65_536),
            (encoded.len(), 100),
        ] {
            let (decoded, complete) = decode_all(Decoder::gzip(), &encoded, piece, room).unwrap();
            assert!(complete, "piece {piece}, room {room}");
            assert_eq!(decoded, plain, "piece {piece}, room {room}");
        }
    }

    #[test]
    fn decodes_both_meanings_of_deflate() {
        let plain = sample(50_000);
        for encoded in [zlib(&plain), raw_deflate(&plain)] {
            for (piece, room) in [(1, 1), (3, 4096), (4096, 7), (encoded.len(), 4096)] {
                let (decoded, complete) = decode_all(Decoder::deflate(), &encoded, piece, room).unwrap();
                assert!(complete, "piece {piece}, room {room}");
                assert_eq!(decoded, plain, "piece {piece}, room {room}");
            }
        }
    }

    #[test]
    fn decodes_an_empty_file() {
        assert_eq!(
            decode_all(Decoder::gzip(), &gzip(b""), 1, 16).unwrap(),
            (Vec::new(), true)
        );
        assert_eq!(
            decode_all(Decoder::deflate(), &zlib(b""), 1, 16).unwrap(),
            (Vec::new(), true)
        );
        assert_eq!(
            decode_all(Decoder::deflate(), &raw_deflate(b""), 1, 16).unwrap(),
            (Vec::new(), true)
        );
    }

    #[test]
    fn reads_every_optional_part_of_a_gzip_header() {
        let plain = sample(3_000);
        let mut encoder = flate2::GzBuilder::new()
            .filename("original name.txt")
            .comment("a comment")
            .extra(vec![1, 2, 3, 4, 5])
            .write(Vec::new(), Compression::default());
        encoder.write_all(&plain).unwrap();
        let encoded = encoder.finish().unwrap();
        assert_ne!(encoded[3], 0, "the header was meant to carry optional fields");

        for piece in [1, 5, encoded.len()] {
            let (decoded, complete) = decode_all(Decoder::gzip(), &encoded, piece, 512).unwrap();
            assert!(complete);
            assert_eq!(decoded, plain);
        }
    }

    #[test]
    fn joins_members_that_follow_each_other_and_ignores_what_is_not_one() {
        let mut encoded = gzip(b"first part, ");
        encoded.extend(gzip(b"second part"));
        let (decoded, complete) = decode_all(Decoder::gzip(), &encoded, 3, 64).unwrap();
        assert!(complete);
        assert_eq!(decoded, b"first part, second part");

        let mut padded = gzip(b"content");
        padded.extend([0_u8; 16]);
        let (decoded, complete) = decode_all(Decoder::gzip(), &padded, 5, 64).unwrap();
        assert!(complete);
        assert_eq!(decoded, b"content");
    }

    #[test]
    fn a_body_that_stops_early_is_not_complete() {
        let plain = sample(20_000);
        let encoded = gzip(&plain);
        for keep in [
            0,
            1,
            5,
            10,
            encoded.len() / 2,
            encoded.len() - 8,
            encoded.len() - 1,
        ] {
            let (decoded, complete) = decode_all(Decoder::gzip(), &encoded[..keep], 64, 4096).unwrap();
            assert!(!complete, "{keep} bytes were taken for a whole stream");
            assert!(decoded.len() <= plain.len());
            assert_eq!(decoded, plain[..decoded.len()]);
        }
        let encoded = zlib(&plain);
        let (_, complete) = decode_all(Decoder::deflate(), &encoded[..encoded.len() / 2], 64, 4096).unwrap();
        assert!(!complete);
    }

    #[test]
    fn damage_is_noticed() {
        let plain = sample(20_000);
        let mut encoded = gzip(&plain);

        // A wrong checksum at the end.
        let last = encoded.len() - 5;
        encoded[last] ^= 0xFF;
        assert_eq!(
            decode_all(Decoder::gzip(), &encoded, 512, 4096),
            Err(DecodeError::Checksum)
        );

        // Not gzip at all.
        assert_eq!(
            decode_all(Decoder::gzip(), b"<html>not compressed</html>", 4, 64),
            Err(DecodeError::NotGzip)
        );
        // Reserved header flags.
        let mut reserved = gzip(b"x");
        reserved[3] = 0x80;
        assert_eq!(
            decode_all(Decoder::gzip(), &reserved, 4, 64),
            Err(DecodeError::NotGzip)
        );

        // Compressed data that is not deflate.
        let mut broken = gzip(&plain);
        for byte in &mut broken[10..40] {
            *byte = 0xFF;
        }
        assert_eq!(
            decode_all(Decoder::gzip(), &broken, 512, 4096),
            Err(DecodeError::Damaged)
        );
        assert!(decode_all(Decoder::deflate(), &[0xFF; 64], 8, 64).is_err());
    }

    #[test]
    fn a_header_without_an_end_is_refused_once_it_is_too_long() {
        // A file name that never ends.
        let mut endless = vec![0x1F, 0x8B, 8, FLAG_NAME, 0, 0, 0, 0, 0, 0];
        endless.extend(std::iter::repeat_n(b'a', MAX_GZIP_HEADER + 10));
        assert_eq!(
            decode_all(Decoder::gzip(), &endless, 4096, 64),
            Err(DecodeError::Damaged)
        );
    }

    #[test]
    fn tells_a_zlib_header_from_other_bytes() {
        assert!(is_zlib_header(0x78, 0x9C));
        assert!(is_zlib_header(0x78, 0x01));
        assert!(is_zlib_header(0x78, 0xDA));
        assert!(!is_zlib_header(0x78, 0x9D));
        assert!(!is_zlib_header(0x1F, 0x8B));
        assert!(!is_zlib_header(0x88, 0x1C));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn decodes_back_what_was_encoded(plain in proptest::collection::vec(any::<u8>(), 0..5_000), piece in 1_usize..200, room in 1_usize..300) {
            let (decoded, complete) = decode_all(Decoder::gzip(), &gzip(&plain), piece, room).unwrap();
            prop_assert!(complete);
            prop_assert_eq!(&decoded, &plain);

            let (decoded, complete) = decode_all(Decoder::deflate(), &zlib(&plain), piece, room).unwrap();
            prop_assert!(complete);
            prop_assert_eq!(&decoded, &plain);
        }

        #[test]
        fn never_panics_on_arbitrary_input(bytes in proptest::collection::vec(any::<u8>(), 0..2_000), piece in 1_usize..100) {
            let _ = decode_all(Decoder::gzip(), &bytes, piece, 64);
            let _ = decode_all(Decoder::deflate(), &bytes, piece, 64);
        }
    }
}
