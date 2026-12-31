use std::io::{Read, Write};

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::{failed, now, Result, Store};

/// Format code stored in `channel_archives.format` for zlib-compressed JSON of raw `messages` and `steps` rows.
const ARCHIVE_FORMAT_JSON_ZLIB: i64 = 1;

#[derive(Serialize, Deserialize, PartialEq)]
struct ArchivedMessageRow {
    id: String,
    run_id: String,
    seq: i64,
    sender: String,
    recipients: String,
    kind: i64,
    main: i64,
    body: String,
    verdict: Option<i64>,
    author_id: Option<i64>,
    author_speed: Option<f64>,
    at: i64,
    images: Option<String>,
    thread: Option<i64>,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct ArchivedStepRow {
    id: i64,
    run_id: String,
    handle: String,
    after_seq: i64,
    kind: i64,
    body: String,
    detail: Option<String>,
    at: i64,
    call_id: Option<String>,
    within_call: Option<String>,
    act: Option<i64>,
    images: Option<String>,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct ArchivedPayload {
    messages: Vec<ArchivedMessageRow>,
    steps: Vec<ArchivedStepRow>,
}

fn compress_archive(payload: &ArchivedPayload) -> Result<Vec<u8>> {
    let raw = serde_json::to_vec(payload).map_err(|e| format!("Could not serialize archived chat: {e}."))?;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&raw).map_err(|e| format!("Could not compress archived chat: {e}."))?;
    let compressed = encoder.finish().map_err(|e| format!("Could not finish compressing archived chat: {e}."))?;
    // Verify the blob reads back to the exact same bytes and parses before any rows are deleted.
    let mut decoder = flate2::read::ZlibDecoder::new(compressed.as_slice());
    let mut check = Vec::with_capacity(raw.len());
    decoder.read_to_end(&mut check).map_err(|e| format!("Could not verify compressed archived chat: {e}."))?;
    if check != raw {
        return Err("Compressed archived chat did not verify back to the original rows.".to_owned());
    }
    let _: ArchivedPayload = serde_json::from_slice(&check).map_err(|e| format!("Could not verify archived chat structure: {e}."))?;
    Ok(compressed)
}

fn decompress_archive(format: i64, data: &[u8]) -> Result<ArchivedPayload> {
    if format != ARCHIVE_FORMAT_JSON_ZLIB {
        return Err("This archived chat uses an unsupported format and could not be opened.".to_owned());
    }
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(data).read_to_end(&mut raw).map_err(|e| format!("This archived chat's saved copy could not be read: {e}."))?;
    serde_json::from_slice(&raw).map_err(|e| format!("This archived chat's saved copy could not be decoded: {e}."))
}

struct PackSnapshot {
    payload: ArchivedPayload,
    msg_count: i64,
    max_seq: Option<i64>,
    step_count: i64,
    max_step_id: Option<i64>,
}

impl Store {
    /// Whether `channel_id`'s `messages` and `steps` are currently packed in `channel_archives`.
    pub fn is_packed(&self, channel_id: &str) -> bool {
        self.packed.read().unwrap_or_else(|p| p.into_inner()).contains(channel_id)
    }

    /// Unpacks `channel_id` if it is currently packed. Fast O(1) read-lock check when already unpacked.
    pub(super) fn ensure_unpacked(&self, channel_id: &str) -> Result<()> {
        if self.is_packed(channel_id) {
            self.unpack_channel(channel_id)?;
        }
        Ok(())
    }

    fn read_pack_snapshot(&self, channel_id: &str) -> Result<Option<PackSnapshot>> {
        self.with_reader(|db| {
            if super::query_opt(db, "select archived from channels where id = ?1", [channel_id], |r| r.get::<_, bool>(0))? != Some(true) {
                return Ok(None);
            }
            if db.prepare_cached("select exists(select 1 from channel_archives where channel_id = ?1)").map_err(failed)?.query_row([channel_id], |r| r.get::<_, bool>(0)).map_err(failed)? {
                self.packed.write().unwrap_or_else(|p| p.into_inner()).insert(channel_id.to_owned());
                return Ok(None);
            }
            let messages = super::query_all(
                db,
                "select id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, author_speed, at, images, thread from messages where channel_id = ?1 order by seq",
                [channel_id],
                archived_msg_row,
            )?;
            let steps = super::query_all(
                db,
                "select id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images from steps where channel_id = ?1 order by id",
                [channel_id],
                archived_step_row,
            )?;
            if messages.is_empty() && steps.is_empty() {
                return Ok(None);
            }
            let (msg_count, max_seq) = (messages.len() as i64, messages.last().map(|m| m.seq));
            let (step_count, max_step_id) = (steps.len() as i64, steps.last().map(|s| s.id));
            Ok(Some(PackSnapshot { payload: ArchivedPayload { messages, steps }, msg_count, max_seq, step_count, max_step_id }))
        })
    }

