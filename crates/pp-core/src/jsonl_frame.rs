//! Pure-Rust Zstandard frame encoding, streaming decoding, layout probing, and single-frame
//! recompression for append-only JSONL logs.
//!
//! Runtime writes append concatenated RFC 8878 Zstandard frames (one `\n`-terminated UTF-8
//! record per frame). Offline maintenance (`pp gc`) can recompress multi-frame logs into a single
//! multi-record Zstd frame, and resuming an archived session appends new single-record frames onto
//! that frame. [`LineReader`] decodes all three layouts seamlessly with bounded memory.

use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::unix::fs::FileExt,
};

use rusty_zstd::{
    CompressOptions, Compressor, DecompressOptions, Decompressor, Error as ZstdError, Flush,
    FrameHeader, FrameKind, compress_into_with, compress_stream_out_size, get_frame_header,
};

/// Standard 4-byte Zstandard frame magic (`0xFD2FB528`, little-endian).
pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];

/// Maximum uncompressed payload accepted or emitted for a single logical record (32 MiB).
pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;

const MAGIC_SCAN_CHUNK: usize = 64 * 1024;

/// High-level physical frame layout detected by [`inspect_frame_layout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameLayout {
    Empty,
    SingleFrame,
    MultiFrame,
    IncompleteOrInvalid,
}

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

struct ActiveFrame {
    start_physical: u64,
    header: FrameHeader,
    decoder: Decompressor,
    block_max: usize,
    frame_finished: bool,
    pending: Vec<u8>,
    pending_pos: usize,
    yielded_lines: bool,
    logical_yielded: u64,
}

/// Streaming Zstd frame reader returning one `\n`-terminated logical record per call.
///
/// Supports concatenated single-record frames, single multi-record frames, and mixed streams
/// (e.g. an archived multi-record frame followed by appended single-record frames).
///
/// [`Self::read_line`] returns decoded logical byte counts and [`Self::position`] tracks the
/// monotonically increasing logical offset, while [`Self::physical_position`] tracks the exact
/// physical byte offset after the last completely verified Zstd frame.
pub struct LineReader<R> {
    reader: R,
    compressed_block: Vec<u8>,
    decoded_block: Vec<u8>,
    spare_pending: Vec<u8>,
    logical_offset: u64,
    physical_offset: u64,
    committed_physical_offset: u64,
    active_frame: Option<ActiveFrame>,
}

