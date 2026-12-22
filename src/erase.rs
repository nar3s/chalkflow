//! Atomic edits for desktop erasing. Hit testing stays in the view.
use crate::{
    artwork::Result, edits::replace_steps as write_steps, pieces, repository::Repository,
    session::Session, BoardService,
};
use rusqlite::TransactionBehavior;
#[derive(PartialOrd, Ord, PartialEq, Eq)]
pub enum Target {
    Piece(String),
    Step {
        page: usize,
        index: usize,
        shape: Option<usize>,
    },
}

#[derive(Default)]
pub struct TutorUndo {
    pieces: Vec<(i64, String, String)>,
    steps: Option<(Vec<String>, Vec<String>)>,
}
impl TutorUndo {
    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty() && self.steps.is_none()
    }
}
impl BoardService<'_> {
    pub fn erase(
        &mut self,
        expected: &[String],
        mut targets: Vec<Target>,
        clear: Option<usize>,
        ink: Option<&Session>,
    ) -> Result<TutorUndo> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut undo = TutorUndo::default();
        let before = crate::steps(&tx)?;
        if before != expected {
            return Err("Board changed. Try erasing again.".into());
        }
        let mut pages = crate::pages(&before);
        let mut edited = false;
        if let Some(page) = clear {
            if let Some(entries) = pages.get_mut(page) {
                edited = !entries.is_empty();
                entries.clear();
            }
            for entry in pieces::list(&tx)? {
                if entry["page"] == page + 1 {
                    targets.push(Target::Piece(entry["name"].as_str().unwrap().into()));
                }
            }
            Repository(&tx).clear_highlights(page)?;
        }
        // Remove high indices first so the other hit targets keep their indices.
        targets.sort();
        targets.dedup();
        for target in targets.into_iter().rev() {
            match target {
                Target::Piece(name) => {
                    undo.pieces.push(crate::edits::take_piece(&tx, &name)?);
                }
                Target::Step { page, index, shape } => {
                    let entries = pages.get_mut(page).ok_or("Missing page")?;
                    if index >= entries.len() {
                        return Err("Missing step".into());
                    }
                    if let Some(i) = shape {
                        let mut drawing: serde_json::Value = serde_json::from_str(&entries[index])?;
                        let shapes = drawing["shapes"].as_array_mut().ok_or("Missing shapes")?;
                        if i >= shapes.len() {
                            return Err("Missing shape".into());
                        }
                        shapes.remove(i);
                        if shapes.is_empty() {
                            entries.remove(index);
                        } else {
                            entries[index] = drawing.to_string();
                        }
                    } else {
                        entries.remove(index);
                    }
                    edited = true;
                }
            }
        }
        if edited {
            let after = pages
                .into_iter()
                .enumerate()
                .flat_map(|(page, items)| {
                    items.into_iter().map(move |body| {
                        serde_json::json!({"fixed_page":page,"body":body}).to_string()
                    })
                })
                .collect::<Vec<_>>();
            write_steps(&tx, &after)?;
            undo.steps = Some((before, after));
        }
        if !undo.pieces.is_empty() {
            pieces::changed(&tx)?;
        }

        if let Some(next) = ink {
            Repository(&tx).save_workspace(&serde_json::to_string(next)?)?;
        }
        tx.commit()?;
        Ok(undo)
    }
    pub fn restore_erased(&mut self, undo: &TutorUndo, ink: Option<&Session>) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(next) = ink {
            Repository(&tx).save_workspace(&serde_json::to_string(next)?)?;
        }
        for (row, name, body) in &undo.pieces {
            crate::edits::restore_piece(&tx, *row, name, body)?;
        }
        if !undo.pieces.is_empty() {
            pieces::changed(&tx)?;
        }
        if let Some((before, after)) = &undo.steps {
            let current = crate::steps(&tx)?;
            let appended = current
                .strip_prefix(after.as_slice())
                .ok_or("Cannot undo across another page clear")?;
            let mut restored = before.clone();
            restored.extend_from_slice(appended);
            write_steps(&tx, &restored)?;
        }
        tx.commit()?;
        Ok(())
    }
}
