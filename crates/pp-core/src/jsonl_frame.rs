//! Pure-Rust Zstandard frame encoding and frame reading for append-only JSONL logs.
//!
//! Each record is stored as a concatenated RFC 8878 Zstandard frame whose decompressed payload is
//! one `\n`-terminated UTF-8 line.

use std::{
    error::Error as StdError,
    fs::File,
    io::{self, BufRead, BufReader, Cursor, Read, Seek},
    os::unix::fs::FileExt,
};

use ruzstd::{
    decoding::{BlockDecodingStrategy, FrameDecoder, errors::FrameDecoderError},
    encoding::{CompressionLevel, FrameCompressor, MatchGeneratorDriver},
};

/// Standard 4-byte Zstandard frame magic (`0xFD2FB528`, little-endian).
pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// Maximum uncompressed payload accepted or emitted for a single record frame (32 MiB).
pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;

const DECODE_CHUNK_BYTES: usize = 64 * 1024;
const MAGIC_SCAN_CHUNK: usize = 64 * 1024;

/// Reusable single-record Zstd frame encoder.
pub struct FrameEncoder {
    compressor: FrameCompressor<Cursor<Vec<u8>>, Vec<u8>, MatchGeneratorDriver>,
    output: Vec<u8>,
}

impl Default for FrameEncoder {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameEncoder {
    /// Creates a reusable encoder configured with pure-Rust fast Zstd compression.
    pub fn new() -> Self {
        let mut compressor = FrameCompressor::new(CompressionLevel::Fastest);
        compressor.set_source(Cursor::new(Vec::new()));
        compressor.set_drain(Vec::new());
        Self {
            compressor,
            output: Vec::new(),
        }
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
        let mut source = self
            .compressor
            .take_source()
            .unwrap_or_else(|| Cursor::new(Vec::new()));
        let src_vec = source.get_mut();
        src_vec.clear();
        src_vec.extend_from_slice(line);
        source.set_position(0);
        self.compressor.set_source(source);

        self.output.clear();
        let drain = std::mem::take(&mut self.output);
        self.compressor.set_drain(drain);
        self.compressor.compress();
        self.output = self.compressor.take_drain().unwrap_or_default();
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
    decoder: Option<FrameDecoder>,
    offset: u64,
}

impl<R: BufRead> LineReader<R> {
    /// Creates a frame reader starting from the current stream offset.
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            decoder: None,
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
        self.read_zstd_frame(out)
    }

    fn read_zstd_frame(&mut self, out: &mut Vec<u8>) -> io::Result<usize> {
        if self.reader.fill_buf()?.is_empty() {
            return Ok(0);
        }
        let decoder = self.decoder.get_or_insert_with(|| {
            let mut dec = FrameDecoder::new();
            dec.set_max_window_size(MAX_FRAME_BYTES as u64);
            dec
        });

        let mut counting = CountingReader {
            inner: &mut self.reader,
            count: 0,
        };
        if let Err(err) = decoder.reset(&mut counting) {
            return map_decoder_error(err, counting.count, out, &mut self.offset);
        }
        let declared = decoder.content_size();
        if declared > MAX_FRAME_BYTES as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "zstd frame exceeds maximum record size",
            ));
        }
        let mut chunk = [0u8; 8192];
        loop {
            if !decoder.is_finished()
                && let Err(err) = decoder.decode_blocks(
                    &mut counting,
                    BlockDecodingStrategy::UptoBytes(DECODE_CHUNK_BYTES),
                )
            {
                return map_decoder_error(err, counting.count, out, &mut self.offset);
            }
            while decoder.can_collect() > 0 {
                let n = decoder.read(&mut chunk)?;
                if n == 0 {
                    break;
                }
                if out.len().saturating_add(n) > MAX_FRAME_BYTES {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "zstd frame output exceeds maximum record size",
                    ));
                }
                out.extend_from_slice(&chunk[..n]);
            }
            if decoder.is_finished() && decoder.can_collect() == 0 {
                break;
            }
        }
        if let (Some(expected), Some(actual)) = (
            decoder.get_checksum_from_data(),
            decoder.get_calculated_checksum(),
        ) && expected != actual
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "zstd frame checksum mismatch",
            ));
        }
        if !out.ends_with(b"\n") || out[..out.len() - 1].contains(&b'\n') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "zstd frame must contain a single newline-terminated record",
            ));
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

fn map_decoder_error(
    err: FrameDecoderError,
    consumed: usize,
    out: &mut Vec<u8>,
    offset: &mut u64,
) -> io::Result<usize> {
    let mut current: Option<&(dyn StdError + 'static)> = Some(&err);
    while let Some(source) = current {
        if let Some(io_err) = source.downcast_ref::<io::Error>() {
            if io_err.kind() == io::ErrorKind::UnexpectedEof {
                // Incomplete trailing frame: leave `out` without trailing `\n` so callers treat it
                // as an incomplete tail record and roll back to the previous complete frame.
                out.clear();
                *offset += consumed as u64;
                return Ok(consumed);
            }
            return Err(io::Error::new(io_err.kind(), io_err.to_string()));
        }
        current = source.source();
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!("invalid zstd frame: {err}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn roundtrip_single_and_concatenated_frames_tracks_physical_bytes() {
        let lines = [
            b"{\"type\":\"session\",\"id\":\"abc\"}\n".as_slice(),
            b"{\"type\":\"message\",\"text\":\"hello world hello world hello world\"}\n".as_slice(),
            format!("{{\"pad\":\"{}\"}}\n", "x".repeat(4096))
                .leak()
                .as_bytes(),
        ];
        let mut encoder = FrameEncoder::new();
        let mut wire = Vec::new();
        let mut frame_lens = Vec::new();
        for line in lines {
            let encoded = encoder.encode(line).unwrap();
            assert!(encoded.starts_with(&ZSTD_MAGIC));
            frame_lens.push(encoded.len());
            wire.extend_from_slice(encoded);
        }

        // Standard StreamingDecoder over each concatenated frame boundary also works, and our
        // LineReader decodes all concatenated frames while reporting exact physical sizes.
        let mut reader = LineReader::new(BufReader::new(Cursor::new(wire.as_slice())));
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
        let multi = ruzstd::encoding::compress_to_vec(
            b"{\"a\":1}\n{\"b\":2}\n".as_slice(),
            CompressionLevel::Fastest,
        );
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
