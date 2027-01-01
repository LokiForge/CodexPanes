//! Only read turn metadata for the catalog's already authorized local threads.
use super::{columns, directory, home, open, valid_id, Catalog};
use rusqlite::{Connection, OptionalExtension, Result as SqlResult};
use std::collections::HashMap;

// A reverted thread keeps its public id but the history index uses a new
// rollout UUID. Only accept the suffix when the filename belongs to that id.
// Never open the path or retain any of the user's directory names.
pub(super) fn history_id(id: &str, path: Option<&str>) -> Option<String> {
    let Some(path) = path.filter(|p| !p.is_empty()) else {
        return Some(id.to_owned());
    };
    let name = path.rsplit(['/', '\\']).next()?;
    let name = name.strip_suffix(".zst").unwrap_or(name);
    let stem = name.strip_suffix(".jsonl")?.strip_prefix("rollout-")?;
    let ids = stem.get(19..)?.strip_prefix('-')?;
    let (thread, rollout) = ids.split_once('_').unwrap_or((ids, ids));
    if !thread.eq_ignore_ascii_case(id) {
        return None;
    }
    valid_id(rollout)
}

pub type Keys = Vec<(String, String)>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Running,
    Waiting,
}
pub type Activity = HashMap<String, Status>;

pub fn keys(catalog: &Catalog) -> Keys {
    if catalog.waiting_for_workspace {
        return Vec::new();
    }
    catalog
        .chats
        .iter()
        .filter_map(|c| Some((c.id.clone(), c.history_id.clone()?)))
        .collect()
}

pub fn read(keys: &Keys) -> Option<Activity> {
    if keys.is_empty() {
        return Some(Activity::new());
    }
    let path = directory("CODEX_SQLITE_HOME")
        .or_else(home)?
        .join("thread_history_1.sqlite");
    let mut db = open(&path, 100).ok()?;
    let tx = db.transaction().ok()?;
    latest(&tx, keys, chrono::Utc::now().timestamp()).ok()
}

