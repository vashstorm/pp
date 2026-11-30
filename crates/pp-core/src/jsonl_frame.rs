//! Pure-Rust Zstandard frame encoding and frame reading for append-only JSONL logs.
//!
//! Each record is stored as a concatenated RFC 8878 Zstandard frame whose decompressed payload is
//! one `\n`-terminated UTF-8 line.

use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek},
    os::unix::fs::FileExt,
};

use rusty_zstd::{
    CompressOptions, DecompressOptions, Decompressor, Error as ZstdError, FrameHeader, FrameKind,
    compress_into_with, get_frame_header,
};

/// Standard 4-byte Zstandard frame magic (`0xFD2FB528`, little-endian).
pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// Maximum uncompressed payload accepted or emitted for a single record frame (32 MiB).
pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;

const MAGIC_SCAN_CHUNK: usize = 64 * 1024;

/// Reusable single-record Zstd frame encoder.
#[derive(Default)]
pub struct FrameEncoder {
    output: Vec<u8>,
}

impl FrameEncoder {
    /// Creates a reusable encoder with the default Zstd compression level and content checksums.
    pub fn new() -> Self {
        Self::default()
    }

    /// Encodes one `\n`-terminated record into a single Zstd frame.
    pub fn encode(&mut self, line: &[u8]) -> io::Result<&[u8]> {
        if line.len() > MAX_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "log record exceeds maximum frame size",
            ));
        }
        if !line.ends_with(b"\n") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "framed record must end with a newline",
            ));
        }
        self.output.clear();
        compress_into_with(&mut self.output, line, CompressOptions::default())
            .map_err(io::Error::other)?;
        Ok(&self.output)
    }
}

/// Checks whether at least one complete Zstd frame exists starting at `offset` within `length`.
/// Never modifies the file descriptor's seek cursor.
pub fn has_complete_record(
    file: &File,
    offset: u64,
    length: u64,
    max_bytes: usize,
) -> io::Result<bool> {
    if offset >= length {
        return Ok(false);
    }
    let bounded = SliceAtReader {
        file,
        pos: offset,
        end: length.min(offset.saturating_add(max_bytes as u64)),
    };
    let mut reader = LineReader::new(BufReader::new(bounded));
    let mut buf = Vec::new();
    match reader.read_line(&mut buf) {
        Ok(n) => Ok(n > 0 && buf.ends_with(b"\n")),
        Err(err) if err.kind() == io::ErrorKind::InvalidData => Ok(false),
        Err(err) => Err(err),
    }
}

/// Scans forward from `from` (up to `max_scan` bytes) for the next `ZSTD_MAGIC` sequence.
/// Used to resynchronize an incremental reader after skipping a corrupt frame.
pub fn find_next_magic(
    file: &File,
    from: u64,
    length: u64,
    max_scan: usize,
) -> io::Result<Option<u64>> {
    if from >= length {
        return Ok(None);
    }
    let end = length.min(from.saturating_add(max_scan as u64));
    let mut chunk = vec![0u8; MAGIC_SCAN_CHUNK + ZSTD_MAGIC.len()];
    let mut carry = 0usize;
    let mut cursor = from;
    while cursor < end {
        let want = (end - cursor).min(MAGIC_SCAN_CHUNK as u64) as usize;
        let read = file.read_at(&mut chunk[carry..carry + want], cursor)?;
        if read == 0 {
            break;
        }
        let total = carry + read;
        let base_offset = cursor - carry as u64;
        if let Some(pos) = chunk[..total]
            .windows(ZSTD_MAGIC.len())
            .position(|w| w == ZSTD_MAGIC)
        {
            return Ok(Some(base_offset + pos as u64));
        }
        let keep = total.min(ZSTD_MAGIC.len() - 1);
        chunk.copy_within(total - keep..total, 0);
        carry = keep;
        cursor += read as u64;
    }
    Ok(None)
}

struct SliceAtReader<'a> {
    file: &'a File,
    pos: u64,
    end: u64,
}

impl Read for SliceAtReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.end || buf.is_empty() {
            return Ok(0);
        }
        let want = (self.end - self.pos).min(buf.len() as u64) as usize;
        let read = self.file.read_at(&mut buf[..want], self.pos)?;
        self.pos += read as u64;
        Ok(read)
    }
}

struct CountingReader<'a, R> {
    inner: &'a mut R,
    count: usize,
}

impl<R: Read> Read for CountingReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        self.count += read;
        Ok(read)
    }
}