impl<R: BufRead> LineReader<R> {
    /// Creates a frame reader starting from the current stream offset.
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            compressed_block: Vec::new(),
            decoded_block: Vec::new(),
            spare_pending: Vec::new(),
            logical_offset: 0,
            physical_offset: 0,
            committed_physical_offset: 0,
            active_frame: None,
        }
    }

    /// Returns total decoded logical bytes yielded for complete records since creation or last `rewind`.
    pub fn position(&self) -> u64 {
        self.logical_offset
    }

    /// Returns physical compressed bytes consumed up to the end of the last completely verified frame.
    pub fn physical_position(&self) -> u64 {
        self.committed_physical_offset
    }

    /// Returns the physical byte offset where the current frame started (relative to stream start).
    pub fn current_frame_start(&self) -> u64 {
        self.active_frame
            .as_ref()
            .map_or(self.committed_physical_offset, |frame| frame.start_physical)
    }

    /// Returns whether the reader is currently paused mid-frame (inside a multi-record frame).
    pub fn in_frame(&self) -> bool {
        self.active_frame.is_some()
    }

    /// Returns decoded logical bytes already yielded from the active frame (`0` at a frame boundary).
    pub fn in_frame_logical_offset(&self) -> u64 {
        self.active_frame
            .as_ref()
            .map_or(0, |frame| frame.logical_yielded)
    }

    /// Reads one logical `\n`-terminated record into `out` and returns its decoded byte count.
    ///
    /// Returns `Ok(0)` at clean EOF. On a truncated trailing single-record frame, `out` is cleared
    /// (`!out.ends_with(b"\n")`) while the consumed trailing physical byte count (`> 0`) is returned.
    pub fn read_line(&mut self, out: &mut Vec<u8>) -> io::Result<usize> {
        out.clear();
        if self.active_frame.is_none() {
            if self.reader.fill_buf()?.is_empty() {
                return Ok(0);
            }
            let start_physical = self.physical_offset;
            let mut counting = CountingReader {
                inner: &mut self.reader,
                count: 0,
            };
            let mut header_bytes = [0; 18];
            let (header, header_len) = match read_frame_header(&mut counting, &mut header_bytes) {
                Ok(parsed) => {
                    self.physical_offset += counting.count as u64;
                    parsed
                }
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    let consumed = counting.count;
                    self.physical_offset += consumed as u64;
                    return Ok(consumed);
                }
                Err(error) => {
                    self.physical_offset += counting.count as u64;
                    return Err(error);
                }
            };
            let mut decoder = Decompressor::with_options(DecompressOptions::default());
            decoder
                .stream(&header_bytes[..header_len], &mut [], false)
                .map_err(invalid_frame)?;
            let block_max = header.block_size_max() as usize;
            self.decoded_block
                .resize(self.decoded_block.len().max(block_max), 0);
            let mut pending = std::mem::take(&mut self.spare_pending);
            pending.clear();
            self.active_frame = Some(ActiveFrame {
                start_physical,
                header,
                decoder,
                block_max,
                frame_finished: false,
                pending,
                pending_pos: 0,
                yielded_lines: false,
                logical_yielded: 0,
            });
        }

        loop {
            let frame = self.active_frame.as_mut().expect("active frame checked");
            if let Some(rel_nl) = frame.pending[frame.pending_pos..]
                .iter()
                .position(|&byte| byte == b'\n')
            {
                let take = rel_nl + 1;
                if take > MAX_FRAME_BYTES - out.len() {
                    self.active_frame = None;
                    out.clear();
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "zstd record exceeds maximum line size",
                    ));
                }
                out.extend_from_slice(&frame.pending[frame.pending_pos..frame.pending_pos + take]);
                frame.pending_pos += take;
                if frame.pending_pos == frame.pending.len() {
                    frame.pending.clear();
                    frame.pending_pos = 0;
                }
                if frame.pending_pos < frame.pending.len() || frame.frame_finished {
                    return Ok(self.finish_yielded_line(out.len()));
                }
            } else if frame.pending_pos < frame.pending.len() {
                let rem = frame.pending.len() - frame.pending_pos;
                if rem > MAX_FRAME_BYTES - out.len() {
                    self.active_frame = None;
                    out.clear();
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "zstd record exceeds maximum line size",
                    ));
                }
                out.extend_from_slice(&frame.pending[frame.pending_pos..]);
                frame.pending.clear();
                frame.pending_pos = 0;
            }

            if frame.frame_finished {
                self.active_frame = None;
                out.clear();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "zstd frame must contain newline-terminated records",
                ));
            }

            let mut counting = CountingReader {
                inner: &mut self.reader,
                count: 0,
            };
            let step = advance_frame_step(
                &mut counting,
                frame,
                &mut self.compressed_block,
                &mut self.decoded_block,
            );
            self.physical_offset += counting.count as u64;
            match step {
                Ok(()) => {
                    let frame = self.active_frame.as_ref().expect("active frame checked");
                    if out.ends_with(b"\n")
                        && (frame.frame_finished || frame.pending_pos < frame.pending.len())
                    {
                        return Ok(self.finish_yielded_line(out.len()));
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    let frame = self.active_frame.take().expect("active frame checked");
                    let consumed = (self.physical_offset - frame.start_physical) as usize;
                    out.clear();
                    if frame.yielded_lines {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "truncated multi-record zstd frame",
                        ));
                    }
                    return Ok(consumed);
                }
                Err(error) => {
                    self.active_frame = None;
                    out.clear();
                    return Err(error);
                }
            }
        }
    }

    fn finish_yielded_line(&mut self, len: usize) -> usize {
        let frame = self.active_frame.as_mut().expect("active frame checked");
        frame.yielded_lines = true;
        frame.logical_yielded += len as u64;
        self.logical_offset += len as u64;
        if frame.frame_finished && frame.pending_pos >= frame.pending.len() {
            self.committed_physical_offset = self.physical_offset;
            if let Some(mut finished) = self.active_frame.take()
                && finished.pending.capacity() <= 256 * 1024
            {
                finished.pending.clear();
                self.spare_pending = finished.pending;
            }
        }
        len
    }
}

