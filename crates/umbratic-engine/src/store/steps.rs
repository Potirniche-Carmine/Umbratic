use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::model::{MessageImage, Step, StepKind};
use crate::providers::Did;

use super::{col_opt_str, failed, now, query_all, step_act_code, step_act_from_code, step_kind_code, step_kind_from_code, QueuedStep, Result, Store};

macro_rules! step_select {
    ($tail:literal) => {
        concat!("select id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images from steps ", $tail)
    };
}

const INSERT_STEP: &str = "insert into steps (channel_id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images)
    values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)";
const UPSERT_LAST_TOOL_STEP: &str =
    "insert into agent_last_steps (channel_id, handle, step_id, run_id, after_seq, body, detail, at, call_id, within_call, act, images)
    values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
    on conflict (channel_id, handle) do update set
      step_id = excluded.step_id, run_id = excluded.run_id, after_seq = excluded.after_seq,
      body = excluded.body, detail = excluded.detail, at = excluded.at, call_id = excluded.call_id,
      within_call = excluded.within_call, act = excluded.act, images = excluded.images
    where excluded.step_id > agent_last_steps.step_id";

/// A step's pictures as its row keeps them: a JSON list, or nothing for none.
fn images_json(images: &[MessageImage]) -> Option<String> {
    (!images.is_empty()).then(|| serde_json::to_string(images).ok()).flatten()
}

fn map_step_row(channel_id: &str, row: &Row) -> rusqlite::Result<Step> {
    Ok(Step {
        id: row.get(0)?,
        channel_id: channel_id.to_owned(),
        run_id: row.get(1)?,
        handle: row.get(2)?,
        after: row.get(3)?,
        kind: step_kind_from_code(row.get(4)?),
        body: row.get(5)?,
        detail: row.get(6)?,
        at: row.get(7)?,
        call: row.get(8)?,
        within: row.get(9)?,
        act: row.get::<_, Option<i64>>(10)?.and_then(step_act_from_code),
        images: col_opt_str(row, 11)?.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default(),
    })
}

fn insert_steps_slice_tx(db: &Connection, prepared: &[(QueuedStep, Vec<MessageImage>)], indices: &[usize]) -> Result<Vec<Step>> {
    let tx = db.unchecked_transaction().map_err(failed)?;
    let mut produced = Vec::with_capacity(indices.len());
    let mut last_tool_idx: HashMap<(&str, &str), usize> = HashMap::new();
    let mut counts: HashMap<&str, i64> = HashMap::new();
    {
        let mut stmt = tx.prepare_cached(INSERT_STEP).map_err(failed)?;
        for &pos in indices {
            let (item, images) = &prepared[pos];
            stmt.execute(params![
                item.channel_id,
                item.run_id,
                item.handle,
                item.after,
                step_kind_code(item.did.kind),
                item.did.body,
                item.did.detail,
                item.at,
                item.did.call,
                item.did.within,
                item.did.act.map(step_act_code),
                images_json(images)
            ])
            .map_err(failed)?;
            let step_id = tx.last_insert_rowid();
            if item.did.kind == StepKind::Tool {
                last_tool_idx.insert((&item.channel_id, &item.handle), produced.len());
            }
            *counts.entry(&item.channel_id).or_default() += 1;
            produced.push(Step {
                id: step_id,
                channel_id: item.channel_id.clone(),
                run_id: item.run_id.clone(),
                handle: item.handle.clone(),
                after: item.after,
                kind: item.did.kind,
                body: item.did.body.clone(),
                detail: item.did.detail.clone(),
                at: item.at,
                call: item.did.call.clone(),
                within: item.did.within.clone(),
                act: item.did.act,
                images: images.clone(),
            });
        }
    }
    if !last_tool_idx.is_empty() {
        let mut upsert = tx.prepare_cached(UPSERT_LAST_TOOL_STEP).map_err(failed)?;
        for idx in last_tool_idx.into_values() {
            let s = &produced[idx];
            upsert
                .execute(params![
                    s.channel_id,
                    s.handle,
                    s.id,
                    s.run_id,
                    s.after,
                    s.body,
                    s.detail,
                    s.at,
                    s.call,
                    s.within,
                    s.act.map(step_act_code),
                    images_json(&s.images)
                ])
                .map_err(failed)?;
        }
    }
    if !counts.is_empty() {
        let mut bump = tx.prepare_cached("update channels set step_count = step_count + ?2 where id = ?1").map_err(failed)?;
        for (ch, delta) in counts {
            bump.execute(params![ch, delta]).map_err(failed)?;
        }
    }
    tx.commit().map_err(failed)?;
    Ok(produced)
}

impl Store {
    fn prepare_steps(&self, items: Vec<QueuedStep>) -> Vec<(QueuedStep, Vec<MessageImage>)> {
        items
            .into_iter()
            .map(|mut item| {
                let images = self.keep_pictures(&item.channel_id, std::mem::take(&mut item.did.seen));
                (item, images)
            })
            .collect()
    }