/// Streaming Zstd frame reader returning one `\n`-terminated logical record per call.
///
/// Always returns the physical compressed byte count consumed from the underlying reader while
/// writing the decompressed logical `\n`-terminated record into `out`.
pub struct LineReader<R> {
    reader: R,
    compressed_block: Vec<u8>,
    decoded_block: Vec<u8>,
    offset: u64,
}

impl<R: BufRead> LineReader<R> {
    /// Creates a frame reader starting from the current stream offset.
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            compressed_block: Vec::new(),
            decoded_block: Vec::new(),
            offset: 0,
        }
    }

    /// Returns total physical bytes consumed from `reader` since creation or last `rewind`.
    pub fn position(&self) -> u64 {
        self.offset
    }

    /// Reads one logical `\n`-terminated record into `out` and returns the physical bytes consumed.
    ///
    /// Returns `Ok(0)` at clean EOF. On a truncated trailing Zstd frame, `out` will not end with
    /// `\n` while the physical byte count consumed is still returned.
    pub fn read_line(&mut self, out: &mut Vec<u8>) -> io::Result<usize> {
        out.clear();
        if self.reader.fill_buf()?.is_empty() {
            return Ok(0);
        }
        let mut counting = CountingReader {
            inner: &mut self.reader,
            count: 0,
        };
        match decode_frame(
            &mut counting,
            &mut self.compressed_block,
            &mut self.decoded_block,
            out,
        ) {
            Ok(()) => {
                if !out.ends_with(b"\n") || out[..out.len() - 1].contains(&b'\n') {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "zstd frame must contain a single newline-terminated record",
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => out.clear(),
            Err(error) => return Err(error),
        }
        let consumed = counting.count;
        self.offset += consumed as u64;
        Ok(consumed)
    }
}

impl<R: BufRead + Seek> LineReader<R> {
    /// Rewinds the underlying reader to byte 0 and resets position tracking.
    pub fn rewind(&mut self) -> io::Result<()> {
        self.reader.rewind()?;
        self.offset = 0;
        Ok(())
    }
}

fn decode_frame(
    reader: &mut impl Read,
    compressed_block: &mut Vec<u8>,
    decoded_block: &mut Vec<u8>,
    out: &mut Vec<u8>,
) -> io::Result<()> {
    let mut header_bytes = [0; 18];
    let (header, header_len) = read_frame_header(reader, &mut header_bytes)?;
    if header.content_size.unwrap_or(0) > MAX_FRAME_BYTES as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "zstd frame exceeds maximum record size",
        ));
    }
    let mut decoder = Decompressor::with_options(DecompressOptions {
        window_max: MAX_FRAME_BYTES as u64,
        ..DecompressOptions::default()
    });
    decoder
        .stream(&header_bytes[..header_len], &mut [], false)
        .map_err(invalid_frame)?;

    // Feed one RFC 8878 block at a time so the decoder never reads into the next frame.
    let block_max = header.block_size_max() as usize;
    decoded_block.resize(decoded_block.len().max(block_max), 0);
    loop {
        let mut block_header = [0; 4];
        reader.read_exact(&mut block_header[..3])?;
        let flags = u32::from_le_bytes(block_header);
        let block_size = (flags >> 3) as usize;
        if block_size > block_max {
            return Err(invalid_frame(ZstdError::BlockTooLarge));
        }
        let payload_len = match (flags >> 1) & 3 {
            0 | 2 => block_size,
            1 => 1, // An RLE block stores one byte regardless of its decoded size.
            _ => return Err(invalid_frame(ZstdError::ReservedBlockType)),
        };
        compressed_block.resize(3 + payload_len, 0);
        compressed_block[..3].copy_from_slice(&block_header[..3]);
        reader.read_exact(&mut compressed_block[3..])?;
        let status = decoder
            .stream(compressed_block, decoded_block, false)
            .map_err(invalid_frame)?;
        if status.output_produced > MAX_FRAME_BYTES - out.len() {
            return Err(invalid_frame(ZstdError::ContentSizeTooLarge));
        }
        out.extend_from_slice(&decoded_block[..status.output_produced]);
        if flags & 1 != 0 {
            break;
        }
    }
    let mut checksum = [0; 4];
    let trailer = if header.checksum {
        reader.read_exact(&mut checksum)?;
        checksum.as_slice()
    } else {
        &[]
    };
    let status = decoder
        .stream(trailer, &mut [], true)
        .map_err(invalid_frame)?;
    if !status.done {
        return Err(invalid_frame(ZstdError::Corruption));
    }
    Ok(())
}

