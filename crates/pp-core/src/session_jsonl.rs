//! Shared value table for a single session. Each JSON value is defined once and records reference
//! existing values.
use crate::jsonl_frame::LineReader;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, BufRead},
};

const MAX_EXPANDED_NODES: usize = 1_000_000;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Node {
    #[serde(rename = "s")]
    Scalar(Value),
    #[serde(rename = "a")]
    Array(Vec<usize>),
    #[serde(rename = "o")]
    Object(std::collections::BTreeMap<String, usize>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    values: Vec<Node>,
    root: usize,
}

/// Encoding view: borrows the node just inserted instead of cloning the whole value table per
/// record.
#[derive(Serialize)]
struct RecordRef<'a> {
    values: &'a [Node],
    root: usize,
}

#[derive(Default)]
pub struct Storage {
    nodes: Vec<Node>,
    index: HashMap<u64, Vec<usize>>,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid session record")
}

impl Storage {
    fn key(node: &Node) -> u64 {
        let mut hash = DefaultHasher::new();
        node.hash(&mut hash);
        hash.finish()
    }

    fn insert(&mut self, node: Node) -> usize {
        let hash = Self::key(&node);
        if let Some(ids) = self.index.get(&hash) {
            for &id in ids {
                if self.nodes[id] == node {
                    return id;
                }
            }
        }
        let id = self.nodes.len();
        self.nodes.push(node);
        self.index.entry(hash).or_default().push(id);
        id
    }

