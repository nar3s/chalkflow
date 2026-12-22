//! Board operations independent of the desktop widgets and MCP framing.
use crate::{artwork::Result, edits::Editor, pieces, repository::Repository, snapshot::Layers};
use rusqlite::{Connection, Result as SqlResult, TransactionBehavior::Immediate};
use serde_json::{json, Value};

pub enum BoardReply {
    Text(String),
    Snapshot {
        board: Value,
        page: u64,
        layers: Box<Layers>,
    },
}

pub struct BoardService<'a> {
    pub(crate) db: &'a mut Connection,
}

impl<'a> BoardService<'a> {
    pub fn new(db: &'a mut Connection) -> Self {
        Self { db }
    }

    /// Prepare potentially slow conversions outside the write lock. Check the
    /// lease again inside the transaction and cancel before committing any edit.
    pub fn execute(
        &mut self,
        tool: &str,
        args: &Value,
        session_id: &str,
        client: &str,
        check: impl Fn() -> Result<()>,
    ) -> Result<BoardReply> {
        if !Repository(self.db).sharing(session_id)? {
            return Err("Turn on board sharing first.".into());
        }
        let prepared = pieces::prepare(tool, args)?;
        check()?;
        let tx = if matches!(
            tool,
            "read_board" | "save_session" | "list_pages" | "find_space"
        ) {
            self.db.transaction()?
        } else {
            self.db.transaction_with_behavior(Immediate)?
        };
        let repo = Repository(&tx);
        let raw = repo
            .live(session_id)
            .map_err(|_| "Open Proof companion and turn on sharing.")?;
        let state: Value = serde_json::from_str(&raw)?;
        let selected = state.get("tutor_color").filter(|c| c.is_string());
        let current = repo.current_page(state["page"].as_u64().unwrap_or(0))?;
        let mut editor = Editor::new(&tx, session_id, client);
        let message = match tool {
            "point_at" | "zoom_to" | "find_space" => {
                crate::guidance::handle(&tx, session_id, current as usize, tool, args, &state)?
                    .to_string()
            }
            "undo_tutor" | "redo_tutor" => {
                crate::edits::history(&tx, session_id, Some(client), tool == "redo_tutor")?;
                "Tutor edit applied.".into()
            }
            "move_items"
            | "select_items"
            | "stage_selection"
            | "transform_selection"
            | "copy_selection"
            | "paste_selection" => {
                let report = crate::movement::edit(&mut editor, tool, args, current as usize)?;
                editor.finish()?;
                report.to_string()
            }
            "draw_svg" | "write_math" | "put_image" | "erase_piece" | "reveal_piece"
            | "highlight_piece" | "morph_piece" | "rewrite_piece" => {
                let msg = editor.edit_piece(tool, args, current as usize, prepared)?;
                editor.finish()?;
                msg
            }
            "list_pages" | "new_page" => {
                page_report(&tx, &state, current, tool == "new_page")?.to_string()
            }
            "clear_page" => {
                repo.request_clear(page_index(&args["page"])?)?;
                "Page clear queued for the board.".into()
            }
            "read_board" => {
                let mut board = state;
                let page = args
                    .get("page")
                    .map(page_index)
                    .transpose()?
                    .unwrap_or(current);
                let steps = crate::steps(&tx)?;
                let layers = Layers::load(&tx, page as usize, &steps)?;
                board["tutor_steps"] = json!(steps);
                board["pieces"] = json!(pieces::list(&tx)?);

                board["page"] = json!(page + 1);
                check()?;
                tx.commit()?;
                return Ok(BoardReply::Snapshot {
                    board,
                    page,
                    layers: Box::new(layers),
                });
            }
            "go_to_page" => {
                let index = page_index(&args["page"])?;
                repo.navigate(index)?;
                format!(
                    "Requested page {}. Allow half a second for the board to refresh.",
                    index + 1
                )
            }
            "save_session" => {
                let session = repo.workspace()?;
                let steps = crate::steps(&tx)?;
                let artwork = pieces::all(&tx)?;
                check()?;
                tx.commit()?;
                let path = crate::export(
                    serde_json::from_str(&session)?,
                    &steps,
                    &artwork,
                    args["takeaway"].as_str().unwrap_or(""),
                )?;
                return Ok(BoardReply::Text(format!(
                    "Saved PDF, diagrams and session in {path}"
                )));
            }
            "draw_diagram" => draw(&repo, editor, args, current, selected)?,
            "rewrite_step" => {
                editor.rewrite_step(
                    current as usize,
                    args["original"].as_str().unwrap_or_default(),
                    args["text"].as_str().unwrap_or_default(),
                )?;
                editor.finish()?;
                "Tutor step updated.".into()
            }
            "append_step" => {
                let s = args["text"].as_str().unwrap_or("").trim();
                if s.is_empty() || s.len() > 4000 {
                    return Err("Expected a short proof step".into());
                }
                let body = if let Some(color) = args.get("color").or(selected) {
                    if !crate::diagram::COLORS.contains(&color.as_str().unwrap_or("")) {
                        return Err("Unknown pen color".into());
                    }
                    json!({"text":s,"color":color}).to_string()
                } else {
                    s.to_owned()
                };
                let anchored = json!({"fixed_page":current,"body":body}).to_string();
                editor.step(None, &anchored)?;

                editor.finish()?;
                "Step added to tutor writing.".into()
            }
            _ => return Err("Unknown board tool".into()),
        };
        check()?;
        tx.commit()?;
        Ok(BoardReply::Text(message))
    }
}
fn page_index(page: &Value) -> Result<u64> {
    Ok(page
        .as_u64()
        .filter(|n| (1..=100000).contains(n))
        .ok_or("Invalid page")?
        - 1)
}
fn page_report(tx: &Connection, state: &Value, current: u64, create: bool) -> Result<Value> {
    let repo = Repository(tx);
    let objects = pieces::list(tx)?;
    let mut used = std::collections::BTreeSet::new();
    for obj in &objects {
        used.insert(obj["page"].as_u64().unwrap_or(1));
    }
    for (i, group) in crate::pages(&crate::steps(tx)?).iter().enumerate() {
        if !group.is_empty() {
            used.insert(i as u64 + 1);
        }
    }
    for point in state["ink"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_array)
        .flatten()
    {
        used.insert(point[1].as_f64().unwrap_or(0.) as u64 + 1);
    }
    let mut page = current + 1;
    if create {
        page = used.last().map_or(1, |last| page.max(*last) + 1);
        if page > 100000 {
            return Err("Page limit reached".into());
        }
        repo.navigate(page - 1)?;
    }

    Ok(json!({"page":page,"occupied":used,"pieces":objects}))
}
fn draw(
    repo: &Repository,
    mut editor: Editor,
    input: &Value,
    current: u64,
    selected: Option<&Value>,
) -> Result<String> {
    let mut args = input.clone();
    if !args.is_object() {
        return Err("Expected a drawing object".into());
    }
    for key in args.as_object().unwrap().keys() {
        if !["shapes", "seconds", "fade_ms", "page"].contains(&key.as_str()) {
            return Err(format!("Unknown drawing option {key}. Use shapes, page, seconds, fade_ms. Set color and stroke on each shape.").into());
        }
    }
    if args.get("page").is_none() {
        args["page"] = json!(current + 1);
    }
    if let (Some(color), Some(shapes)) = (selected, args["shapes"].as_array_mut()) {
        for shape in shapes
            .iter_mut()
            .filter(|s| s.is_object() && s.get("color").is_none())
        {
            shape["color"] = color.clone();
        }
    }
    let raw = args.to_string();
    if raw.len() > 64000 {
        return Err("Diagram exceeds 64000 bytes".into());
    }
    let diagram = crate::diagram::Diagram::validate(args.clone())?;
    let page = diagram.page.unwrap();
    if args.get("fade_ms").is_some() && args.get("seconds").is_none() {
        return Err("fade_ms needs seconds for the total lifetime".into());
    }
    if let Some(duration) = input.get("seconds") {
        let seconds = duration
            .as_i64()
            .filter(|v| (1..=60).contains(v))
            .ok_or("Choose 1 to 60 seconds")?;
        if diagram.fade_ms > seconds as f32 * 1000. {
            return Err("fade_ms cannot exceed seconds × 1000".into());
        }

        repo.highlight(page, &raw, crate::now_ms() + seconds * 1000)?;
        return Ok(format!(
            "Temporary highlight on page {} for {seconds} seconds",
            page + 1
        ));
    }
    editor.step(None, &raw)?;
    editor.finish()?;
    Ok(format!("Drawing added on page {}", page + 1))
}

