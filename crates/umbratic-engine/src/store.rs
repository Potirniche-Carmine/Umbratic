//! What Umbratic keeps between launches: folders, workstreams with their teams, every message, what each agent did
//! in its turns, and each agent's CLI session. One SQLite file in the data folder.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::model::{Author, Folder, Message, MessageKind, ProviderId, Step, StepKind, TeamChoice, Verdict};

pub struct Store {
    db: Mutex<Connection>,
}

/// A workstream as stored. The engine adds what it knows live (who is working) before it reaches the interface.
pub struct StoredWorkstream {
    pub id: String,
    pub folder_id: String,
    pub name: String,
    pub team: TeamChoice,
    pub unread: u32,
}

/// A message about to be stored: the store gives it its id, place and time.
pub struct Draft<'a> {
    pub workstream_id: &'a str,
    pub run_id: &'a str,
    pub from: &'a str,
    pub to: Vec<String>,
    pub kind: MessageKind,
    pub main: bool,
    pub body: &'a str,
    pub verdict: Option<Verdict>,
    pub author: Option<Author>,
}

type Result<T> = std::result::Result<T, String>;

fn failed(error: rusqlite::Error) -> String {
    format!("Umbratic could not read or write its data: {error}.")
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as i64).unwrap_or(0)
}

/// A random name for a record or a run.
pub fn random_id(bytes: usize) -> String {
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw).expect("the system has no source of random numbers");
    raw.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn word<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value).ok().and_then(|value| value.as_str().map(str::to_owned)).unwrap_or_default()
}

fn from_word<T: serde::de::DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(text.to_owned())).ok()
}

