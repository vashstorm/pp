//! Bound the session journal by the two most recent successful compactions.
//! The older checkpoint is a native baseline, not a display message.
use super::format::StateRef;
use super::*;
use pp_core::cancellation::{self, CancellationToken, Cancelled};
use pp_core::session_jsonl::{DecodedRecord, Reader};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use serde_json::Value;
use std::fs;
use std::io::BufReader;
use std::os::unix::fs::MetadataExt;

impl SessionJournal {
    pub(in crate::agent) fn commit_compaction(
        &mut self,
        metadata: &Metadata<'_>,
        session: SessionRef<'_>,
        workflow: &WorkflowState,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        self.check()?;
        cancellation::check(cancellation)?;
        if self.ephemeral {
            return Ok(());
        }
        let active = self
            .active
            .as_ref()
            .filter(|active| active.header_written)
            .context("persisting session: missing session checkpoint")?;
        let mut state = StateRef::new(metadata, session, workflow);
        state.compaction = true;
        if let Some(boundary) = active.last_compaction.clone() {
            let result = self.rewrite_compaction(&boundary, state, cancellation);
            if let Err(error) = result {
                if error.is::<Cancelled>() {
                    return Err(error);
                }
                return self.latch(Err(error));
            }
        } else {
            self.synced_custom(CustomRef::State(state))?;
        }
        let active = self.active.as_mut().expect("active journal checked");
        active.last_compaction.clone_from(&active.tail);
        self.adopt_state(metadata, session);
        Ok(())
    }

    fn rewrite_compaction(
        &mut self,
        boundary: &str,
        state: StateRef<'_>,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        let id = self.next_id()?;
        let active = self.active.as_mut().expect("active journal checked");
        let original = active.file.metadata()?;
        ensure!(
            fcntl_getfl(&active.file)?.contains(OFlags::APPEND),
            "session is not appendable"
        );
        let mut staged = Rewrite::new(&self.dir)?;
        staged.copy_interval(active, boundary, cancellation)?;
        let entry = EntryRef {
            id: &id,
            parent_id: staged.tail.as_deref(),
            timestamp: &timestamp(now_ms()?)?,
            payload: PayloadRef::Custom {
                custom: CustomRef::State(state),
            },
        };
        staged.push(serde_json::to_value(entry)?)?;
        staged
            .file
            .as_file()
            .sync_all()
            .context("syncing compacted session")?;

        // Keep the original descriptor, table and lock live until publication. A reader
        // holding the old inode continues to see the complete pre-compaction log.
        let current = fs::symlink_metadata(&active.path)?;
        ensure!(
            current.is_file()
                && current.dev() == original.dev()
                && current.ino() == original.ino()
                && current.len() == original.len()
                && current.modified()? == original.modified()?,
            "session changed during compaction"
        );
        cancellation::check(cancellation)?;
        active.file = staged
            .file
            .persist(&active.path)
            .map_err(|error| error.error)
            .context("publishing compacted session")?;
        active.storage = staged.storage;
        active.used_ids = staged.used_ids;
        active.tail = staged.tail;
        active.encoder = staged.encoder;
        active.truncate_to = None;
        Ok(())
    }
}

struct Rewrite {
    file: tempfile::NamedTempFile,
    encoder: FrameEncoder,
    storage: Storage,
    used_ids: HashSet<String>,
    tail: Option<String>,
}

impl Rewrite {
    fn new(dir: &Path) -> Result<Self> {
        let file = tempfile::Builder::new()
            .prefix(".compact-")
            .suffix(".zst.tmp")
            .tempfile_in(dir)
            .context("staging compacted session")?;
        // Tree reads seek on the live descriptor, so subsequent writes require O_APPEND.
        let fd = file.as_file();
        fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::APPEND)?;
        Ok(Self {
            file,
            encoder: FrameEncoder::new(),
            storage: Storage::default(),
            used_ids: HashSet::new(),
            tail: None,
        })
    }

    fn push(&mut self, mut value: Value) -> Result<()> {
        let id = value["id"]
            .as_str()
            .context("missing session entry ID")?
            .to_owned();
        ensure!(
            self.used_ids.insert(id.clone()),
            "duplicate session entry ID"
        );
        value["parentId"] = self.tail.take().map_or(Value::Null, Value::String);
        let mut line = self.storage.encode(&value)?;
        line.push(b'\n');
        self.file.write_all(self.encoder.encode(&line)?)?;
        self.tail = Some(id);
        Ok(())
    }

    fn copy_interval(
        &mut self,
        active: &Active,
        boundary: &str,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        let mut reader = Reader::new(BufReader::new(&active.file));
        reader.rewind()?;
        let mut line = Vec::new();
        let DecodedRecord::Header { value, .. } = reader.read_value(&mut line)? else {
            bail!("missing session header");
        };
        summary::header_value(value, &active.id)?;
        self.file.write_all(self.encoder.encode(&line)?)?;

        let mut title = None;
        let mut retaining = false;
        let mut source_tail = None;
        let mut count = 0;
        loop {
            cancellation::check(cancellation)?;
            line.clear();
            // Decode the old table even for discarded records. No retained reference
            // may depend on a value that was only defined in the discarded prefix.
            let record = reader.read_filtered_value(&mut line, |storage, root| {
                let id = storage.object_str_field(root, "id");
                retaining
                    || id == Some(boundary)
                    || storage.object_str_field(root, "customType") == Some("pp.title")
            })?;
            let mut entry = match record {
                DecodedRecord::Eof => break,
                DecodedRecord::Incomplete(_)
                    if active.truncate_to == Some(reader.physical_position()) =>
                {
                    break;
                }
                DecodedRecord::Entry { value, .. } => {
                    count += 1;
                    let Some(entry) = value else { continue };
                    entry
                }
                _ => bail!("incomplete session during compaction"),
            };
            let id = entry["id"].as_str().context("missing session entry ID")?;
            if !retaining {
                if id != boundary {
                    title = Some(entry);
                    continue;
                }
                ensure!(
                    entry["customType"] == "pp.session_state"
                        && entry["data"]["compaction"] == true
                        && entry["data"]["session"].is_object(),
                    "invalid compaction baseline"
                );
                entry["data"]
                    .as_object_mut()
                    .expect("state checked")
                    .remove("compaction");
                self.push(entry)?;
                if let Some(title) = title.take() {
                    self.push(title)?;
                }
                source_tail = Some(boundary.to_owned());
                retaining = true;
                continue;
            }
            ensure!(
                entry["parentId"].as_str() == source_tail.as_deref(),
                "invalid session entry chain"
            );
            source_tail = Some(id.to_owned());
            // A jump behind the retained interval becomes a new root. Its state
            // already contains the full native request at the jump target.
            if entry["customType"] == "pp.session_state"
                && let Some(leaf) = entry["data"]["tree"]["leaf"].as_str()
                && !self.used_ids.contains(leaf)
            {
                ensure!(
                    active.used_ids.contains(leaf),
                    "unknown session tree target"
                );
                entry["data"]["tree"]["leaf"] = Value::Null;
            }
            self.push(entry)?;
        }
        ensure!(
            retaining && count == active.used_ids.len() && source_tail == active.tail,
            "missing compaction boundary or session tail"
        );
        Ok(())
    }
}