    /// Keeps one thing an agent did in a turn that began after the message with the `seq` `after`.
    #[expect(clippy::too_many_arguments, reason = "public signature kept for concurrent engine.rs callers")]
    pub fn add_step(&self, channel_id: &str, run_id: &str, handle: &str, after: i64, did: Did) -> Result<Step> {
        self.ensure_unpacked(channel_id)?;
        let prepared = self.prepare_steps(vec![QueuedStep {
            channel_id: channel_id.to_owned(),
            run_id: run_id.to_owned(),
            handle: handle.to_owned(),
            after,
            at: now(),
            did,
        }]);
        let db = self.lock();
        let mut out = insert_steps_slice_tx(&db, &prepared, &[0])?;
        Ok(out.remove(0))
    }

    /// Inserts a heterogeneous batch of steps (across channels and agents) in a single SQLite WAL transaction.
    /// Copies any referenced picture files to disk before acquiring the writer mutex. If the combined transaction
    /// fails (for example, because one channel was deleted mid-turn), falls back per-channel so live channels' steps
    /// are still persisted.
    pub fn add_steps_multi(&self, items: Vec<QueuedStep>) -> Vec<Step> {
        if items.is_empty() {
            return Vec::new();
        }
        let prepared = self.prepare_steps(items);
        let all: Vec<usize> = (0..prepared.len()).collect();
        let db = self.lock();
        if let Ok(steps) = insert_steps_slice_tx(&db, &prepared, &all) {
            return steps;
        }
        // Retry channel-by-channel so a single deleted channel cannot discard steps for concurrent live channels.
        let mut by_channel: HashMap<&str, Vec<usize>> = HashMap::new();
        for (idx, (item, _)) in prepared.iter().enumerate() {
            by_channel.entry(&item.channel_id).or_default().push(idx);
        }
        let mut ordered = Vec::with_capacity(prepared.len());
        for indices in by_channel.into_values() {
            if let Ok(steps) = insert_steps_slice_tx(&db, &prepared, &indices) {
                ordered.extend(indices.into_iter().zip(steps));
            }
        }
        ordered.sort_by_key(|(idx, _)| *idx);
        ordered.into_iter().map(|(_, step)| step).collect()
    }

    /// Keeps a batch of steps from one agent turn in a single SQLite transaction and lock acquisition.
    #[expect(clippy::too_many_arguments, reason = "public signature kept for bench callers")]
    pub fn add_steps_batch(&self, channel_id: &str, run_id: &str, handle: &str, after: i64, items: Vec<Did>) -> Result<Vec<Step>> {
        self.ensure_unpacked(channel_id)?;
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let at = now();
        let queued: Vec<QueuedStep> = items
            .into_iter()
            .map(|did| QueuedStep { channel_id: channel_id.to_owned(), run_id: run_id.to_owned(), handle: handle.to_owned(), after, at, did })
            .collect();
        let prepared = self.prepare_steps(queued);
        let all: Vec<usize> = (0..prepared.len()).collect();
        insert_steps_slice_tx(&self.lock(), &prepared, &all)
    }