impl<R: BufRead + Seek> LineReader<R> {
    /// Rewinds the underlying reader to byte 0 and resets position and frame tracking.
    pub fn rewind(&mut self) -> io::Result<()> {
        self.reader.rewind()?;
        self.logical_offset = 0;
        self.physical_offset = 0;
        self.committed_physical_offset = 0;
        self.active_frame = None;
        Ok(())
    }
}

fn advance_frame_step(
    reader: &mut impl Read,
    frame: &mut ActiveFrame,
    compressed_block: &mut Vec<u8>,
    decoded_block: &mut [u8],
) -> io::Result<()> {
    // Feed one RFC 8878 block at a time so the decoder never reads into the next frame.
    let mut block_header = [0; 4];
    reader.read_exact(&mut block_header[..3])?;
    let flags = u32::from_le_bytes(block_header);
    let block_size = (flags >> 3) as usize;
    if block_size > frame.block_max {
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
    let status = frame
        .decoder
        .stream(compressed_block, decoded_block, false)
        .map_err(invalid_frame)?;
    if status.output_produced > 0 {
        frame
            .pending
            .extend_from_slice(&decoded_block[..status.output_produced]);
    }
    if flags & 1 != 0 {
        let mut checksum = [0; 4];
        let trailer = if frame.header.checksum {
            reader.read_exact(&mut checksum)?;
            checksum.as_slice()
        } else {
            &[]
        };
        let end_status = frame
            .decoder
            .stream(trailer, &mut [], true)
            .map_err(invalid_frame)?;
        if !end_status.done {
            return Err(invalid_frame(ZstdError::Corruption));
        }
        frame.frame_finished = true;
    }
    Ok(())
}

/// Inspects the frame layout of a seekable Zstd stream without decompressing payloads.
pub fn inspect_frame_layout(reader: &mut (impl Read + Seek)) -> io::Result<FrameLayout> {
    let total_len = reader.seek(SeekFrom::End(0))?;
    if total_len == 0 {
        return Ok(FrameLayout::Empty);
    }
    reader.rewind()?;
    let mut header_bytes = [0; 18];
    let (header, header_len) = match read_frame_header(reader, &mut header_bytes) {
        Ok(parsed) => parsed,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData
            ) =>
        {
            return Ok(FrameLayout::IncompleteOrInvalid);
        }
        Err(error) => return Err(error),
    };
    let mut pos = header_len as u64;
    let block_max = header.block_size_max() as usize;
    loop {
        if pos + 3 > total_len {
            return Ok(FrameLayout::IncompleteOrInvalid);
        }
        let mut block_header = [0; 4];
        reader.read_exact(&mut block_header[..3])?;
        pos += 3;
        let flags = u32::from_le_bytes(block_header);
        let block_size = (flags >> 3) as usize;
        if block_size > block_max {
            return Ok(FrameLayout::IncompleteOrInvalid);
        }
        let payload_len = match (flags >> 1) & 3 {
            0 | 2 => block_size as u64,
            1 => 1,
            _ => return Ok(FrameLayout::IncompleteOrInvalid),
        };
        if pos + payload_len > total_len {
            return Ok(FrameLayout::IncompleteOrInvalid);
        }
        if payload_len > 0 {
            let skip = i64::try_from(payload_len)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "zstd block too large"))?;
            reader.seek(SeekFrom::Current(skip))?;
            pos += payload_len;
        }
        if flags & 1 != 0 {
            break;
        }
    }
    if header.checksum {
        if pos + 4 > total_len {
            return Ok(FrameLayout::IncompleteOrInvalid);
        }
        pos += 4;
    }
    if pos == total_len {
        Ok(FrameLayout::SingleFrame)
    } else {
        Ok(FrameLayout::MultiFrame)
    }
}