    fn intern(&mut self, value: &Value, depth: usize, remaining: &mut usize) -> io::Result<usize> {
        if depth > 128 || *remaining == 0 {
            return Err(invalid());
        }
        *remaining -= 1;
        let node = match value {
            Value::Array(values) => Node::Array(
                values
                    .iter()
                    .map(|v| self.intern(v, depth + 1, remaining))
                    .collect::<io::Result<_>>()?,
            ),
            Value::Object(values) => Node::Object(
                values
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), self.intern(v, depth + 1, remaining)?)))
                    .collect::<io::Result<_>>()?,
            ),
            scalar => Node::Scalar(scalar.clone()),
        };
        Ok(self.insert(node))
    }

    /// Sole write entry point: interns the value already built and returns this record (without the
    /// trailing newline).
    pub fn encode(&mut self, value: &Value) -> io::Result<Vec<u8>> {
        let first = self.nodes.len();
        let mut remaining = MAX_EXPANDED_NODES;
        let root = match self.intern(value, 0, &mut remaining) {
            Ok(root) => root,
            Err(err) => {
                self.truncate(first);
                return Err(err);
            }
        };
        match serde_json::to_vec(&RecordRef {
            values: &self.nodes[first..],
            root,
        }) {
            Ok(bytes) => Ok(bytes),
            Err(err) => {
                self.truncate(first);
                Err(io::Error::other(err))
            }
        }
    }

    fn expand(&self, id: usize, depth: usize, remaining: &mut usize) -> io::Result<Value> {
        if depth > 128 || *remaining == 0 {
            return Err(invalid());
        }
        *remaining -= 1;
        Ok(match self.nodes.get(id).ok_or_else(invalid)? {
            Node::Scalar(value) => value.clone(),
            Node::Array(ids) => Value::Array(
                ids.iter()
                    .map(|&id| self.expand(id, depth + 1, remaining))
                    .collect::<io::Result<_>>()?,
            ),
            Node::Object(ids) => Value::Object(
                ids.iter()
                    .map(|(key, &id)| Ok((key.clone(), self.expand(id, depth + 1, remaining)?)))
                    .collect::<io::Result<Map<_, _>>>()?,
            ),
        })
    }

    fn validate_tree(
        &self,
        id: usize,
        depth: usize,
        marks: &mut Vec<u32>,
        generation: u32,
    ) -> io::Result<()> {
        if depth > 128 {
            return Err(invalid());
        }
        if id >= self.nodes.len() {
            return Err(invalid());
        }
        if marks[id] == generation {
            return Ok(());
        }
        marks[id] = generation;
        match &self.nodes[id] {
            Node::Scalar(_) => Ok(()),
            Node::Array(ids) => {
                for &child in ids {
                    self.validate_tree(child, depth + 1, marks, generation)?;
                }
                Ok(())
            }
            Node::Object(ids) => {
                for &child in ids.values() {
                    self.validate_tree(child, depth + 1, marks, generation)?;
                }
                Ok(())
            }
        }
    }

    pub fn object_str_field(&self, id: usize, key: &str) -> Option<&str> {
        let Node::Object(fields) = self.nodes.get(id)? else {
            return None;
        };
        let &child = fields.get(key)?;
        let Node::Scalar(Value::String(text)) = self.nodes.get(child)? else {
            return None;
        };
        Some(text.as_str())
    }

    pub fn object_has_valid_opt_str_field(&self, id: usize, key: &str) -> bool {
        let Some(Node::Object(fields)) = self.nodes.get(id) else {
            return false;
        };
        let Some(&child) = fields.get(key) else {
            return true;
        };
        matches!(
            self.nodes.get(child),
            Some(Node::Scalar(Value::String(_) | Value::Null))
        )
    }

    pub(crate) fn decode_with<T>(
        &mut self,
        line: &[u8],
        f: impl FnOnce(&Self, usize) -> io::Result<T>,
    ) -> io::Result<T> {
        let record: Record = serde_json::from_slice(line).map_err(|_| invalid())?;
        let first = self.nodes.len();
        let result = (|| {
            for node in record.values {
                let valid = match &node {
                    Node::Scalar(v) => !v.is_array() && !v.is_object(),
                    Node::Array(ids) => ids.iter().all(|&id| id < self.nodes.len()),
                    Node::Object(ids) => ids.values().all(|&id| id < self.nodes.len()),
                };
                if !valid {
                    return Err(invalid());
                }
                let count = self.nodes.len();
                if self.insert(node) != count {
                    return Err(invalid());
                }
            }
            f(self, record.root)
        })();
        if result.is_err() {
            self.truncate(first);
        }
        result
    }

    pub fn decode(&mut self, line: &[u8]) -> io::Result<Value> {
        self.decode_with(line, |storage, root| {
            let mut remaining = MAX_EXPANDED_NODES;
            storage.expand(root, 0, &mut remaining)
        })
    }

    fn truncate(&mut self, count: usize) {
        self.nodes.truncate(count);
        self.index.retain(|_, ids| {
            ids.retain(|&id| id < count);
            !ids.is_empty()
        });
    }
}

/// Result of decoding one record via [`Reader::read_filtered_value`] / [`Reader::read_value`].
pub enum DecodedRecord {
    Eof,
    Incomplete(usize),
    Header { bytes: usize, value: Value },
    Entry { bytes: usize, value: Option<Value> },
}

/// Decodes shared-value session JSONL records across concatenated single-record frames,
/// whole-session multi-record frames, and mixed streams.
///
/// [`Self::read_record`] returns the decompressed record byte count (aligned with
/// [`Self::position`]), while [`Self::physical_position`] tracks the physical byte offset at the
/// end of the last completely verified Zstd frame.
pub struct Reader<R> {
    reader: LineReader<R>,
    storage: Storage,
    header: bool,
    visited_marks: Vec<u32>,
    visited_gen: u32,
}

