//! Shared tutor edits. The caller owns the transaction and final sharing check.
//! History records only touched rows, never the learner's workspace.
use crate::{artwork::Result, pieces};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

pub fn init(db: &Connection) -> rusqlite::Result<()> {
    crate::guidance::init(db)?;
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS tutor_history(
          id INTEGER PRIMARY KEY, session TEXT NOT NULL, owner TEXT NOT NULL,
          changes TEXT NOT NULL, undone INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS tutor_blocks(
          token TEXT PRIMARY KEY, session TEXT NOT NULL, owner TEXT NOT NULL,
          kind TEXT NOT NULL, body TEXT NOT NULL);",
    )
}

pub fn reset(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("DELETE FROM tutor_blocks; DELETE FROM tutor_history; DELETE FROM tutor_view; DELETE FROM board_layout;")
}

#[derive(Clone, Serialize, Deserialize)]
enum Key {
    Piece(String),
    Step(i64),
}

impl Key {
    fn read(&self, db: &Connection) -> rusqlite::Result<Option<String>> {
        match self {
            // A cue can commit visibility independently of the original JSON.
            Self::Piece(name) => db.query_row(
                "SELECT CASE WHEN hidden=0 THEN json_set(body,'$.hidden',json('false')) ELSE body END
                 FROM pieces JOIN piece_versions USING(name) WHERE name=?1",
                [name], |r| r.get(0)).optional(),
            Self::Step(id) => db.query_row("SELECT body FROM steps WHERE id=?1",[id],|r|r.get(0)).optional(),
        }
    }

    fn write(&self, db: &Connection, value: Option<&str>) -> rusqlite::Result<()> {
        match (self, value) {
            (Self::Piece(name), Some(body)) => put_piece(db, name, body)?,
            (Self::Piece(name), None) => remove_piece(db, name)?,
            (Self::Step(id), Some(body)) => {
                db.execute("INSERT INTO steps(id,body) VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET body=excluded.body",params![id,body])?;
            }
            (Self::Step(id), None) => {
                db.execute("DELETE FROM steps WHERE id=?1", [id])?;
            }
        }
        Ok(())
    }
}

pub fn put_piece(db: &Connection, name: &str, body: &str) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO pieces VALUES(?1,?2) ON CONFLICT(name) DO UPDATE SET body=excluded.body",
        params![name, body],
    )?;
    Ok(())
}

pub fn remove_piece(db: &Connection, name: &str) -> rusqlite::Result<()> {
    if db.execute("DELETE FROM pieces WHERE name=?1", [name])? == 0 {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    Ok(())
}

pub fn replace_steps(db: &Connection, rows: &[String]) -> rusqlite::Result<()> {
    db.execute("DELETE FROM steps", [])?;
    let mut insert = db.prepare("INSERT INTO steps(body) VALUES(?1)")?;
    for row in rows {
        insert.execute([row])?;
    }
    Ok(())
}

pub fn take_piece(db: &Connection, name: &str) -> rusqlite::Result<(i64, String, String)> {
    let row = db.query_row("SELECT rowid FROM pieces WHERE name=?1", [name], |r| {
        r.get(0)
    })?;
    let body = Key::Piece(name.into())
        .read(db)?
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    remove_piece(db, name)?;
    Ok((row, name.into(), body))
}

pub fn restore_piece(db: &Connection, row: i64, name: &str, body: &str) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO pieces(rowid,name,body)
        VALUES(CASE WHEN EXISTS(SELECT 1 FROM pieces WHERE rowid=?1) THEN NULL ELSE ?1 END,?2,?3)",
        params![row, name, body],
    )?;
    Ok(())
}

pub fn clear_tutor_pages(
    tx: &Transaction,
    removed: &std::collections::HashSet<usize>,
) -> rusqlite::Result<()> {
    for page in removed {
        tx.execute(
            "DELETE FROM pieces WHERE name IN (SELECT name FROM piece_versions WHERE page=?1)",
            [page],
        )?;
        tx.execute("DELETE FROM highlights WHERE page=?1", [page])?;
    }
    // Anchor surviving legacy rows so clearing one page never renumbers another.
    let mut keep = Vec::new();
    for (page, entries) in crate::pages(&crate::steps(tx)?).into_iter().enumerate() {
        if !removed.contains(&page) {
            for body in entries {
                keep.push(serde_json::json!({"fixed_page":page,"body":body}).to_string());
            }
        }
    }
    replace_steps(tx, &keep)?;
    pieces::changed(tx)?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Change {
    key: Key,
    before: Option<String>,
    after: Option<String>,
}

pub struct Editor<'a> {
    pub db: &'a Connection,
    pub session: &'a str,
    pub owner: &'a str,
    changes: Vec<Change>,
}

impl<'a> Editor<'a> {
    pub fn new(tx: &'a Transaction<'_>, session: &'a str, owner: &'a str) -> Self {
        Self {
            db: tx,
            session,
            owner,
            changes: vec![],
        }
    }