use crate::session::Session;

impl BoardService<'_> {
    pub fn workspace(&self) -> SqlResult<String> {
        Repository(self.db).workspace()
    }
    pub fn save_workspace(&self, raw: &str) -> SqlResult<()> {
        Repository(self.db).save_workspace(raw)
    }
    pub fn steps(&self) -> SqlResult<Vec<String>> {
        crate::steps(self.db)
    }
    pub fn highlights(&self) -> SqlResult<Vec<(usize, String, i64)>> {
        crate::highlights(self.db)
    }
    pub fn viewport(&self) -> SqlResult<usize> {
        Repository(self.db).viewport()
    }
    pub fn navigation(&self) -> SqlResult<Option<usize>> {
        Repository(self.db).navigation()
    }
    pub fn save_layout(&self, layout: (f32, f32, bool)) -> SqlResult<()> {
        Repository(self.db).save_layout(layout)
    }
    pub fn take_views(&self, session: &str) -> Result<Vec<crate::guidance::Request>> {
        crate::repository::take_views(self.db, session)
    }

    pub fn publish(
        &mut self,
        session: &str,
        raw: Option<&str>,
        page: usize,
        nav: Option<usize>,
    ) -> SqlResult<()> {
        let tx = self.db.transaction()?;
        Repository(&tx).publish(session, raw, page, nav)?;
        tx.commit()
    }
    pub fn history(&mut self, session: &str, redo: bool) -> Result<()> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        crate::edits::history(&tx, session, None, redo)?;
        tx.commit()?;
        Ok(())
    }
    pub fn stop_sharing(&mut self) -> SqlResult<()> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        Repository(&tx).stop_sharing()?;
        tx.commit()
    }
    pub fn archive(&mut self, current: &Session, fresh: Option<&Session>) -> Result<String> {
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let path = crate::export(
            serde_json::to_value(current)?,
            &crate::steps(&tx)?,
            &pieces::all(&tx)?,
            "",
        )?;
        if let Some(next) = fresh {
            let repo = Repository(&tx);
            repo.stop_sharing()?;
            repo.clear_content()?;
            repo.save_workspace(&serde_json::to_string(next)?)?;
        }
        tx.commit()?;
        Ok(path)
    }

    /// Invalidate cues before acquiring the write lock. The GUI adopts the new
    /// ink only after both the tutor edits and workspace update have committed.
    pub fn clear_requested(
        &mut self,
        current: &Session,
        mut invalidate: impl FnMut(usize),
    ) -> SqlResult<Option<Session>> {
        let pending = Repository(self.db).pending_clears()?;
        if pending.is_empty() {
            return Ok(None);
        }
        for page in &pending {
            invalidate(*page);
        }
        let tx = self.db.transaction_with_behavior(Immediate)?;
        let repo = Repository(&tx);
        let removed = repo.take_clears(&pending)?;
        if removed.is_empty() {
            return Ok(None);
        }
        crate::edits::clear_tutor_pages(&tx, &removed)?;
        let next = current.without_pages(&removed);
        repo.save_workspace(&json!(next).to_string())?;
        tx.commit()?;
        Ok(Some(next))
    }
}

