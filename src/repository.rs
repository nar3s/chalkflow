//! Storage operations shared by the desktop board and tutor service.
//! A borrowed connection can also be a transaction owned by the caller.
use crate::{artwork::Result, guidance::Request};
use rusqlite::{params, Connection, OptionalExtension, Result as SqlResult};

pub(crate) struct Repository<'a>(pub(crate) &'a Connection);

pub fn init_guidance(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS tutor_view(
        kind TEXT PRIMARY KEY, session TEXT NOT NULL, request TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS board_layout(
        id INTEGER PRIMARY KEY, width REAL, height REAL, bottom INTEGER);",
    )
}

// Keep only the latest request of each kind, so a reset supersedes a queued zoom.
pub fn take_views(db: &Connection, session: &str) -> Result<Vec<Request>> {
    let mut stmt =
        db.prepare("SELECT kind,request FROM tutor_view WHERE session=?1 ORDER BY kind DESC")?;
    let rows = stmt
        .query_map([session], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut result = vec![];
    for (kind, body) in rows {
        if db.execute(
            "DELETE FROM tutor_view WHERE kind=?1 AND session=?2 AND request=?3",
            params![kind, session, body],
        )? == 1
        {
            let request: Request = serde_json::from_str(&body)?;
            if request.expires > crate::now_ms() {
                result.push(request);
            }
        }
    }
    Ok(result)
}

impl Repository<'_> {
    pub fn visible_bounds(&self, page: usize, name: &str) -> Result<[f32; 4]> {
        let db = self.0;
        let raw: String = db
            .query_row(
                "SELECT json_extract(body,'$.bounds') FROM pieces
                JOIN piece_versions USING(name) WHERE name=?1 AND page=?2 AND hidden=0",
                params![name, page],
                |r| r.get(0),
            )
            .optional()?
            .ok_or("No visible piece with this name on that page")?;
        Ok(serde_json::from_str(&raw)?)
    }
    pub fn queue_view(&self, tool: &str, session: &str, request: &Request) -> Result<()> {
        let db = self.0;
        db.execute(
            "INSERT OR REPLACE INTO tutor_view VALUES(?1,?2,?3)",
            params![tool, session, serde_json::to_string(&request)?],
        )?;
        Ok(())
    }
    pub fn layout(&self) -> SqlResult<(f32, f32, bool)> {
        let db = self.0;
        let (w, h, bottom): (f32, f32, bool) = db
            .query_row(
                "SELECT width,height,bottom FROM board_layout WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .unwrap_or((1000., 700., false));
        Ok((w, h, bottom))
    }
    pub fn page_bounds(&self, page: usize) -> Result<Vec<[f32; 4]>> {
        let db = self.0;
        let mut bounds = Vec::new();
        let mut query = db.prepare(
            "SELECT json_extract(body,'$.bounds') FROM pieces JOIN piece_versions USING(name)
        WHERE page=?1 AND hidden=0",
        )?;
        for raw in query.query_map([page], |r| r.get::<_, String>(0))? {
            bounds.push(serde_json::from_str(&raw?)?);
        }
        Ok(bounds)
    }
    pub fn save_layout(&self, (w, h, bottom): (f32, f32, bool)) -> SqlResult<()> {
        self.0.execute(
            "INSERT OR REPLACE INTO board_layout VALUES(1,?1,?2,?3)",
            params![w, h, bottom],
        )?;
        Ok(())
    }
    pub fn workspace(&self) -> SqlResult<String> {
        self.0
            .query_row("SELECT content FROM workspace WHERE id=1", [], |r| r.get(0))
    }
    pub fn save_workspace(&self, raw: &str) -> SqlResult<()> {
        self.0.execute("INSERT INTO workspace(id,content) VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET content=excluded.content",[raw])?;
        Ok(())
    }
    pub fn viewport(&self) -> SqlResult<usize> {
        self.0
            .query_row("SELECT page FROM viewport WHERE id=1", [], |r| r.get(0))
    }
    pub fn navigation(&self) -> SqlResult<Option<usize>> {
        self.0
            .query_row("SELECT page FROM navigation WHERE id=1", [], |r| r.get(0))
            .optional()
    }
    pub fn current_page(&self, fallback: u64) -> SqlResult<u64> {
        Ok(self.0.query_row("SELECT page FROM navigation WHERE id=1 UNION ALL SELECT page FROM viewport WHERE id=1 LIMIT 1",[],|r|r.get(0)).optional()?.unwrap_or(fallback))
    }
    pub fn navigate(&self, index: u64) -> SqlResult<()> {
        self.0
            .execute("INSERT OR REPLACE INTO navigation VALUES(1,?1)", [index])?;
        Ok(())
    }
    pub fn request_clear(&self, index: u64) -> SqlResult<()> {
        self.0
            .execute("INSERT OR IGNORE INTO clear_requests VALUES(?1)", [index])?;
        Ok(())
    }
    pub fn pending_clears(&self) -> SqlResult<Vec<usize>> {
        let mut stmt = self.0.prepare("SELECT page FROM clear_requests")?;
        let pages = stmt.query_map([], |r| r.get(0))?.collect();
        pages
    }
    pub fn take_clears(&self, pending: &[usize]) -> SqlResult<std::collections::HashSet<usize>> {
        let mut stmt = self.0.prepare("DELETE FROM clear_requests WHERE page=?1")?;
        let mut removed = std::collections::HashSet::new();
        for page in pending {
            if stmt.execute([page])? == 1 {
                removed.insert(*page);
            }
        }
        Ok(removed)
    }
    pub fn sharing(&self, session: &str) -> SqlResult<bool> {
        self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM live WHERE heartbeat=?1)",
            [session],
            |r| r.get(0),
        )
    }
    pub fn live(&self, session: &str) -> SqlResult<String> {
        self.0.query_row(
            "SELECT board FROM live WHERE id=1 AND heartbeat=?1",
            [session],
            |r| r.get(0),
        )
    }
    pub fn publish(
        &self,
        session: &str,
        raw: Option<&str>,
        page: usize,
        nav: Option<usize>,
    ) -> SqlResult<()> {
        if let Some(raw) = raw {
            self.0.execute(
                "INSERT OR REPLACE INTO live VALUES(1,?1,?2)",
                params![raw, session],
            )?;
        }
        self.0
            .execute("INSERT OR REPLACE INTO viewport VALUES(1,?1)", [page])?;
        if let Some(request) = nav {
            self.0
                .execute("DELETE FROM navigation WHERE page=?1", [request])?;
        }
        Ok(())
    }
    pub fn stop_sharing(&self) -> SqlResult<()> {
        self.0.execute("DELETE FROM live", [])?;
        crate::edits::reset(self.0)?;
        self.0.execute_batch(
            "DELETE FROM highlights;DELETE FROM navigation;DELETE FROM clear_requests;",
        )
    }
    pub fn clear_content(&self) -> SqlResult<()> {
        self.0
            .execute_batch("DELETE FROM steps;DELETE FROM pieces;")?;
        crate::pieces::changed(self.0)?;
        Ok(())
    }
    pub fn highlight(&self, page: usize, raw: &str, expires: i64) -> SqlResult<()> {
        self.0.execute(
            "INSERT INTO highlights VALUES(?1,?2,?3)",
            params![page, raw, expires],
        )?;
        Ok(())
    }
}