    fn set(&mut self, key: Key, value: Option<&str>) -> Result<()> {
        let before = key.read(self.db)?;
        key.write(self.db, value)?;
        let after = key.read(self.db)?;
        self.changes.push(Change { key, before, after });
        Ok(())
    }

    pub fn piece(&mut self, name: &str, body: &str) -> Result<()> {
        self.set(Key::Piece(name.into()), Some(body))
    }

    pub fn edit_piece(
        &mut self,
        tool: &str,
        args: &serde_json::Value,
        page: usize,
        art: Option<crate::artwork::Artwork>,
    ) -> Result<String> {
        let key = Key::Piece(args["name"].as_str().unwrap_or_default().trim().into());
        let before = key.read(self.db)?;
        let message = pieces::handle(self.db, tool, args, page, art)?;
        let after = key.read(self.db)?;
        self.changes.push(Change { key, before, after });
        Ok(message)
    }

    pub fn step(&mut self, id: Option<i64>, body: &str) -> Result<i64> {
        let id = match id {
            Some(id) => id,
            None => self
                .db
                .query_row("SELECT COALESCE(MAX(id),0)+1 FROM steps", [], |r| r.get(0))?,
        };
        self.set(Key::Step(id), Some(body))?;
        Ok(id)
    }

    pub fn rewrite_step(&mut self, page: usize, original: &str, replacement: &str) -> Result<()> {
        if original.is_empty() || replacement.trim().is_empty() || replacement.len() > 4000 {
            return Err("Provide the existing text and a replacement up to 4000 bytes".into());
        }
        let mut stmt = self.db.prepare("SELECT id,body FROM steps ORDER BY id")?;
        let (ids, rows): (Vec<_>, Vec<_>) = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .unzip();
        let pages = crate::indexed_pages(&rows);
        let mut found = None;
        for (index, raw) in pages.get(page).into_iter().flatten() {
            if crate::diagram::Diagram::parse(raw).is_some() {
                continue;
            }
            let step = serde_json::from_str::<crate::diagram::TextStep>(raw).ok();
            if step.as_ref().map_or(raw.as_str(), |s| &s.text) != original {
                continue;
            }
            if found.is_some() {
                return Err("Multiple matching proof lines. Nothing changed.".into());
            }
            let color = step.map_or_else(|| "teal".to_owned(), |s| s.color);
            let body = serde_json::json!({"text":replacement,"color":color}).to_string();
            let updated = if *raw == rows[*index] {
                body
            } else {
                serde_json::json!({"fixed_page":page,"body":body}).to_string()
            };
            found = Some((ids[*index], updated));
        }
        let (id, body) = found.ok_or("No matching tutor text on the current page")?;
        self.step(Some(id), &body)?;
        Ok(())
    }

    pub fn finish(self) -> Result<()> {
        if self.changes.is_empty() {
            return Ok(());
        }
        let db = self.db;
        db.execute(
            "DELETE FROM tutor_history WHERE session=?1 AND owner=?2 AND undone=1",
            [self.session, self.owner],
        )?;
        db.execute(
            "INSERT INTO tutor_history(session,owner,changes) VALUES(?1,?2,?3)",
            params![
                self.session,
                self.owner,
                serde_json::to_string(&self.changes)?
            ],
        )?;
        // Bound retained history by both entry count and actual payload size.
        db.execute(
            "DELETE FROM tutor_history WHERE id IN (
            SELECT id FROM (SELECT id,row_number() OVER (ORDER BY id DESC) AS n,
            sum(length(CAST(changes AS BLOB))) OVER (ORDER BY id DESC) AS bytes FROM tutor_history)
            WHERE n>30 OR (n>1 AND bytes>67108864))",
            [],
        )?;
        pieces::changed(db)?;
        Ok(())
    }
}

/// The toolbar can undo the latest tutor edit. An MCP client may only undo its own.
pub fn history(tx: &Transaction<'_>, session: &str, owner: Option<&str>, redo: bool) -> Result<()> {
    let order = if redo { "ASC" } else { "DESC" };
    let query = format!(
        "SELECT id,changes FROM tutor_history WHERE session=?1 AND undone=?2
        AND (?3 IS NULL OR owner=?3) ORDER BY id {order} LIMIT 1"
    );
    let (id, raw): (i64, String) = tx
        .query_row(&query, params![session, redo, owner], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?
        .ok_or("No matching tutor edit in this sharing session")?;
    let changes: Vec<Change> = serde_json::from_str(&raw)?;
    for c in &changes {
        let expected = if redo { &c.before } else { &c.after };
        if c.key.read(tx)?.as_ref() != expected.as_ref() {
            return Err("A target changed since that edit. Nothing was overwritten.".into());
        }
    }
    for c in changes {
        let next = if redo { c.after } else { c.before };
        c.key.write(tx, next.as_deref())?;
    }
    tx.execute(
        "UPDATE tutor_history SET undone=?1 WHERE id=?2",
        params![!redo, id],
    )?;
    pieces::changed(tx)?;
    Ok(())
}