impl<R: BufRead> Reader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader: LineReader::new(reader),
            storage: Storage::default(),
            header: false,
            visited_marks: Vec::new(),
            visited_gen: 0,
        }
    }

    pub fn read_filtered_value(
        &mut self,
        line: &mut Vec<u8>,
        mut should_expand: impl FnMut(&Storage, usize) -> bool,
    ) -> io::Result<DecodedRecord> {
        let count = self.reader.read_line(line)?;
        if count == 0 {
            return Ok(DecodedRecord::Eof);
        }
        if !line.ends_with(b"\n") {
            return Ok(DecodedRecord::Incomplete(count));
        }
        if !self.header {
            let value: Value = serde_json::from_slice(line).map_err(|_| invalid())?;
            if value["type"] == "checkpoint" || value.get("version").is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unsupported session format",
                ));
            }
            if value["type"] != "session" {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "first record must be a session header",
                ));
            }
            self.header = true;
            Ok(DecodedRecord::Header {
                bytes: count,
                value,
            })
        } else {
            let marks = &mut self.visited_marks;
            self.visited_gen = self.visited_gen.wrapping_add(1);
            if self.visited_gen == 0 {
                marks.fill(0);
                self.visited_gen = 1;
            }
            let generation = self.visited_gen;
            let value = self.storage.decode_with(line, |storage, root| {
                if should_expand(storage, root) {
                    let mut remaining = MAX_EXPANDED_NODES;
                    storage.expand(root, 0, &mut remaining).map(Some)
                } else {
                    if marks.len() < storage.nodes.len() {
                        marks.resize(storage.nodes.len(), 0);
                    }
                    storage
                        .validate_tree(root, 0, marks, generation)
                        .map(|()| None)
                }
            })?;
            Ok(DecodedRecord::Entry {
                bytes: count,
                value,
            })
        }
    }

    pub fn read_value(&mut self, line: &mut Vec<u8>) -> io::Result<DecodedRecord> {
        self.read_filtered_value(line, |_, _| true)
    }

    pub fn read_record(&mut self, line: &mut Vec<u8>) -> io::Result<usize> {
        let count = self.reader.read_line(line)?;
        if count == 0 || !line.ends_with(b"\n") {
            return Ok(count);
        }
        if !self.header {
            let value: Value = serde_json::from_slice(line).map_err(|_| invalid())?;
            if value["type"] == "checkpoint" || value.get("version").is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unsupported session format",
                ));
            }
            if value["type"] != "session" {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "first record must be a session header",
                ));
            }
            self.header = true;
        } else {
            let value = self.storage.decode(line)?;
            *line = serde_json::to_vec(&value).map_err(io::Error::other)?;
            line.push(b'\n');
        }
        Ok(count)
    }

    pub fn into_storage(self) -> Storage {
        self.storage
    }

    pub fn position(&self) -> u64 {
        self.reader.position()
    }

    pub fn physical_position(&self) -> u64 {
        self.reader.physical_position()
    }
}