    /// Bounds long-term step-log growth for a channel: when stored steps exceed `max_steps + 500`, deletes the
    /// oldest steps beyond `max_steps` (never deleting steps from `keep_run_id`) and reclaims freed pages.
    pub fn prune_steps(&self, channel_id: &str, keep_run_id: Option<&str>, max_steps: usize) -> Result<usize> {
        let max_steps = max_steps as i64;
        let should_prune = self.with_reader(|db| {
            let count: i64 = db
                .prepare_cached("select step_count from channels where id = ?1")
                .map_err(failed)?
                .query_row([channel_id], |r| r.get(0))
                .optional()
                .map_err(failed)?
                .unwrap_or(0);
            if count <= max_steps + 500 {
                return Ok(false);
            }
            if let Some(keep) = keep_run_id {
                return db
                    .prepare_cached("select exists(select 1 from steps where channel_id = ?1 and run_id <> ?2 limit 1)")
                    .map_err(failed)?
                    .query_row(params![channel_id, keep], |r| r.get(0))
                    .map_err(failed);
            }
            Ok(true)
        })?;
        if !should_prune {
            return Ok(0);
        }
        let pictures: Vec<Option<String>> = {
            let db = self.lock();
            let Some(cutoff_id) = db
                .prepare_cached("select id from steps where channel_id = ?1 order by id desc limit 1 offset ?2")
                .map_err(failed)?
                .query_row(params![channel_id, max_steps], |r| r.get::<_, i64>(0))
                .optional()
                .map_err(failed)?
            else {
                return Ok(0);
            };
            // Each deleted step's pictures, so their copies go with it.
            let pictures: Vec<Option<String>> = match keep_run_id {
                Some(keep) => db
                    .prepare_cached("delete from steps where channel_id = ?1 and id <= ?2 and run_id <> ?3 returning images")
                    .map_err(failed)?
                    .query_map(params![channel_id, cutoff_id, keep], |r| r.get(0))
                    .map_err(failed)?
                    .collect::<rusqlite::Result<_>>()
                    .map_err(failed)?,
                None => db
                    .prepare_cached("delete from steps where channel_id = ?1 and id <= ?2 returning images")
                    .map_err(failed)?
                    .query_map(params![channel_id, cutoff_id], |r| r.get(0))
                    .map_err(failed)?
                    .collect::<rusqlite::Result<_>>()
                    .map_err(failed)?,
            };
            if !pictures.is_empty() {
                let _ = db
                    .prepare_cached("update channels set step_count = (select count(*) from steps where channel_id = ?1) where id = ?1")
                    .map_err(failed)?
                    .execute([channel_id])
                    .map_err(failed)?;
                Self::reclaim_freelist(&db, Some(256));
            }
            pictures
        };
        let deleted = pictures.len();
        // Remove orphaned image files after releasing the SQLite writer mutex.
        for raw in pictures.into_iter().flatten() {
            for image in serde_json::from_str::<Vec<MessageImage>>(&raw).unwrap_or_default() {
                let _ = std::fs::remove_file(&image.path);
            }
        }
        if deleted > 0 {
            crate::log_debug!("store", "pruned {deleted} old step(s) from channel {channel_id}");
        }
        Ok(deleted)
    }

    /// Paginated step history for one agent in a run, always returned oldest-first. When `limit` is set, fetches the
    /// newest `limit` steps (or those strictly before `before_id`) via a reverse index seek on `steps_by_agent`.
    #[expect(clippy::too_many_arguments, reason = "public signature kept for concurrent engine.rs callers")]
    pub fn steps_page(&self, channel_id: &str, run_id: &str, handle: &str, limit: Option<usize>, before_id: Option<i64>) -> Result<Vec<Step>> {
        self.ensure_unpacked(channel_id)?;
        self.with_reader(|db| {
            let map = |r: &Row| map_step_row(channel_id, r);
            let Some(limit) = limit else {
                return query_all(
                    db,
                    step_select!("where channel_id = ?1 and run_id = ?2 and handle = ?3 order by id"),
                    params![channel_id, run_id, handle],
                    map,
                );
            };
            let capped = limit.clamp(1, 500) as i64;
            let mut out = match before_id {
                Some(before) => query_all(
                    db,
                    step_select!("where channel_id = ?1 and run_id = ?2 and handle = ?3 and id < ?4 order by id desc limit ?5"),
                    params![channel_id, run_id, handle, before, capped],
                    map,
                )?,
                None => query_all(
                    db,
                    step_select!("where channel_id = ?1 and run_id = ?2 and handle = ?3 order by id desc limit ?4"),
                    params![channel_id, run_id, handle, capped],
                    map,
                )?,
            };
            out.reverse();
            Ok(out)
        })
    }

    /// The files outside its folder that a chat's agents read or changed and whose path ends in `reference`, by the full
    /// paths their CLIs gave, the newest first.
    pub fn files_touched(&self, channel_id: &str, reference: &str) -> Result<Vec<PathBuf>> {
        self.ensure_unpacked(channel_id)?;
        let name = Path::new(reference).file_name().and_then(|n| n.to_str()).unwrap_or(reference);
        // Literal `act in (0, 1) and detail is not null` matches the `steps_files_touched` partial index.
        let details: Vec<String> = self.with_reader(|db| {
            query_all(
                db,
                "select detail from steps where channel_id = ?1 and act in (0, 1) and detail is not null and instr(detail, ?2) > 0 order by id desc",
                params![channel_id, name],
                |r| r.get(0),
            )
        })?;
        Ok(details.iter().flat_map(|d| d.lines()).map(PathBuf::from).filter(|p| p.is_absolute() && p.ends_with(reference)).collect())
    }

    pub(super) fn last_steps_in(db: &Connection, channel_id: &str) -> Result<Vec<Step>> {
        let mut out = query_all(
            db,
            "select step_id, run_id, handle, after_seq, 1, body, detail, at, call_id, within_call, act, images from agent_last_steps where channel_id = ?1",
            [channel_id],
            |r| map_step_row(channel_id, r),
        )?;
        out.sort_unstable_by_key(|s| s.id);
        Ok(out)
    }

    /// The last tool each agent of a channel used, in any run.
    pub fn last_steps(&self, channel_id: &str) -> Result<Vec<Step>> {
        self.with_reader(|db| Self::last_steps_in(db, channel_id))
    }
}