impl Store {
    pub fn open(file: &Path) -> Result<Store> {
        let db = Connection::open(file).map_err(failed)?;
        db.busy_timeout(Duration::from_secs(5)).map_err(failed)?;
        db.execute_batch(
            "pragma journal_mode = wal;
             pragma foreign_keys = on;
             create table if not exists folders (id text primary key, name text not null, path text not null, created_at integer not null);
             create table if not exists workstreams (id text primary key, folder_id text not null references folders(id) on delete cascade,
               name text not null, team text not null, read_seq integer not null default 0, created_at integer not null);
             create table if not exists messages (id text primary key, workstream_id text not null references workstreams(id) on delete cascade,
               run_id text not null, seq integer not null, sender text not null, recipients text not null, kind text not null,
               main integer not null, body text not null, verdict text, author text, at integer not null);
             create index if not exists messages_by_workstream on messages (workstream_id, seq);
             create table if not exists sessions (workstream_id text not null references workstreams(id) on delete cascade,
               handle text not null, provider text not null, session text not null, primary key (workstream_id, handle));
             create table if not exists steps (id integer primary key autoincrement,
               workstream_id text not null references workstreams(id) on delete cascade, run_id text not null, handle text not null,
               after_seq integer not null, kind text not null, body text not null, detail text, at integer not null);
             create index if not exists steps_by_agent on steps (workstream_id, run_id, handle, id);
             create table if not exists settings (key text primary key, value text not null);",
        )
        .map_err(failed)?;
        // An earlier Umbratic kept a `settings (key, payload)` table in the same SQLite file. Move it aside so the
        // current engine gets its own `settings (key, value)` table without losing the old rows.
        let has_setting_value: bool =
            db.query_row("select count(*) from pragma_table_info('settings') where name = 'value'", [], |row| row.get(0)).map_err(failed)?;
        if !has_setting_value {
            let has_legacy: bool = db
                .query_row("select count(*) from sqlite_master where type = 'table' and name = 'legacy_settings'", [], |row| row.get(0))
                .map_err(failed)?;
            let sql = if has_legacy {
                "drop table settings;
                 create table settings (key text primary key, value text not null);"
            } else {
                "alter table settings rename to legacy_settings;
                 create table settings (key text primary key, value text not null);"
            };
            db.execute_batch(sql).map_err(failed)?;
        }
        // What an agent was last told of its teammates, kept since a session can outlive a change of team.
        let has_roster: bool =
            db.query_row("select count(*) from pragma_table_info('sessions') where name = 'roster'", [], |row| row.get(0)).map_err(failed)?;
        if !has_roster {
            db.execute_batch("alter table sessions add column roster text").map_err(failed)?;
        }
        // The lead was the orchestrator and the reviewer was QA, by handle `orchestrator` and `qa`. What was kept
        // under those names is carried over. An agent's CLI session was told the old ones, so the agents of such a
        // workstream start anew: the chat stays, and each is told its team again at its next turn.
        db.execute_batch(
            r#"delete from sessions where workstream_id in (select workstream_id from sessions where handle in ('orchestrator', 'qa'));
               update workstreams set team = replace(replace(team, '"orchestrator":', '"lead":'), '"qa":', '"reviewer":') where team like '%"orchestrator":%';
               update messages set sender = 'lead' where sender = 'orchestrator';
               update messages set sender = 'reviewer' where sender = 'qa';
               update messages set recipients = replace(replace(recipients, '"orchestrator"', '"lead"'), '"qa"', '"reviewer"')
                 where recipients like '%"orchestrator"%' or recipients like '%"qa"%';
               update messages set author = replace(replace(author, '"role":"orchestrator"', '"role":"lead"'), '"role":"qa"', '"role":"reviewer"')
                 where author like '%"role":"orchestrator"%' or author like '%"role":"qa"%';
               update steps set handle = 'lead' where handle = 'orchestrator';
               update steps set handle = 'reviewer' where handle = 'qa';
               update settings set value = replace(value, '"qaRounds":', '"reviewRounds":') where value like '%"qaRounds":%';"#,
        )
        .map_err(failed)?;
        Ok(Store { db: Mutex::new(db) })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn folders(&self) -> Result<Vec<Folder>> {
        let db = self.db();
        let mut query = db.prepare("select id, name, path from folders order by created_at, rowid").map_err(failed)?;
        let rows = query.query_map([], |row| Ok(Folder { id: row.get(0)?, name: row.get(1)?, path: row.get(2)? })).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    pub fn folder(&self, id: &str) -> Result<Folder> {
        self.db()
            .query_row("select id, name, path from folders where id = ?1", [id], |row| Ok(Folder { id: row.get(0)?, name: row.get(1)?, path: row.get(2)? }))
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That folder is no longer in the list.".to_owned())
    }

    pub fn add_folder(&self, name: &str, path: &str) -> Result<Folder> {
        let folder = Folder { id: random_id(8), name: name.to_owned(), path: path.to_owned() };
        self.db()
            .execute("insert into folders (id, name, path, created_at) values (?1, ?2, ?3, ?4)", params![folder.id, folder.name, folder.path, now()])
            .map_err(failed)?;
        Ok(folder)
    }

    pub fn rename_folder(&self, id: &str, name: &str) -> Result<()> {
        self.db().execute("update folders set name = ?2 where id = ?1", params![id, name]).map_err(failed).map(drop)
    }

    pub fn remove_folder(&self, id: &str) -> Result<()> {
        self.db().execute("delete from folders where id = ?1", [id]).map_err(failed).map(drop)
    }

    const WORKSTREAM: &'static str = "select w.id, w.folder_id, w.name, w.team,
        (select count(*) from messages m where m.workstream_id = w.id and m.main = 1 and m.sender <> 'user' and m.seq > w.read_seq)
        from workstreams w";

    fn workstream_row(row: &Row) -> rusqlite::Result<(String, String, String, String, u32)> {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
    }

    fn workstream_from((id, folder_id, name, team, unread): (String, String, String, String, u32)) -> Result<StoredWorkstream> {
        let team = serde_json::from_str(&team).map_err(|_| format!("The team of the workstream {name} could not be read."))?;
        Ok(StoredWorkstream { id, folder_id, name, team, unread })
    }

    pub fn workstreams(&self) -> Result<Vec<StoredWorkstream>> {
        let db = self.db();
        let mut query = db.prepare(&format!("{} order by w.created_at, w.rowid", Self::WORKSTREAM)).map_err(failed)?;
        let rows = query.query_map([], Self::workstream_row).map_err(failed)?.collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?;
        rows.into_iter().map(Self::workstream_from).collect()
    }

    pub fn workstream(&self, id: &str) -> Result<StoredWorkstream> {
        let row = self
            .db()
            .query_row(&format!("{} where w.id = ?1", Self::WORKSTREAM), [id], Self::workstream_row)
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That workstream no longer exists.".to_owned())?;
        Self::workstream_from(row)
    }

    /// The team of the folder's newest workstream: what a new one starts with.
    pub fn newest_team(&self, folder_id: &str) -> Result<Option<TeamChoice>> {
        let team: Option<String> = self
            .db()
            .query_row("select team from workstreams where folder_id = ?1 order by created_at desc, rowid desc limit 1", [folder_id], |row| row.get(0))
            .optional()
            .map_err(failed)?;
        Ok(team.and_then(|team| serde_json::from_str(&team).ok()))
    }

    pub fn add_workstream(&self, folder_id: &str, name: &str, team: &TeamChoice) -> Result<String> {
        let id = random_id(8);
        let team = serde_json::to_string(team).map_err(|error| error.to_string())?;
        self.db()
            .execute("insert into workstreams (id, folder_id, name, team, created_at) values (?1, ?2, ?3, ?4, ?5)", params![id, folder_id, name, team, now()])
            .map_err(failed)?;
        Ok(id)
    }

    pub fn rename_workstream(&self, id: &str, name: &str) -> Result<()> {
        self.db().execute("update workstreams set name = ?2 where id = ?1", params![id, name]).map_err(failed).map(drop)
    }

    pub fn remove_workstream(&self, id: &str) -> Result<()> {
        self.db().execute("delete from workstreams where id = ?1", [id]).map_err(failed).map(drop)
    }

    pub fn set_team(&self, id: &str, team: &TeamChoice) -> Result<()> {
        let team = serde_json::to_string(team).map_err(|error| error.to_string())?;
        self.db().execute("update workstreams set team = ?2 where id = ?1", params![id, team]).map_err(failed).map(drop)
    }

    pub fn mark_read(&self, id: &str) -> Result<()> {
        self.db()
            .execute("update workstreams set read_seq = (select coalesce(max(seq), 0) from messages where workstream_id = ?1) where id = ?1", [id])
            .map_err(failed)
            .map(drop)
    }

    pub fn post(&self, draft: Draft) -> Result<Message> {
        let db = self.db();
        let seq: i64 =
            db.query_row("select coalesce(max(seq), 0) + 1 from messages where workstream_id = ?1", [draft.workstream_id], |row| row.get(0)).map_err(failed)?;
        let message = Message {
            id: random_id(8),
            workstream_id: draft.workstream_id.to_owned(),
            run_id: draft.run_id.to_owned(),
            seq,
            from: draft.from.to_owned(),
            to: draft.to,
            kind: draft.kind,
            main: draft.main,
            body: draft.body.to_owned(),
            verdict: draft.verdict,
            author: draft.author,
            at: now(),
        };
        db.execute(
            "insert into messages (id, workstream_id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                message.id,
                message.workstream_id,
                message.run_id,
                message.seq,
                message.from,
                serde_json::to_string(&message.to).unwrap_or_default(),
                word(&message.kind),
                message.main,
                message.body,
                message.verdict.as_ref().map(word),
                message.author.as_ref().and_then(|author| serde_json::to_string(author).ok()),
                message.at,
            ],
        )
        .map_err(failed)?;
        Ok(message)
    }

    /// The `seq` of a workstream's newest message: 0 before its first.
    pub fn newest(&self, workstream_id: &str) -> Result<i64> {
        self.db().query_row("select coalesce(max(seq), 0) from messages where workstream_id = ?1", [workstream_id], |row| row.get(0)).map_err(failed)
    }

    /// Keeps one thing an agent did in a turn that began after the message with the `seq` `after`.
    #[allow(clippy::too_many_arguments)]
    pub fn add_step(&self, workstream_id: &str, run_id: &str, handle: &str, after: i64, kind: StepKind, body: &str, detail: Option<&str>) -> Result<Step> {
        let db = self.db();
        let at = now();
        db.execute(
            "insert into steps (workstream_id, run_id, handle, after_seq, kind, body, detail, at) values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![workstream_id, run_id, handle, after, word(&kind), body, detail, at],
        )
        .map_err(failed)?;
        Ok(Step {
            id: db.last_insert_rowid(),
            workstream_id: workstream_id.to_owned(),
            run_id: run_id.to_owned(),
            handle: handle.to_owned(),
            after,
            kind,
            body: body.to_owned(),
            detail: detail.map(str::to_owned),
            at,
        })
    }

    /// The steps of a workstream that `which` picks, with what it is given after the workstream, oldest first.
    fn steps_where(&self, workstream_id: &str, which: &str, given: &[&str]) -> Result<Vec<Step>> {
        let db = self.db();
        let asked = format!("select id, run_id, handle, after_seq, kind, body, detail, at from steps where workstream_id = ?1 and {which} order by id");
        let mut query = db.prepare(&asked).map_err(failed)?;
        let rows = query
            .query_map(rusqlite::params_from_iter(std::iter::once(&workstream_id).chain(given)), |row| {
                let kind: String = row.get(4)?;
                Ok(Step {
                    id: row.get(0)?,
                    workstream_id: workstream_id.to_owned(),
                    run_id: row.get(1)?,
                    handle: row.get(2)?,
                    after: row.get(3)?,
                    kind: from_word(&kind).unwrap_or(StepKind::Text),
                    body: row.get(5)?,
                    detail: row.get(6)?,
                    at: row.get(7)?,
                })
            })
            .map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    /// Everything one agent did in a run, oldest first.
    pub fn steps(&self, workstream_id: &str, run_id: &str, handle: &str) -> Result<Vec<Step>> {
        self.steps_where(workstream_id, "run_id = ?2 and handle = ?3", &[run_id, handle])
    }

    /// The last tool each agent of a workstream used, in any run.
    pub fn last_steps(&self, workstream_id: &str) -> Result<Vec<Step>> {
        self.steps_where(workstream_id, "id in (select max(id) from steps where workstream_id = ?1 and kind = ?2 group by handle)", &[&word(&StepKind::Tool)])
    }

    pub fn messages(&self, workstream_id: &str) -> Result<Vec<Message>> {
        let db = self.db();
        let mut query = db
            .prepare("select id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at from messages where workstream_id = ?1 order by seq")
            .map_err(failed)?;
        let rows = query
            .query_map([workstream_id], |row| {
                let (recipients, kind, verdict, author): (String, String, Option<String>, Option<String>) =
                    (row.get(4)?, row.get(5)?, row.get(8)?, row.get(9)?);
                Ok(Message {
                    id: row.get(0)?,
                    workstream_id: workstream_id.to_owned(),
                    run_id: row.get(1)?,
                    seq: row.get(2)?,
                    from: row.get(3)?,
                    to: serde_json::from_str(&recipients).unwrap_or_default(),
                    kind: from_word(&kind).unwrap_or(MessageKind::Message),
                    main: row.get(6)?,
                    body: row.get(7)?,
                    verdict: verdict.as_deref().and_then(from_word),
                    author: author.as_deref().and_then(|author| serde_json::from_str(author).ok()),
                    at: row.get(10)?,
                })
            })
            .map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    /// The CLI session an agent of a workstream continues, when it was started by the same provider, and what the
    /// agent was last told of its teammates (`team::roster`), when that is known.
    pub fn session(&self, workstream_id: &str, handle: &str, provider: ProviderId) -> Result<Option<(String, Option<String>)>> {
        self.db()
            .query_row(
                "select session, roster from sessions where workstream_id = ?1 and handle = ?2 and provider = ?3",
                params![workstream_id, handle, provider.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(failed)
    }

    pub fn set_session(&self, workstream_id: &str, handle: &str, provider: ProviderId, session: Option<&str>, roster: &str) -> Result<()> {
        let db = self.db();
        match session {
            Some(session) => db.execute(
                "insert into sessions (workstream_id, handle, provider, session, roster) values (?1, ?2, ?3, ?4, ?5)
                 on conflict (workstream_id, handle) do update set provider = excluded.provider, session = excluded.session, roster = excluded.roster",
                params![workstream_id, handle, provider.as_str(), session, roster],
            ),
            None => db.execute("delete from sessions where workstream_id = ?1 and handle = ?2", params![workstream_id, handle]),
        }
        .map_err(failed)
        .map(drop)
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.db().query_row("select value from settings where key = ?1", [key], |row| row.get(0)).optional().map_err(failed)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.db()
            .execute("insert into settings (key, value) values (?1, ?2) on conflict (key) do update set value = excluded.value", params![key, value])
            .map_err(failed)
            .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Role, LEAD, REVIEWER};

    /// A workstream kept when the lead was the orchestrator and the reviewer was QA opens under the names they have
    /// now, with its chat and its steps. Its agents' CLI sessions, which were told the old names, are let go.
    #[test]
    fn what_was_kept_under_the_old_names_is_carried_over() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("umbratic.sqlite");
        Store::open(&file)
            .unwrap()
            .db()
            .execute_batch(
                r#"insert into folders values ('f', 'atlas', '/atlas', 1);
                   insert into workstreams (id, folder_id, name, team, created_at) values ('w', 'f', 'Overview',
                     '{"orchestrator":{"provider":"claude","model":"fable","effort":"high"},"workers":[{"provider":"claude","model":"fable","effort":"low"}],"qa":{"provider":"codex","model":"gpt","effort":"high"},"access":"auto"}', 1);
                   insert into workstreams (id, folder_id, name, team, created_at) values ('alone', 'f', 'Alone',
                     '{"orchestrator":{"provider":"claude","model":"fable","effort":"high"},"workers":[],"qa":null,"access":"read"}', 2);
                   insert into messages values ('m1', 'w', 'r', 1, 'user', '["orchestrator"]', 'message', 1, 'Ask @qa.', null, null, 1);
                   insert into messages values ('m2', 'w', 'r', 2, 'qa', '["worker-1"]', 'review', 0, 'VERDICT: PASS', 'pass',
                     '{"name":"Codex","role":"qa","provider":"codex","model":"gpt"}', 2);
                   insert into sessions (workstream_id, handle, provider, session) values ('w', 'orchestrator', 'claude', 's1'), ('w', 'worker-1', 'claude', 's2');
                   insert into steps (workstream_id, run_id, handle, after_seq, kind, body, at) values ('w', 'r', 'qa', 1, 'text', 'Reading.', 1);
                   insert into settings values ('settings', '{"qaRounds":2}');"#,
            )
            .unwrap();

        let store = Store::open(&file).unwrap();
        let team = store.workstream("w").unwrap().team;
        assert_eq!((team.lead.effort.as_str(), team.reviewer.map(|seat| seat.model), team.workers.len()), ("high", Some("gpt".to_owned()), 1));
        assert_eq!(store.workstream("alone").unwrap().team.reviewer, None);
        let messages = store.messages("w").unwrap();
        // What a person or an agent wrote is theirs and stays as it was written.
        assert_eq!((messages[0].to.as_slice(), messages[0].body.as_str()), ([LEAD.to_owned()].as_slice(), "Ask @qa."));
        assert_eq!((messages[1].from.as_str(), messages[1].author.as_ref().map(|author| author.role)), (REVIEWER, Some(Role::Reviewer)));
        assert_eq!(store.steps("w", "r", REVIEWER).unwrap().len(), 1);
        assert_eq!(store.session("w", LEAD, ProviderId::Claude).unwrap(), None);
        assert_eq!(store.session("w", "worker-1", ProviderId::Claude).unwrap(), None);
        assert_eq!(store.setting("settings").unwrap().as_deref(), Some(r#"{"reviewRounds":2}"#));
    }

    /// A database left behind by the earlier Umbratic had `settings (key, payload)` instead of `(key, value)`.
    /// Opening it moves the old table aside instead of failing startup.
    #[test]
    fn opens_over_legacy_settings_table() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("umbratic.sqlite");
        Connection::open(&file)
            .unwrap()
            .execute_batch(
                r#"create table settings (key text primary key not null, payload text not null);
                   insert into settings values ('app', '{"harnessProfile":"engineering"}');"#,
            )
            .unwrap();

        let store = Store::open(&file).unwrap();
        assert_eq!(store.setting("settings").unwrap(), None);
        store.set_setting("settings", r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(store.setting("settings").unwrap().as_deref(), Some(r#"{"theme":"dark"}"#));
        let legacy: String =
            store.db().query_row("select payload from legacy_settings where key = 'app'", [], |row| row.get(0)).unwrap();
        assert_eq!(legacy, r#"{"harnessProfile":"engineering"}"#);
    }
}