impl<R: BufRead + io::Seek> Reader<R> {
    pub fn rewind(&mut self) -> io::Result<()> {
        self.reader.rewind()?;
        self.storage = Storage::default();
        self.header = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_forward_duplicate_and_unknown_records() {
        for line in [
            r#"{"values":[{"a":[0]}],"root":0}"#,
            r#"{"values":[{"s":1},{"s":1}],"root":1}"#,
            r#"{"values":[],"root":0,"version":1}"#,
        ] {
            assert!(Storage::default().decode(line.as_bytes()).is_err());
        }
    }

    #[test]
    fn reader_decodes_single_multi_and_mixed_zstd_frames() {
        use crate::jsonl_frame::{FrameEncoder, recompress_to_single_frame};
        use std::io::{BufReader, Cursor};

        let header =
            json!({"type":"session","id":"s1","timestamp":"2026-11-12T01:02:03Z","cwd":"/tmp"});
        let shared = "shared-value-body-".repeat(32);
        let r1 = json!({"type":"message","id":"1","message":{"role":"user","content":shared}});
        let r2 = json!({"type":"message","id":"2","message":{"role":"assistant","content":shared}});
        let r3 = json!({"type":"message","id":"3","message":{"role":"user","content":"follow-up"}});

        let mut writer = Storage::default();
        let mut encoder = FrameEncoder::new();
        let mut wire = Vec::new();
        let mut logical_lens = Vec::new();

        let mut h_bytes = serde_json::to_vec(&header).unwrap();
        h_bytes.push(b'\n');
        logical_lens.push(h_bytes.len());
        wire.extend_from_slice(encoder.encode(&h_bytes).unwrap());

        for rec in [&r1, &r2] {
            let mut raw = writer.encode(rec).unwrap();
            raw.push(b'\n');
            logical_lens.push(raw.len());
            wire.extend_from_slice(encoder.encode(&raw).unwrap());
        }

        // 1. Per-record multi-frame stream.
        let mut reader = Reader::new(BufReader::new(Cursor::new(wire.as_slice())));
        let mut line = Vec::new();
        let mut decoded = Vec::new();
        for expected_len in &logical_lens {
            let n = reader.read_record(&mut line).unwrap();
            assert_eq!(n, *expected_len);
            decoded.push(serde_json::from_slice::<Value>(&line).unwrap());
        }
        assert_eq!(reader.read_record(&mut line).unwrap(), 0);
        assert_eq!(
            reader.position(),
            logical_lens.iter().map(|n| *n as u64).sum::<u64>()
        );
        assert_eq!(reader.physical_position(), wire.len() as u64);
        assert_eq!(decoded, vec![header.clone(), r1.clone(), r2.clone()]);

        reader.rewind().unwrap();
        assert_eq!(reader.position(), 0);
        assert_eq!(reader.physical_position(), 0);
        assert_eq!(reader.read_record(&mut line).unwrap(), logical_lens[0]);

        // 2. Whole-file single-frame recompressed stream + appended single-record frame (mixed).
        let mut whole = Vec::new();
        recompress_to_single_frame(BufReader::new(Cursor::new(&wire)), &mut whole).unwrap();
        let whole_len = whole.len() as u64;

        let mut r3_raw = writer.encode(&r3).unwrap();
        r3_raw.push(b'\n');
        let r3_logical_len = r3_raw.len();
        let r3_frame = encoder.encode(&r3_raw).unwrap().to_vec();
        let mut mixed = whole;
        mixed.extend_from_slice(&r3_frame);

        let mut mixed_reader = Reader::new(BufReader::new(Cursor::new(mixed.as_slice())));
        let mut mixed_decoded = Vec::new();
        let mut mixed_offsets = Vec::new();
        while mixed_reader.read_record(&mut line).unwrap() != 0 {
            mixed_offsets.push(mixed_reader.position());
            mixed_decoded.push(serde_json::from_slice::<Value>(&line).unwrap());
        }
        assert_eq!(mixed_decoded, vec![header, r1, r2, r3]);
        assert_eq!(
            mixed_offsets,
            vec![
                logical_lens[0] as u64,
                (logical_lens[0] + logical_lens[1]) as u64,
                (logical_lens[0] + logical_lens[1] + logical_lens[2]) as u64,
                (logical_lens[0] + logical_lens[1] + logical_lens[2] + r3_logical_len) as u64,
            ]
        );
        assert_eq!(mixed_reader.physical_position(), mixed.len() as u64);

        // 3. Truncated trailing appended frame stops with physical_position at `whole_len`.
        let mut truncated = mixed[..whole_len as usize].to_vec();
        truncated.extend_from_slice(&r3_frame[..r3_frame.len() / 2]);
        let mut trunc_reader = Reader::new(BufReader::new(Cursor::new(truncated.as_slice())));
        for _ in 0..3 {
            assert!(trunc_reader.read_record(&mut line).unwrap() > 0);
            assert!(line.ends_with(b"\n"));
        }
        assert!(trunc_reader.read_record(&mut line).unwrap() > 0);
        assert!(!line.ends_with(b"\n"));
        assert_eq!(trunc_reader.physical_position(), whole_len);
    }

    #[test]
    fn filtered_value_skips_expansion_and_rolls_back_bad_trees() {
        use std::io::{BufReader, Cursor};
        let mut writer = Storage::default();
        let mut encoder = crate::jsonl_frame::FrameEncoder::new();
        let header = serde_json::json!({"type":"session","id":"s1","cwd":"/tmp","timestamp":"2026-01-01T00:00:00Z"});
        let mut raw = serde_json::to_vec(&header).unwrap();
        raw.push(b'\n');
        let mut stream = encoder.encode(&raw).unwrap().to_vec();

        let state = serde_json::json!({"type":"custom","customType":"pp.session_state","data":{"nested":[1,2,3]}});
        let msg = serde_json::json!({"type":"message","message":{"role":"user","content":"hi"}});
        for rec in [&state, &msg] {
            let mut raw = writer.encode(rec).unwrap();
            raw.push(b'\n');
            stream.extend_from_slice(encoder.encode(&raw).unwrap());
        }

        let mut reader = Reader::new(BufReader::new(Cursor::new(stream.as_slice())));
        let mut line = Vec::new();
        assert!(matches!(
            reader.read_value(&mut line).unwrap(),
            DecodedRecord::Header { .. }
        ));
        let mut saw_custom = None;
        assert!(matches!(
            reader
                .read_filtered_value(&mut line, |storage, root| {
                    saw_custom = storage
                        .object_str_field(root, "customType")
                        .map(str::to_owned);
                    false
                })
                .unwrap(),
            DecodedRecord::Entry { value: None, .. }
        ));
        assert_eq!(saw_custom.as_deref(), Some("pp.session_state"));
        match reader
            .read_filtered_value(&mut line, |storage, root| {
                storage.object_str_field(root, "type") == Some("message")
            })
            .unwrap()
        {
            DecodedRecord::Entry { value: Some(v), .. } => assert_eq!(v, msg),
            _ => panic!("expected expanded message"),
        }
        assert!(matches!(
            reader.read_value(&mut line).unwrap(),
            DecodedRecord::Eof
        ));

        // Corrupt root reference must fail even when expansion is skipped.
        let mut storage = Storage::default();
        let bad = br#"{"values":[{"s":"ok"}],"root":99}"#;
        assert!(
            storage
                .decode_with(bad, |s, r| {
                    let mut marks = vec![0u32; s.nodes.len()];
                    s.validate_tree(r, 0, &mut marks, 1)
                })
                .is_err()
        );
        assert_eq!(storage.nodes.len(), 0);

        // Exponential-shaped DAG within depth limit must validate linearly without hanging.
        let mut values = Vec::new();
        values.push(serde_json::json!({"s": "x"}));
        for i in 0..40usize {
            values.push(serde_json::json!({"a": [i, i]}));
        }
        let dag_json = serde_json::to_vec(&serde_json::json!({
            "values": values,
            "root": 40
        }))
        .unwrap();
        let mut storage = Storage::default();
        assert!(
            storage
                .decode_with(&dag_json, |s, r| {
                    let mut marks = vec![0u32; s.nodes.len()];
                    s.validate_tree(r, 0, &mut marks, 1)
                })
                .is_ok()
        );
        // Full expansion of the same DAG must hit the node cap cleanly instead of OOMing.
        let mut storage = Storage::default();
        assert!(storage.decode(&dag_json).is_err());
        assert_eq!(storage.nodes.len(), 0);

        // Over-deep encode must fail and roll back newly interned nodes.
        let mut deep = json!("leaf");
        for _ in 0..140 {
            deep = json!([deep]);
        }
        let mut storage = Storage::default();
        let before = storage.nodes.len();
        assert!(storage.encode(&deep).is_err());
        assert_eq!(storage.nodes.len(), before);

        // Encoding enforces the same expanded-node budget as decoding and rolls back on overflow.
        let mut storage = Storage::default();
        let seed = json!({"seed": "kept"});
        let _ = storage.encode(&seed).unwrap();
        let before_nodes = storage.nodes.len();
        let before_index: usize = storage.index.values().map(Vec::len).sum();
        let oversized = Value::Array(vec![Value::Bool(true); MAX_EXPANDED_NODES]);
        assert!(storage.encode(&oversized).is_err());
        assert_eq!(storage.nodes.len(), before_nodes);
        assert_eq!(
            storage.index.values().map(Vec::len).sum::<usize>(),
            before_index
        );
    }
}