pub struct ArtworkChanges {
    pub versions: Vec<(i64, bool)>,
    pub changed: Vec<(i64, bool, String)>,
}
impl BoardService<'_> {
    pub fn artwork_revision(&self) -> SqlResult<i64> {
        pieces::revision(self.db)
    }
    pub fn artwork_changes(&mut self, cached: impl Fn(i64) -> bool) -> SqlResult<ArtworkChanges> {
        let tx = self.db.transaction()?;
        Repository(&tx).artwork_changes(cached)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn fixture() -> Connection {
        let mut db = Connection::open_in_memory().unwrap();
        crate::repository::initialize(&db).unwrap();
        BoardService::new(&mut db)
            .publish("lesson", Some(r#"{"ink":[]}"#), 0, None)
            .unwrap();
        db
    }

    #[test]
    fn cancellation_rolls_back_tutor_changes_and_history() {
        let mut db = fixture();
        let mut service = BoardService::new(&mut db);
        let checks = Cell::new(0);
        let result = service.execute(
            "append_step",
            &json!({"text":"uncommitted"}),
            "lesson",
            "client",
            || {
                checks.set(checks.get() + 1);
                if checks.get() == 2 {
                    return Err("cancelled".into());
                }
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(checks.get(), 2);
        assert!(service.steps().unwrap().is_empty());
        assert!(service.history("lesson", false).is_err());
    }

    #[test]
    fn desktop_and_connector_share_history_and_session_boundaries() {
        let mut db = fixture();
        let mut service = BoardService::new(&mut db);
        service
            .execute(
                "append_step",
                &json!({"text":"visible"}),
                "lesson",
                "client",
                || Ok(()),
            )
            .unwrap();
        let original = service.steps().unwrap();
        assert_eq!(original.len(), 1);
        service.history("lesson", false).unwrap();
        assert!(service.steps().unwrap().is_empty());
        service
            .execute("redo_tutor", &json!({}), "lesson", "client", || Ok(()))
            .unwrap();
        assert_eq!(service.steps().unwrap(), original);
        service.stop_sharing().unwrap();
        assert!(service
            .execute("list_pages", &json!({}), "lesson", "client", || Ok(()))
            .is_err());
        assert_eq!(service.steps().unwrap(), original);
    }
}