/// Streams and verifies all records from `input`, recompressing them into a single standard Zstd
/// frame (level 3 with content checksum) written to `output`.
///
/// Rejects empty streams, truncated trailing frames, and any corrupt record/frame.
pub fn recompress_to_single_frame<R: BufRead, W: Write>(
    input: R,
    output: &mut W,
) -> io::Result<()> {
    let mut reader = LineReader::new(input);
    let mut compressor =
        Compressor::with_options(CompressOptions::default(), None).map_err(io::Error::other)?;
    let mut out_buf = vec![0u8; compress_stream_out_size()];
    let mut line = Vec::new();
    let mut records = 0usize;
    loop {
        let count = reader.read_line(&mut line)?;
        if count == 0 {
            break;
        }
        if !line.ends_with(b"\n") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "truncated trailing zstd frame",
            ));
        }
        records += 1;
        let mut remaining = line.as_slice();
        while !remaining.is_empty() {
            let status = compressor
                .stream(remaining, &mut out_buf, Flush::Continue)
                .map_err(io::Error::other)?;
            if status.output_produced > 0 {
                output.write_all(&out_buf[..status.output_produced])?;
            }
            if status.input_consumed == 0 && status.output_produced == 0 {
                return Err(io::Error::other("zstd compressor stalled"));
            }
            remaining = &remaining[status.input_consumed..];
        }
    }
    if records == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "cannot recompress empty zstd stream",
        ));
    }
    loop {
        let status = compressor
            .stream(&[], &mut out_buf, Flush::End)
            .map_err(io::Error::other)?;
        if status.output_produced > 0 {
            output.write_all(&out_buf[..status.output_produced])?;
        }
        if status.done {
            break;
        }
        if status.output_produced == 0 {
            return Err(io::Error::other("zstd compressor failed to finish frame"));
        }
    }
    output.flush()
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
    fn concatenated_legacy_and_new_frames_track_logical_and_physical_offsets() {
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
        let mut physical_ends = vec![legacy_frame.len() as u64];
        for line in &lines[1..] {
            let encoded = encoder.encode(line).unwrap();
            assert!(encoded.starts_with(&ZSTD_MAGIC));
            wire.extend_from_slice(encoded);
            physical_ends.push(wire.len() as u64);
        }

        // LineReader decodes concatenated frames while tracking both logical and physical offsets.
        let mut reader = LineReader::new(BufReader::with_capacity(7, Cursor::new(wire.as_slice())));
        let mut decoded_lines = Vec::new();
        let mut buf = Vec::new();
        let mut expected_logical = 0u64;
        for (line, expected_phys_end) in lines.iter().zip(&physical_ends) {
            let read = reader.read_line(&mut buf).unwrap();
            assert_eq!(read, line.len());
            expected_logical += line.len() as u64;
            assert_eq!(reader.position(), expected_logical);
            assert_eq!(reader.physical_position(), *expected_phys_end);
            assert!(!reader.in_frame());
            decoded_lines.push(buf.clone());
        }
        assert_eq!(reader.read_line(&mut buf).unwrap(), 0);
        assert_eq!(
            decoded_lines.iter().map(Vec::as_slice).collect::<Vec<_>>(),
            lines
        );

        reader.rewind().unwrap();
        assert_eq!(reader.position(), 0);
        assert_eq!(reader.physical_position(), 0);
        assert_eq!(reader.read_line(&mut buf).unwrap(), lines[0].len());
        assert_eq!(buf, lines[0]);
    }

    #[test]
    fn multiline_and_mixed_frames_decode_and_track_boundaries() {
        let line1 = b"{\"seq\":1}\n".as_slice();
        let line2 = format!("{{\"seq\":2,\"pad\":\"{}\"}}\n", "xyz".repeat(60_000));
        let line3 = b"{\"seq\":3}\n".as_slice();
        let mut whole_payload = Vec::new();
        whole_payload.extend_from_slice(line1);
        whole_payload.extend_from_slice(line2.as_bytes());
        whole_payload.extend_from_slice(line3);

        let whole_frame =
            rusty_zstd::compress_with(&whole_payload, CompressOptions::default()).unwrap();
        let mut encoder = FrameEncoder::new();
        let appended1 = encoder.encode(b"{\"seq\":4}\n").unwrap().to_vec();
        let appended2 = encoder.encode(b"{\"seq\":5}\n").unwrap().to_vec();

        let mut mixed = whole_frame.clone();
        mixed.extend_from_slice(&appended1);
        mixed.extend_from_slice(&appended2);

        let mut reader =
            LineReader::new(BufReader::with_capacity(11, Cursor::new(mixed.as_slice())));
        let mut out = Vec::new();

        assert_eq!(reader.read_line(&mut out).unwrap(), line1.len());
        assert_eq!(out, line1);
        assert!(reader.in_frame());
        assert_eq!(reader.current_frame_start(), 0);
        assert_eq!(reader.physical_position(), 0);
        assert_eq!(reader.in_frame_logical_offset(), line1.len() as u64);

        assert_eq!(reader.read_line(&mut out).unwrap(), line2.len());
        assert_eq!(out, line2.as_bytes());
        assert!(reader.in_frame());
        assert_eq!(reader.physical_position(), 0);

        assert_eq!(reader.read_line(&mut out).unwrap(), line3.len());
        assert_eq!(out, line3);
        assert!(!reader.in_frame());
        assert_eq!(reader.physical_position(), whole_frame.len() as u64);

        assert_eq!(reader.read_line(&mut out).unwrap(), b"{\"seq\":4}\n".len());
        assert_eq!(
            reader.physical_position(),
            (whole_frame.len() + appended1.len()) as u64
        );
        assert_eq!(reader.read_line(&mut out).unwrap(), b"{\"seq\":5}\n".len());
        assert_eq!(reader.physical_position(), mixed.len() as u64);
        assert_eq!(reader.read_line(&mut out).unwrap(), 0);
        assert_eq!(
            reader.position(),
            (whole_payload.len() + b"{\"seq\":4}\n{\"seq\":5}\n".len()) as u64
        );
    }

    #[test]
    fn truncated_zstd_tails_are_handled_safely_in_single_and_mixed_streams() {
        let whole =
            rusty_zstd::compress_with(b"{\"seq\":1}\n{\"seq\":2}\n", CompressOptions::default())
                .unwrap();
        let mut encoder = FrameEncoder::new();
        let f2 = encoder
            .encode(format!("{{\"payload\":\"{}\"}}\n", "abcd".repeat(512)).as_bytes())
            .unwrap()
            .to_vec();
        let mut buf = Vec::new();
        // Truncate the appended single-record frame at magic (1 B), header (5 B), body, and checksum.
        for cut in [1, 5, f2.len() / 2, f2.len() - 2] {
            let mut truncated = whole.clone();
            truncated.extend_from_slice(&f2[..cut]);
            let mut r = LineReader::new(BufReader::new(Cursor::new(truncated.as_slice())));
            assert_eq!(r.read_line(&mut buf).unwrap(), b"{\"seq\":1}\n".len());
            assert_eq!(r.read_line(&mut buf).unwrap(), b"{\"seq\":2}\n".len());
            assert_eq!(r.physical_position(), whole.len() as u64);
            let tail = r.read_line(&mut buf).unwrap();
            assert_eq!(tail, cut);
            assert!(!buf.ends_with(b"\n"));
            assert_eq!(r.physical_position(), whole.len() as u64);
        }

        // Truncating a multi-record frame after already yielding a line must error, not masquerade
        // as an appended trailing frame.
        let mut multi_big = Vec::new();
        multi_big
            .extend_from_slice(&format!("{{\"a\":\"{}\"}}\n", "x".repeat(200_000)).into_bytes());
        multi_big
            .extend_from_slice(&format!("{{\"b\":\"{}\"}}\n", "y".repeat(200_000)).into_bytes());
        let big_frame = rusty_zstd::compress_with(&multi_big, CompressOptions::default()).unwrap();
        let cut_mid = big_frame.len() - 3;
        let mut r = LineReader::new(BufReader::new(Cursor::new(&big_frame[..cut_mid])));
        assert!(r.read_line(&mut buf).unwrap() > 0);
        assert_eq!(
            r.read_line(&mut buf).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn rejects_oversized_single_record_but_accepts_large_multiline_frame() {
        // A frame with a 128 KiB window and no content size whose single line exceeds MAX_FRAME_BYTES.
        let mut oversized_line = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x38];
        for _ in 0..MAX_FRAME_BYTES / (128 * 1024) {
            oversized_line.extend_from_slice(&[0x02, 0x00, 0x10, b'x']);
        }
        oversized_line.extend_from_slice(&[0x09, 0x00, 0x00, b'\n']);

        let mut out = Vec::new();
        let mut reader = LineReader::new(oversized_line.as_slice());
        assert_eq!(
            reader.read_line(&mut out).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(out.len() <= MAX_FRAME_BYTES);

        // Two lines of 18 MiB each (> 32 MiB total in one frame) stream cleanly with bounded memory.
        let mut two_large_lines = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0x38];
        let mut line_len = 0usize;
        for _ in 0..144 {
            two_large_lines.extend_from_slice(&[0x02, 0x00, 0x10, b'a']);
            line_len += 128 * 1024;
        }
        two_large_lines.extend_from_slice(&[0x08, 0x00, 0x00, b'\n']);
        line_len += 1;
        for _ in 0..144 {
            two_large_lines.extend_from_slice(&[0x02, 0x00, 0x10, b'b']);
        }
        two_large_lines.extend_from_slice(&[0x09, 0x00, 0x00, b'\n']);
        let mut reader = LineReader::new(two_large_lines.as_slice());
        assert_eq!(reader.read_line(&mut out).unwrap(), line_len);
        assert!(reader.in_frame());
        assert_eq!(reader.read_line(&mut out).unwrap(), line_len);
        assert!(!reader.in_frame());
        assert_eq!(reader.read_line(&mut out).unwrap(), 0);
    }

    #[test]
    fn corrupt_checksum_magic_empty_and_unterminated_frames_are_rejected() {
        let mut encoder = FrameEncoder::new();
        let mut frame = encoder.encode(b"{\"hello\":\"world\"}\n").unwrap().to_vec();
        *frame.last_mut().unwrap() ^= 0xFF;
        let mut reader = LineReader::new(BufReader::new(Cursor::new(frame.as_slice())));
        let mut buf = Vec::new();
        assert_eq!(
            reader.read_line(&mut buf).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        let valid = encoder.encode(b"{\"first\":1}\n").unwrap().to_vec();
        let mut bad_second = valid.clone();
        bad_second.extend_from_slice(b"not-zstd-magic");
        let mut reader = LineReader::new(BufReader::new(Cursor::new(bad_second.as_slice())));
        assert_eq!(
            reader.read_line(&mut buf).unwrap(),
            b"{\"first\":1}\n".len()
        );
        assert_eq!(
            reader.read_line(&mut buf).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        for invalid in [
            rusty_zstd::compress_with(b"", CompressOptions::default()).unwrap(),
            rusty_zstd::compress_with(b"{\"a\":1}\n{\"b\":2}", CompressOptions::default()).unwrap(),
        ] {
            let mut reader = LineReader::new(BufReader::new(Cursor::new(invalid.as_slice())));
            loop {
                match reader.read_line(&mut buf) {
                    Ok(0) => panic!("expected InvalidData for invalid frame"),
                    Ok(_) => continue,
                    Err(err) => {
                        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
                        break;
                    }
                }
            }
        }
    }

    #[test]
    fn inspect_layout_and_recompress_preserve_logical_bytes_and_reject_bad_streams() {
        let mut encoder = FrameEncoder::new();
        let l1 = b"{\"type\":\"session\",\"id\":\"s1\"}\n";
        let l2 = format!("{{\"text\":\"{}\"}}\n", "alpha-beta-".repeat(200));
        let l3 = b"{\"type\":\"message\",\"ok\":true}\n";
        let mut multi = Vec::new();
        multi.extend_from_slice(encoder.encode(l1).unwrap());
        multi.extend_from_slice(encoder.encode(l2.as_bytes()).unwrap());
        multi.extend_from_slice(encoder.encode(l3).unwrap());

        assert_eq!(
            inspect_frame_layout(&mut Cursor::new(b"")).unwrap(),
            FrameLayout::Empty
        );
        assert_eq!(
            inspect_frame_layout(&mut Cursor::new(&multi)).unwrap(),
            FrameLayout::MultiFrame
        );
        // Truncating inside the first frame yields IncompleteOrInvalid.
        assert_eq!(
            inspect_frame_layout(&mut Cursor::new(&multi[..5])).unwrap(),
            FrameLayout::IncompleteOrInvalid
        );

        let mut single = Vec::new();
        recompress_to_single_frame(BufReader::new(Cursor::new(&multi)), &mut single).unwrap();
        assert_eq!(
            inspect_frame_layout(&mut Cursor::new(&single)).unwrap(),
            FrameLayout::SingleFrame
        );
        assert_eq!(
            inspect_frame_layout(&mut Cursor::new(&single[..single.len() / 3])).unwrap(),
            FrameLayout::IncompleteOrInvalid
        );
        let decoded = rusty_zstd::decompress_with(&single, DecompressOptions::default()).unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(l1);
        expected.extend_from_slice(l2.as_bytes());
        expected.extend_from_slice(l3);
        assert_eq!(decoded, expected);

        // Appending after recompression turns layout back into MultiFrame, and recompressing again succeeds.
        let mut mixed = single.clone();
        mixed.extend_from_slice(encoder.encode(b"{\"type\":\"tail\"}\n").unwrap());
        assert_eq!(
            inspect_frame_layout(&mut Cursor::new(&mixed)).unwrap(),
            FrameLayout::MultiFrame
        );
        let mut recompressed_mixed = Vec::new();
        recompress_to_single_frame(BufReader::new(Cursor::new(&mixed)), &mut recompressed_mixed)
            .unwrap();
        assert_eq!(
            inspect_frame_layout(&mut Cursor::new(&recompressed_mixed)).unwrap(),
            FrameLayout::SingleFrame
        );

        // Truncated or empty streams must be rejected.
        let mut out = Vec::new();
        assert_eq!(
            recompress_to_single_frame(BufReader::new(Cursor::new(b"")), &mut out)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        let mut truncated = single.clone();
        truncated.extend_from_slice(&encoder.encode(b"{\"tail\":1}\n").unwrap()[..4]);
        assert_eq!(
            recompress_to_single_frame(BufReader::new(Cursor::new(&truncated)), &mut out)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn file_probe_and_magic_resync_do_not_disturb_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.zst");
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
