use rusqlite::{params, Connection, Row};

use crate::model::{Message, MessageKind, Waiting, ANSWERS, LEAD, USER};
use crate::team;

use super::{
    col_opt_str, col_str, decode_recipients, encode_recipients, exec, failed, message_kind_code, message_kind_from_code, now, parse_task_id, query_all,
    query_opt, random_id, verdict_code, verdict_from_code, waiting_code, Draft, Result, Store,
};

macro_rules! msg_select {
    ($tail:literal) => {
        concat!("select id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, author_speed, at, images, thread from messages ", $tail)
    };
}

#[derive(Clone, Copy)]
pub(super) enum MessageQuery {
    All,
    After(i64),
    Tail(usize),
    Before { seq: i64, limit: usize },
    Thread(i64),
    MainBetween { after: i64, up_to: i64, limit: usize },
}

impl Store {
    fn map_message_row(&self, db: &Connection, channel_id: &str, row: &Row) -> rusqlite::Result<Message> {
        let author_id: Option<i64> = row.get(9)?;
        let author = author_id.map(|aid| self.author_by_id(db, aid, row.get(10)?)).transpose()?;
        Ok(Message {
            id: row.get(0)?,
            channel_id: channel_id.to_owned(),
            run_id: row.get(1)?,
            seq: row.get(2)?,
            from: row.get(3)?,
            to: decode_recipients(col_str(row, 4)?),
            kind: message_kind_from_code(row.get(5)?),
            main: row.get(6)?,
            body: row.get(7)?,
            verdict: row.get::<_, Option<i64>>(8)?.and_then(verdict_from_code),
            author,
            at: row.get(11)?,
            images: col_opt_str(row, 12)?.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default(),
            thread: row.get::<_, Option<i64>>(13)?.map(|id| id.to_string()),
        })
    }

    pub(super) fn query_messages(&self, db: &Connection, channel_id: &str, query: MessageQuery) -> Result<(Vec<Message>, bool)> {
        let map = |row: &Row| self.map_message_row(db, channel_id, row);
        let (mut out, reverse, limit) = match query {
            MessageQuery::All => (query_all(db, msg_select!("where channel_id = ?1 order by seq"), [channel_id], map)?, false, None),
            MessageQuery::After(seq) => {
                (query_all(db, msg_select!("where channel_id = ?1 and seq > ?2 order by seq"), params![channel_id, seq], map)?, false, None)
            }
            MessageQuery::Thread(tid) => {
                (query_all(db, msg_select!("where channel_id = ?1 and thread = ?2 order by seq"), params![channel_id, tid], map)?, false, None)
            }
            MessageQuery::Tail(n) => (
                query_all(db, msg_select!("where channel_id = ?1 order by seq desc limit ?2"), params![channel_id, n.saturating_add(1) as i64], map)?,
                true,
                Some(n),
            ),
            MessageQuery::Before { seq, limit: n } => (
                query_all(
                    db,
                    msg_select!("where channel_id = ?1 and seq < ?2 order by seq desc limit ?3"),
                    params![channel_id, seq, n.saturating_add(1) as i64],
                    map,
                )?,
                true,
                Some(n),
            ),
            MessageQuery::MainBetween { after, up_to, limit: n } => (
                query_all(
                    db,
                    msg_select!("where channel_id = ?1 and main = 1 and seq > ?2 and seq <= ?3 order by seq desc limit ?4"),
                    params![channel_id, after, up_to, n as i64],
                    map,
                )?,
                true,
                None,
            ),
        };
        let has_more = limit.is_some_and(|n| out.len() > n);
        if let Some(n) = limit.filter(|_| has_more) {
            out.truncate(n);
        }
        if reverse {
            out.reverse();
        }
        Ok((out, has_more))
    }

    pub fn messages(&self, channel_id: &str) -> Result<Vec<Message>> {
        self.ensure_unpacked(channel_id)?;
        self.with_reader(|db| Ok(self.query_messages(db, channel_id, MessageQuery::All)?.0))
    }

    /// Loads up to `limit` messages strictly before `before_seq` (oldest first), returning `(messages, has_more)`.
    pub fn messages_before(&self, channel_id: &str, before_seq: i64, limit: usize) -> Result<(Vec<Message>, bool)> {
        self.ensure_unpacked(channel_id)?;
        self.with_reader(|db| self.query_messages(db, channel_id, MessageQuery::Before { seq: before_seq, limit: limit.clamp(1, 2000) }))
    }

    /// Every message in a specific task thread, oldest first, using the partial `messages_by_thread` index.
    pub fn thread_messages(&self, channel_id: &str, thread: &str) -> Result<Vec<Message>> {
        self.ensure_unpacked(channel_id)?;
        let Some(tid) = parse_task_id(thread) else { return Ok(Vec::new()) };
        self.with_reader(|db| Ok(self.query_messages(db, channel_id, MessageQuery::Thread(tid))?.0))
    }

    /// Returns up to `limit` newest main-thread messages in `(after_seq, up_to_seq]`, ordered oldest first.
    pub fn main_messages_between(&self, channel_id: &str, after_seq: i64, up_to_seq: i64, limit: usize) -> Result<Vec<Message>> {
        if limit == 0 || up_to_seq <= after_seq {
            return Ok(Vec::new());
        }
        self.ensure_unpacked(channel_id)?;
        self.with_reader(|db| Ok(self.query_messages(db, channel_id, MessageQuery::MainBetween { after: after_seq, up_to: up_to_seq, limit })?.0))
    }