impl Repository<'_> {
    pub fn clear_highlights(&self, page: usize) -> SqlResult<()> {
        self.0
            .execute("DELETE FROM highlights WHERE page=?1", [page])?;
        Ok(())
    }
    /// Fetch large image bodies only for pieces that the renderer hasn't cached.
    pub fn artwork_changes(
        &self,
        cached: impl Fn(i64) -> bool,
    ) -> SqlResult<crate::ArtworkChanges> {
        let mut versions = Vec::new();
        let mut changed = Vec::new();
        let mut stmt=self.0.prepare("SELECT name,version,hidden FROM piece_versions JOIN pieces USING(name) ORDER BY pieces.rowid")?;
        let mut bodies = self.0.prepare("SELECT body FROM pieces WHERE name=?1")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let version = row.get(1)?;
            let hidden = row.get(2)?;
            versions.push((version, hidden));
            if !cached(version) {
                let body = bodies.query_row([row.get::<_, String>(0)?], |r| r.get(0))?;
                changed.push((version, hidden, body));
            }
        }
        Ok(crate::ArtworkChanges { versions, changed })
    }
}

pub(crate) fn initialize(db: &Connection) -> SqlResult<()> {
    db.busy_timeout(std::time::Duration::from_millis(500))?;
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
        CREATE TABLE IF NOT EXISTS workspace(id INTEGER PRIMARY KEY, content TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS live(id INTEGER PRIMARY KEY, board TEXT, heartbeat INTEGER);
        CREATE TABLE IF NOT EXISTS highlights(page INTEGER,body TEXT,expires INTEGER);
        CREATE TABLE IF NOT EXISTS navigation(id INTEGER PRIMARY KEY,page INTEGER);
        CREATE TABLE IF NOT EXISTS steps(id INTEGER PRIMARY KEY, body TEXT NOT NULL);",
    )?;
    crate::pieces::init(db)
}
pub fn highlights(db: &Connection) -> rusqlite::Result<Vec<(usize, String, i64)>> {
    let now = crate::now_ms();
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM highlights WHERE expires<=?1)",
        [now],
        |r| r.get::<_, bool>(0),
    )? {
        db.execute("DELETE FROM highlights WHERE expires<=?1", [now])?;
    }
    let mut stmt = db.prepare("SELECT page,body,expires FROM highlights")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    rows.collect()
}
pub fn steps(db: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = db.prepare("SELECT body FROM steps ORDER BY id")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    rows.collect()
}