fn read_frame_header(
    reader: &mut impl Read,
    bytes: &mut [u8; 18],
) -> io::Result<(FrameHeader, usize)> {
    let mut len = ZSTD_MAGIC.len();
    reader.read_exact(&mut bytes[..len])?;
    loop {
        match get_frame_header(&bytes[..len]) {
            Ok(FrameKind::Zstd(header)) => return Ok((header, len)),
            Ok(FrameKind::Skippable { .. }) => return Err(invalid_frame(ZstdError::BadMagic)),
            Err(ZstdError::UnexpectedEof) if len < bytes.len() => {
                reader.read_exact(&mut bytes[len..len + 1])?;
                len += 1;
            }
            Err(error) => return Err(invalid_frame(error)),
        }
    }
}

fn invalid_frame(error: ZstdError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    #[test]
    fn concatenated_legacy_and_new_frames_track_physical_bytes() {
        // Compressed with ruzstd 0.9.1 Fastest, with a checksum and no declared content size.
        let legacy_frame = [
            0x28, 0xb5, 0x2f, 0xfd, 0x04, 0x38, 0xa5, 0x01, 0x00, 0x8c, 0x01, 0x00, 0x7b, 0x22,
            0x74, 0x65, 0x78, 0x74, 0x22, 0x3a, 0x22, 0x68, 0x65, 0x6c, 0x6c, 0x6f, 0x20, 0x77,
            0x6f, 0x72, 0x6c, 0x64, 0x20, 0x22, 0x7d, 0x0a, 0x04, 0xa8, 0x10, 0xe3, 0xff, 0x3e,
            0x10, 0x7c, 0x22, 0x1f, 0x10, 0x5e, 0x18, 0x7f, 0x12, 0xff, 0x7e, 0x8d, 0xa3, 0x66,
            0x26, 0x56, 0xcf, 0xcd, 0x08, 0x07, 0x19, 0x03, 0x31,
        ];
        let legacy_line = format!("{{\"text\":\"{}\"}}\n", "hello world ".repeat(12));
        let multi_block_line = format!("{{\"pad\":\"{}\"}}\n", "abcd".repeat(100_000));
        let lines = [
            legacy_line.as_bytes(),
            b"{\"type\":\"session\",\"id\":\"abc\"}\n".as_slice(),
            b"{\"type\":\"message\",\"text\":\"hello world hello world hello world\"}\n".as_slice(),
            multi_block_line.as_bytes(),
        ];
        let mut encoder = FrameEncoder::new();
        let mut wire = legacy_frame.to_vec();
        let mut frame_lens = vec![legacy_frame.len()];
        for line in &lines[1..] {
            let encoded = encoder.encode(line).unwrap();
            assert!(encoded.starts_with(&ZSTD_MAGIC));
            frame_lens.push(encoded.len());
            wire.extend_from_slice(encoded);
        }

        // LineReader decodes concatenated frames while reporting exact physical sizes.
        let mut reader = LineReader::new(BufReader::with_capacity(7, Cursor::new(wire.as_slice())));
        let mut decoded_lines = Vec::new();
        let mut buf = Vec::new();
        for expected_len in &frame_lens {
            let read = reader.read_line(&mut buf).unwrap();
            assert_eq!(read, *expected_len);
            decoded_lines.push(buf.clone());
        }
        assert_eq!(reader.read_line(&mut buf).unwrap(), 0);
        assert_eq!(reader.position(), wire.len() as u64);
        assert_eq!(
            decoded_lines.iter().map(Vec::as_slice).collect::<Vec<_>>(),
            lines
        );

        reader.rewind().unwrap();
        assert_eq!(reader.position(), 0);
        assert_eq!(reader.read_line(&mut buf).unwrap(), frame_lens[0]);
        assert_eq!(buf, lines[0]);
    }

    #[test]
    fn truncated_zstd_tails_are_handled_safely() {
        let mut encoder = FrameEncoder::new();
        let mut buf = Vec::new();
        let f1 = encoder.encode(b"{\"ok\":true}\n").unwrap().to_vec();
        let f2 = encoder
            .encode(format!("{{\"payload\":\"{}\"}}\n", "abcd".repeat(512)).as_bytes())
            .unwrap()
            .to_vec();
        // Truncate inside magic (1 B), header (5 B), body (mid), and checksum (len - 2).
        for cut in [1, 5, f2.len() / 2, f2.len() - 2] {
            let mut truncated = f1.clone();
            truncated.extend_from_slice(&f2[..cut]);
            let mut r = LineReader::new(BufReader::new(Cursor::new(truncated.as_slice())));
            assert_eq!(r.read_line(&mut buf).unwrap(), f1.len());
            assert_eq!(buf, b"{\"ok\":true}\n");
            let tail = r.read_line(&mut buf).unwrap();
            assert_eq!(tail, cut);
            assert!(!buf.ends_with(b"\n"));
        }
    }

    #[test]
    fn rejects_oversized_frames_with_or_without_declared_size() {
        let mut declared = vec![0x28, 0xb5, 0x2f, 0xfd, 0xa0];
        declared.extend_from_slice(&(MAX_FRAME_BYTES as u32 + 1).to_le_bytes());

        // A frame with a 128 KiB window and no content size. Each four-byte RLE block
        // expands to 128 KiB, and the final raw block adds one byte over the limit.
        let mut undeclared = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x38];
        for _ in 0..MAX_FRAME_BYTES / (128 * 1024) {
            undeclared.extend_from_slice(&[0x02, 0x00, 0x10, b'x']);
        }
        undeclared.extend_from_slice(&[0x09, 0x00, 0x00, b'\n']);

        let mut out = Vec::new();
        for frame in [&declared, &undeclared] {
            let mut reader = LineReader::new(frame.as_slice());
            assert_eq!(
                reader.read_line(&mut out).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert!(out.len() <= MAX_FRAME_BYTES);
        }
    }

    #[test]
    fn corrupt_checksum_magic_and_multiline_frames_are_rejected() {
        let mut encoder = FrameEncoder::new();
        let mut frame = encoder.encode(b"{\"hello\":\"world\"}\n").unwrap().to_vec();
        // Corrupt the last byte (xxHash checksum).
        *frame.last_mut().unwrap() ^= 0xFF;
        let mut reader = LineReader::new(BufReader::new(Cursor::new(frame.as_slice())));
        let mut buf = Vec::new();
        assert_eq!(
            reader.read_line(&mut buf).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        // Corrupt frame following a valid frame (bad magic).
        let valid = encoder.encode(b"{\"first\":1}\n").unwrap().to_vec();
        let mut bad_second = valid.clone();
        bad_second.extend_from_slice(b"not-zstd-magic");
        let mut reader = LineReader::new(BufReader::new(Cursor::new(bad_second.as_slice())));
        assert_eq!(reader.read_line(&mut buf).unwrap(), valid.len());
        assert_eq!(
            reader.read_line(&mut buf).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        // A valid zstd frame containing multiple lines must be rejected by LineReader.
        let multi =
            rusty_zstd::compress_with(b"{\"a\":1}\n{\"b\":2}\n", CompressOptions::default())
                .unwrap();
        let mut reader = LineReader::new(BufReader::new(Cursor::new(multi.as_slice())));
        assert_eq!(
            reader.read_line(&mut buf).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn file_probe_and_magic_resync_do_not_disturb_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.zstd");
        let mut encoder = FrameEncoder::new();
        let f1 = encoder.encode(b"{\"seq\":1}\n").unwrap().to_vec();
        let f2 = encoder.encode(b"{\"seq\":2}\n").unwrap().to_vec();
        {
            let mut file = File::create(&path).unwrap();
            file.write_all(&f1).unwrap();
            file.write_all(b"garbage").unwrap();
            file.write_all(&f2[..3]).unwrap();
        }
        let file = File::open(&path).unwrap();
        let len = file.metadata().unwrap().len();
        assert!(has_complete_record(&file, 0, len, MAX_FRAME_BYTES).unwrap());
        assert!(!has_complete_record(&file, (f1.len() + 7) as u64, len, MAX_FRAME_BYTES).unwrap());
        assert_eq!(
            find_next_magic(&file, f1.len() as u64, len, 1024).unwrap(),
            None
        );

        {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            file.write_all(&f2[3..]).unwrap();
        }
        let file = File::open(&path).unwrap();
        let len = file.metadata().unwrap().len();
        let resync = find_next_magic(&file, f1.len() as u64, len, 1024).unwrap();
        assert_eq!(resync, Some((f1.len() + 7) as u64));
        assert!(has_complete_record(&file, resync.unwrap(), len, MAX_FRAME_BYTES).unwrap());
    }
}