    /// Packs an archived chat's `messages` and `steps` into one zlib-compressed blob in `channel_archives` and
    /// deletes the raw rows in one transaction, after verifying the compressed blob reads back identically.
    /// Reads and compresses without holding the writer lock, then re-checks row counts and max keys before deleting.
    pub fn pack_channel(&self, channel_id: &str) -> Result<bool> {
        if self.is_packed(channel_id) {
            // Something changed while compressing off-lock; leave rows intact for a later sweep.
            return Ok(false);
        }
        let Some(snap) = self.read_pack_snapshot(channel_id)? else { return Ok(false) };
        let compressed = compress_archive(&snap.payload)?;
        let packed_at = now();

        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        // A chat put away with work still open goes on writing: it is packed once that is over.
        let packable: Option<bool> = tx
            .prepare_cached(
                "select archived = 1 and paused_until is null
                   and not exists (select 1 from tasks where channel_id = channels.id and status in (0, 5, 6, 7))
                 from channels where id = ?1",
            )
            .map_err(failed)?
            .query_row([channel_id], |r| r.get(0))
            .optional()
            .map_err(failed)?;
        if packable != Some(true) {
            return Ok(false);
        }
        if tx
            .prepare_cached("select exists(select 1 from channel_archives where channel_id = ?1)")
            .map_err(failed)?
            .query_row([channel_id], |r| r.get::<_, bool>(0))
            .map_err(failed)?
        {
            self.packed.write().unwrap_or_else(|p| p.into_inner()).insert(channel_id.to_owned());
            return Ok(false);
        }
        let (cur_msgs, cur_seq): (i64, Option<i64>) = tx
            .prepare_cached("select count(*), max(seq) from messages where channel_id = ?1")
            .map_err(failed)?
            .query_row([channel_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(failed)?;
        let (cur_steps, cur_step_id): (i64, Option<i64>) = tx
            .prepare_cached("select count(*), max(id) from steps where channel_id = ?1")
            .map_err(failed)?
            .query_row([channel_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(failed)?;
        if (cur_msgs, cur_seq, cur_steps, cur_step_id) != (snap.msg_count, snap.max_seq, snap.step_count, snap.max_step_id) {
            return Ok(false);
        }
        tx.prepare_cached("insert into channel_archives (channel_id, format, data, packed_at) values (?1, ?2, ?3, ?4)")
            .map_err(failed)?
            .execute(params![channel_id, ARCHIVE_FORMAT_JSON_ZLIB, compressed, packed_at])
            .map_err(failed)?;
        tx.prepare_cached("delete from messages where channel_id = ?1").map_err(failed)?.execute([channel_id]).map_err(failed)?;
        tx.prepare_cached("delete from steps where channel_id = ?1").map_err(failed)?.execute([channel_id]).map_err(failed)?;
        tx.commit().map_err(failed)?;
        // Said before the writer lock goes: whoever writes next knows the rows are packed.
        self.packed.write().unwrap_or_else(|p| p.into_inner()).insert(channel_id.to_owned());
        Ok(true)
    }

    /// Restores a packed chat's `messages` and `steps` from `channel_archives`, remapping `steps.id` (and
    /// `agent_last_steps.step_id`) when another chat has reused any of its old step ids. Never deletes the blob
    /// if reading or decoding fails.
    pub fn unpack_channel(&self, channel_id: &str) -> Result<bool> {
        let blob: Option<(i64, Vec<u8>)> = self.with_reader(|db| {
            db.prepare_cached("select format, data from channel_archives where channel_id = ?1")
                .map_err(failed)?
                .query_row([channel_id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()
                .map_err(failed)
        })?;
        let Some((format, data)) = blob else {
            self.packed.write().unwrap_or_else(|p| p.into_inner()).remove(channel_id);
            return Ok(false);
        };
        let payload = decompress_archive(format, &data)?;

        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        if !tx
            .prepare_cached("select exists(select 1 from channel_archives where channel_id = ?1)")
            .map_err(failed)?
            .query_row([channel_id], |r| r.get::<_, bool>(0))
            .map_err(failed)?
        {
            self.packed.write().unwrap_or_else(|p| p.into_inner()).remove(channel_id);
            return Ok(false);
        }
        restore_messages_tx(&tx, channel_id, &payload.messages)?;
        restore_steps_tx(&tx, channel_id, &payload.steps)?;
        tx.prepare_cached("delete from channel_archives where channel_id = ?1").map_err(failed)?.execute([channel_id]).map_err(failed)?;
        tx.commit().map_err(failed)?;
        self.packed.write().unwrap_or_else(|p| p.into_inner()).remove(channel_id);
        Ok(true)
    }

    /// Size in bytes of the compressed blob stored for `channel_id`, if packed.
    #[cfg(test)]
    pub(super) fn archive_blob_len(&self, channel_id: &str) -> Result<Option<usize>> {
        self.with_reader(|db| {
            let len: Option<i64> = db
                .prepare_cached("select length(data) from channel_archives where channel_id = ?1")
                .map_err(failed)?
                .query_row([channel_id], |r| r.get(0))
                .optional()
                .map_err(failed)?;
            Ok(len.map(|n| n.max(0) as usize))
        })
    }
}

fn archived_msg_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ArchivedMessageRow> {
    Ok(ArchivedMessageRow {
        id: r.get(0)?,
        run_id: r.get(1)?,
        seq: r.get(2)?,
        sender: r.get(3)?,
        recipients: r.get(4)?,
        kind: r.get(5)?,
        main: r.get(6)?,
        body: r.get(7)?,
        verdict: r.get(8)?,
        author_id: r.get(9)?,
        author_speed: r.get(10)?,
        at: r.get(11)?,
        images: r.get(12)?,
        thread: r.get(13)?,
    })
}

fn archived_step_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ArchivedStepRow> {
    Ok(ArchivedStepRow {
        id: r.get(0)?,
        run_id: r.get(1)?,
        handle: r.get(2)?,
        after_seq: r.get(3)?,
        kind: r.get(4)?,
        body: r.get(5)?,
        detail: r.get(6)?,
        at: r.get(7)?,
        call_id: r.get(8)?,
        within_call: r.get(9)?,
        act: r.get(10)?,
        images: r.get(11)?,
    })
}

fn restore_messages_tx(tx: &rusqlite::Connection, channel_id: &str, messages: &[ArchivedMessageRow]) -> Result<()> {
    let mut ins = tx
        .prepare_cached(
            "insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, author_speed, at, images, thread)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        )
        .map_err(failed)?;
    for m in messages {
        ins.execute(params![
            m.id,
            channel_id,
            m.run_id,
            m.seq,
            m.sender,
            m.recipients,
            m.kind,
            m.main,
            m.body,
            m.verdict,
            m.author_id,
            m.author_speed,
            m.at,
            m.images,
            m.thread,
        ])
        .map_err(failed)?;
    }
    Ok(())
}

fn restore_steps_tx(tx: &rusqlite::Connection, channel_id: &str, steps: &[ArchivedStepRow]) -> Result<()> {
    if steps.is_empty() {
        return Ok(());
    }
    let max_existing: Option<i64> = tx.prepare_cached("select max(id) from steps").map_err(failed)?.query_row([], |r| r.get(0)).map_err(failed)?;
    let mut has_collision = false;
    if let Some(max_id) = max_existing.filter(|&max_id| steps[0].id <= max_id) {
        let mut check = tx.prepare_cached("select exists(select 1 from steps where id = ?1)").map_err(failed)?;
        for s in steps.iter().take_while(|s| s.id <= max_id) {
            if check.query_row([s.id], |r| r.get::<_, bool>(0)).map_err(failed)? {
                has_collision = true;
                break;
            }
        }
    }
    let mut ins = tx
        .prepare_cached(
            "insert into steps (id, channel_id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )
        .map_err(failed)?;
    let mut next_id = max_existing.unwrap_or(0) + 1;
    let mut remapped = Vec::new();
    for s in steps {
        let id = if has_collision {
            let assigned = next_id;
            next_id += 1;
            remapped.push((s.id, assigned));
            assigned
        } else {
            s.id
        };
        ins.execute(params![id, channel_id, s.run_id, s.handle, s.after_seq, s.kind, s.body, s.detail, s.at, s.call_id, s.within_call, s.act, s.images])
            .map_err(failed)?;
    }
    if !remapped.is_empty() {
        let mut remap = tx.prepare_cached("update agent_last_steps set step_id = ?3 where channel_id = ?1 and step_id = ?2").map_err(failed)?;
        for (old_id, new_id) in remapped {
            remap.execute(params![channel_id, old_id, new_id]).map_err(failed)?;
        }
    }
    Ok(())
}