    pub fn post(&self, draft: Draft<'_>) -> Result<Message> {
        let (id, at) = (random_id(8), now());
        self.ensure_unpacked(draft.channel_id)?;
        let seq = self.post_tx(&draft, &id, at)?;
        self.invalidate_snapshot();
        Ok(Message {
            id,
            channel_id: draft.channel_id.to_owned(),
            run_id: draft.run_id.to_owned(),
            seq,
            from: draft.from.to_owned(),
            to: draft.to,
            kind: draft.kind,
            main: draft.main,
            body: draft.body.to_owned(),
            images: draft.images,
            verdict: draft.verdict,
            author: draft.author,
            thread: draft.thread.map(str::to_owned),
            at,
        })
    }

    fn post_tx(&self, draft: &Draft<'_>, id: &str, at: i64) -> Result<i64> {
        // Quiet lines (skills, automations, answers) are not replies.
        let reply = draft.main && !matches!(draft.kind, MessageKind::Skill | MessageKind::Automation | MessageKind::Scheduled) && draft.from != ANSWERS;
        let is_user_reply = reply && draft.from != USER;
        let next_waiting = is_user_reply.then(|| team::waiting(draft.kind, draft.body)).flatten();
        let next_question = (next_waiting == Some(Waiting::Question)).then(|| team::question_line(draft.body));
        let (is_user, clear_draft) = (draft.from == USER, draft.main && draft.from == USER);
        let images_json = (!draft.images.is_empty()).then(|| serde_json::to_string(&draft.images).ok()).flatten();
        let thread_id = draft.thread.and_then(parse_task_id);

        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        let author_id = draft.author.as_ref().map(|a| self.resolve_author_in_tx(&tx, a)).transpose()?;
        let seq: i64 = query_opt(
            &tx,
            "update channels
             set last_seq = last_seq + 1,
                 draft = case when ?2 then null else draft end,
                 has_draft_images = case when ?2 then 0 else has_draft_images end,
                 unread_count = case when ?3 and last_seq + 1 > read_seq then unread_count + 1 else unread_count end,
                 replied_at = case when ?3 then ?4 else replied_at end,
                 waiting = case when ?5 then null when ?3 then ?6 else waiting end,
                 question = case when ?5 then null when ?3 then ?7 else question end,
                 suggestion = case when ?5 or ?3 then null else suggestion end
             where id = ?1 returning last_seq",
            params![draft.channel_id, clear_draft, is_user_reply, at, is_user, next_waiting.map(waiting_code), next_question.as_deref()],
            |r| r.get(0),
        )?
        .ok_or_else(|| "That channel no longer exists.".to_owned())?;
        if clear_draft {
            exec(&tx, "delete from channel_draft_images where channel_id = ?1", [draft.channel_id])?;
        }
        exec(
            &tx,
            "insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, author_speed, at, images, thread)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                id,
                draft.channel_id,
                draft.run_id,
                seq,
                draft.from,
                encode_recipients(&draft.to),
                message_kind_code(draft.kind),
                draft.main,
                draft.body,
                draft.verdict.map(verdict_code),
                author_id,
                draft.author.as_ref().and_then(|a| a.speed),
                at,
                images_json,
                thread_id,
            ],
        )?;
        if let Some(tid) = thread_id {
            // Only subagent replies (workers/reviewer) count as replies on a task row.
            let subagent_reply = i64::from(!matches!(draft.kind, MessageKind::Moved | MessageKind::Task) && draft.from != LEAD && draft.from != USER);
            exec(
                &tx,
                "update tasks set replies = replies + ?4, updated_at = ?3 where channel_id = ?1 and id = ?2",
                params![draft.channel_id, tid, at, subagent_reply],
            )?;
        }
        tx.commit().map_err(failed)?;
        Ok(seq)
    }

    /// Removes one message from a channel (used when cancelling or editing a queued user message before a run reads it)
    /// and returns its original body if it existed.
    pub fn delete_message(&self, channel_id: &str, message_id: &str) -> Result<Option<String>> {
        self.ensure_unpacked(channel_id)?;
        query_opt(&self.lock(), "delete from messages where channel_id = ?1 and id = ?2 returning body", params![channel_id, message_id], |r| r.get(0))
    }

    /// The `seq` of a channel's newest message: 0 before its first. O(1) primary-key lookup on `channels`.
    pub fn newest(&self, channel_id: &str) -> Result<i64> {
        self.with_reader(|db| Ok(query_opt(db, "select last_seq from channels where id = ?1", [channel_id], |r| r.get(0))?.unwrap_or(0)))
    }

    /// The words of the first message `sender` wrote in a channel, None before one.
    pub fn first_body(&self, channel_id: &str, sender: &str) -> Result<Option<String>> {
        self.ensure_unpacked(channel_id)?;
        self.with_reader(|db| {
            query_opt(
                db,
                "select body from messages where channel_id = ?1 and main = 1 and sender = ?2 order by seq limit 1",
                params![channel_id, sender],
                |r| r.get(0),
            )
        })
    }

    pub fn latest_main_seq_before(&self, channel_id: &str, sender: &str, before_seq: i64) -> Result<i64> {
        self.ensure_unpacked(channel_id)?;
        self.with_reader(|db| {
            db.prepare_cached("select coalesce(max(seq), 0) from messages where channel_id = ?1 and main = 1 and sender = ?2 and seq < ?3")
                .map_err(failed)?
                .query_row(params![channel_id, sender, before_seq], |r| r.get(0))
                .map_err(failed)
        })
    }

    /// The run of the channel's newest main message, if it has one.
    pub fn newest_main_run(&self, channel_id: &str) -> Result<Option<String>> {
        self.ensure_unpacked(channel_id)?;
        self.with_reader(|db| {
            query_opt(db, "select run_id from messages where channel_id = ?1 and main = 1 order by seq desc limit 1", [channel_id], |r| r.get(0))
        })
    }
}