fn latest(db: &Connection, keys: &Keys, now: i64) -> SqlResult<Activity> {
    // A crashed client may leave unclosed turns. Use recent activity only
    // to disqualify stale rows, never as evidence that a task has started.
    const STALE_SECONDS: i64 = 24 * 60 * 60;
    let fields = columns(db, "thread_turns")?;
    let mut check = String::from("status='inProgress' AND completed_at IS NULL");
    if fields.contains("rollout_end_ordinal") {
        check.push_str(" AND rollout_end_ordinal IS NULL");
    }
    let last_agent = if fields.contains("final_agent_item_id") {
        "final_agent_item_id"
    } else {
        "NULL"
    };
    // An asynchronous question is recorded as a final_answer too. Use only
    // its structured flags and event order, never the prompt or the reply text.
    // The lookup uses the thread_items primary key, only for live turns.
    let items = columns(db, "thread_items")?;
    let mut question = if [
        "thread_id",
        "turn_id",
        "item_id",
        "item_type",
        "item_json",
        "rollout_ordinal",
    ]
    .iter()
    .all(|key| items.contains(*key))
    {
        Some(db.prepare(
            "SELECT CASE WHEN json_valid(i.item_json) THEN
               CASE WHEN json_extract(i.item_json,'$.delivery')='async' THEN
                 CASE WHEN json_array_length(i.item_json,'$.questions')>0
                   AND NOT EXISTS(
                     SELECT 1 FROM thread_items u
                     WHERE u.thread_id=i.thread_id AND u.turn_id=i.turn_id
                       AND u.item_type='userMessage' AND u.rollout_ordinal>i.rollout_ordinal
                   ) THEN 2 ELSE 1 END
                 ELSE 0 END
               ELSE 0 END
             FROM thread_items i WHERE i.thread_id=?1 AND i.turn_id=?2
               AND i.item_id=?3 AND i.item_type='agentMessage'",
        )?)
    } else {
        None
    };
    // The status predicate belongs in SELECT. Filtering by status before
    // LIMIT would resurrect abandoned turns whenever a newer one finishes.
    let mut stmt = db.prepare(&format!(
        "SELECT {check}, started_at, turn_id, {last_agent} FROM thread_turns
         WHERE thread_id=? ORDER BY rollout_ordinal DESC LIMIT 1"
    ))?;
    let mut activity = Activity::new();
    let cutoff = now - STALE_SECONDS;
    for (thread, history) in keys {
        let row = stmt
            .query_row([history], |row| {
                Ok((
                    row.get::<_, bool>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })
            .optional()?;
        let Some((true, started, turn, last)) = row else {
            continue;
        };
        if !started.is_some_and(|t| t >= cutoff && t <= now + 300) {
            // A multi-day job can still be active. Query only its latest
            // timestamp, never item_json, error_json or message content.
            let last = db
                .query_row(
                    "SELECT created_at_ms FROM thread_items
                 WHERE thread_id=? AND turn_id=? ORDER BY rollout_ordinal DESC LIMIT 1",
                    [history, &turn],
                    |r| r.get::<_, i64>(0),
                )
                .ok();
            if !last.is_some_and(|t| (cutoff..=now + 300).contains(&(t / 1000))) {
                continue;
            }
        }
        let status = match last {
            None => Status::Running,
            Some(last) => {
                let Some(query) = question.as_mut() else {
                    continue;
                };
                match query
                    .query_row([history, &turn, &last], |r| r.get::<_, i32>(0))
                    .optional()?
                {
                    Some(2) => Status::Waiting,
                    Some(1) => Status::Running,
                    _ => continue,
                }
            }
        };
        activity.insert(thread.clone(), status);
    }
    Ok(activity)
}

#[cfg(test)]
mod tests {
    use super::*;
    const ONE: &str = "00000000-0000-4000-8000-000000000001";
    const TWO: &str = "00000000-0000-4000-8000-000000000002";
    const NOW: i64 = 1_800_000_000;

    fn fixture() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE thread_turns(thread_id TEXT, turn_id TEXT, rollout_ordinal INTEGER,
                 status TEXT, started_at INTEGER, completed_at INTEGER, rollout_end_ordinal INTEGER,
                 final_agent_item_id TEXT, PRIMARY KEY(thread_id,rollout_ordinal));
             CREATE TABLE thread_items(thread_id TEXT,turn_id TEXT,rollout_ordinal INTEGER,created_at_ms INTEGER);
             INSERT INTO thread_turns VALUES
              ('one','a',8,'inProgress',1799999990,NULL,NULL,NULL),
              ('two','b',2,'inProgress',1799999900,NULL,NULL,NULL),
              ('unrelated','c',3,'inProgress',1799999999,NULL,NULL,NULL);"
        ).unwrap();
        db
    }

    #[test]
    fn newest_turn_only_and_no_cross_scope_results() {
        let db = fixture();
        let allowed = vec![
            (ONE.to_owned(), "one".into()),
            (TWO.to_owned(), "two".into()),
        ];
        assert_eq!(
            latest(&db, &allowed, NOW).unwrap(),
            Activity::from([(ONE.into(), Status::Running), (TWO.into(), Status::Running)])
        );
        for (n, status) in ["completed", "failed", "interrupted", "unknown"]
            .iter()
            .enumerate()
        {
            db.execute(
                "INSERT INTO thread_turns VALUES ('one','z',?1,?2,1799999991,NULL,NULL,NULL)",
                rusqlite::params![10 + n, *status],
            )
            .unwrap();
            assert_eq!(
                latest(&db, &allowed, NOW).unwrap(),
                Activity::from([(TWO.into(), Status::Running)])
            );
        }
        db.execute(
            "UPDATE thread_turns SET status='completed' WHERE thread_id='two'",
            [],
        )
        .unwrap();
        assert!(latest(&db, &allowed, NOW).unwrap().is_empty());
        assert!(latest(&db, &Vec::new(), NOW).unwrap().is_empty());
    }

    #[test]
    fn question_waits_until_reply_then_resumes_and_finishes() {
        let db = fixture();
        let keys = vec![(ONE.into(), "one".into())];
        db.execute_batch(r#"
            ALTER TABLE thread_items ADD COLUMN item_id TEXT;
            ALTER TABLE thread_items ADD COLUMN item_type TEXT;
            ALTER TABLE thread_items ADD COLUMN item_json TEXT;
            UPDATE thread_turns SET final_agent_item_id='q' WHERE thread_id='one';
            INSERT INTO thread_items VALUES
             ('one','a',10,1,'u','userMessage','{}'),
             ('one','a',11,1,'q','agentMessage','{"phase":"final_answer","delivery":"async","questions":[{}]}'),
             ('one','a',12,1,'w','sleep','{}'),
             ('one','earlier',15,1,'a','userMessage','{}'),
             ('two','b',16,1,'a','userMessage','{}');
        "#).unwrap();
        let status = || latest(&db, &keys, NOW).unwrap().get(ONE).copied();
        assert_eq!(status(), Some(Status::Waiting));
        db.execute_batch(
            "INSERT INTO thread_items VALUES ('one','a',17,1,'answer','userMessage','{}')",
        )
        .unwrap();
        assert_eq!(status(), Some(Status::Running));
        db.execute_batch("UPDATE thread_items SET rollout_ordinal=18 WHERE item_id='q'")
            .unwrap();
        assert_eq!(status(), Some(Status::Waiting));
        db.execute_batch("UPDATE thread_turns SET status='completed' WHERE thread_id='one'")
            .unwrap();
        assert_eq!(status(), None);
    }

    #[test]
    fn no_false_waiting_on_notifications_final_answers_or_malformed_items() {
        let db = fixture();
        let keys = vec![(ONE.into(), "one".into())];
        db.execute_batch(
            "ALTER TABLE thread_items ADD COLUMN item_id TEXT;
            ALTER TABLE thread_items ADD COLUMN item_type TEXT;
            ALTER TABLE thread_items ADD COLUMN item_json TEXT;
            UPDATE thread_turns SET final_agent_item_id='m' WHERE thread_id='one';
            INSERT INTO thread_items VALUES ('one','a',11,1,'m','agentMessage',NULL);",
        )
        .unwrap();
        for (json, expected) in [
            (
                r#"{"delivery":"async","questions":[]}"#,
                Some(Status::Running),
            ),
            (r#"{"delivery":"async"}"#, Some(Status::Running)),
            (r#"{"phase":"final_answer","questions":[]}"#, None),
            ("not valid JSON", None),
        ] {
            db.execute("UPDATE thread_items SET item_json=?1", [json])
                .unwrap();
            assert_eq!(latest(&db, &keys, NOW).unwrap().get(ONE).copied(), expected);
        }
    }

    #[test]
    fn activity_is_suppressed_until_the_catalog_has_a_scope() {
        let mut catalog = Catalog {
            waiting_for_workspace: true,
            chats: vec![super::super::Chat {
                id: ONE.into(),
                history_id: Some(TWO.into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(keys(&catalog).is_empty());
        catalog.waiting_for_workspace = false;
        assert_eq!(keys(&catalog), vec![(ONE.into(), TWO.into())]);
    }

    #[test]
    fn optional_end_markers_are_not_required_on_older_indexes() {
        let db = Connection::open_in_memory().unwrap();
        let keys = vec![(ONE.to_owned(), "one".into())];
        assert!(latest(&db, &keys, NOW).is_err());
        db.execute_batch(
            "CREATE TABLE thread_turns(thread_id TEXT,turn_id TEXT,
            rollout_ordinal INTEGER,status TEXT,started_at INTEGER,completed_at INTEGER);
            INSERT INTO thread_turns VALUES('one','t',2,'inProgress',1799999980,NULL);",
        )
        .unwrap();
        assert!(latest(&db, &keys, NOW).unwrap().contains_key(ONE));
        db.execute("UPDATE thread_turns SET completed_at=?1", [NOW])
            .unwrap();
        assert!(latest(&db, &keys, NOW).unwrap().is_empty());
    }

    #[test]
    fn terminal_markers_and_abandoned_turns_do_not_spin() {
        let db = fixture();
        let allowed = vec![(ONE.to_owned(), "one".into())];
        for marker in ["completed_at", "rollout_end_ordinal", "final_agent_item_id"] {
            db.execute(&format!("UPDATE thread_turns SET {marker}=12"), [])
                .unwrap();
            assert!(latest(&db, &allowed, NOW).unwrap().is_empty());
            db.execute(&format!("UPDATE thread_turns SET {marker}=NULL"), [])
                .unwrap();
        }
        assert!(latest(&db, &allowed, NOW + 90000).unwrap().is_empty());
        db.execute(
            "INSERT INTO thread_items VALUES ('one','a',45,?1)",
            [(NOW + 90000) * 1000],
        )
        .unwrap();
        assert!(latest(&db, &allowed, NOW + 90000)
            .unwrap()
            .contains_key(ONE));
    }

    #[test]
    fn history_key_tracks_reverts_and_checks_thread_prefix() {
        let name = format!(r"C:\sample\rollout-2026-01-02T03-04-05-{ONE}_{TWO}.jsonl.zst");
        assert_eq!(history_id(ONE, Some(&name)).as_deref(), Some(TWO));
        assert_eq!(history_id(TWO, Some(&name)), None);
        assert_eq!(history_id(ONE, None).as_deref(), Some(ONE));
        assert_eq!(history_id(ONE, Some("untrusted.jsonl")), None);
        let plain = format!("/sample/rollout-2026-01-02T03-04-05-{ONE}.jsonl");
        assert_eq!(history_id(ONE, Some(&plain)).as_deref(), Some(ONE));
    }
}
