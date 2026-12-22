//! Hit-testing is in screen pixels. Database edits stay in board coordinates.
use crate::Companion;
use eframe::egui::Rect;
#[cfg(test)]
use proof_companion::pieces;
#[cfg(test)]
use rusqlite::Connection;

use std::error::Error;

pub const RADIUS: f32 = 11.;
#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{self, pos2, vec2, Pos2};
    use proof_companion::pages;
    use serde_json::json;

    #[test]
    fn erase_and_restore_rendered_items() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE workspace(id INTEGER PRIMARY KEY,content TEXT);
            CREATE TABLE steps(id INTEGER PRIMARY KEY,body TEXT);
            INSERT INTO steps(body) VALUES('Keep this proof line')",
        )
        .unwrap();
        let drawing = json!({"page":1,"shapes":[
            {"kind":"circle","center":[400,300],"radius":50},
            {"kind":"line","from":[500,100],"to":[600,200]}]});
        db.execute("INSERT INTO steps(body) VALUES(?1)", [drawing.to_string()])
            .unwrap();
        let mut app = Companion::new(db);
        let args = json!({"name":"dot","bounds":[0,0,100,100],"svg":r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><circle cx="50" cy="50" r="10"/></svg>"#});
        let art = pieces::prepare("draw_svg", &args).unwrap();
        pieces::handle(&app.db, "draw_svg", &args, 0, art).unwrap();
        app.refresh_artwork().unwrap();
        let ctx = egui::Context::default();
        let start = std::time::Instant::now();
        while !app.overlay.gallery.loaded() {
            app.overlay
                .gallery
                .update(&mut BoardService::new(&mut app.db), &ctx)
                .unwrap();
            assert!(start.elapsed().as_secs() < 5);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(1000., 700.));
        let _ = ctx.run(Default::default(), |ctx| {
            let p = ctx.debug_painter();
            let mut drag = crate::selection::Gesture::default();
            drag.update(pos2(350., 300.));
            drag.update(pos2(650., 150.));
            let selected = app
                .overlay
                .draw(&p, rect, &pages(&app.tutor)[0], 0, &drag.rectangles());
            assert_eq!(selected.len(), 2);
            app.erase_selection(selected, &[], true, None).unwrap();
            assert_eq!(pages(&app.tutor)[0], ["Keep this proof line"]);
            app.undo_erase().unwrap();
            let target = app.overlay.draw(
                &p,
                rect,
                &pages(&app.tutor)[0],
                0,
                &[Rect::from_center_size(pos2(450., 300.), vec2(12., 12.))],
            );
            app.erase_selection(target, &[], true, None).unwrap();
            let page = &pages(&app.tutor)[0];
            assert_eq!(page[0], "Keep this proof line");
            assert_eq!(
                proof_companion::diagram::Diagram::parse(&page[1])
                    .unwrap()
                    .shapes
                    .len(),
                1
            );
            let line = app.overlay.draw(
                &p,
                rect,
                page,
                0,
                &[Rect::from_center_size(pos2(45., 19.), vec2(12., 12.))],
            );
            app.erase_selection(line, &[], true, None).unwrap();
            assert_eq!(app.tutor.len(), 1);
            assert!(app
                .overlay
                .gallery
                .draw(
                    &p,
                    rect,
                    0,
                    &[Rect::from_center_size(pos2(5., 5.), vec2(12., 12.))]
                )
                .is_empty());
            let dot = app.overlay.gallery.draw(
                &p,
                rect,
                0,
                &[Rect::from_center_size(pos2(50., 50.), vec2(12., 12.))],
            );
            app.erase_selection(dot, &[], true, None).unwrap();
            assert!(pieces::list(&app.db).unwrap().is_empty());
            app.db
                .execute("INSERT INTO steps(body) VALUES('New Claude reply')", [])
                .unwrap();
            for _ in 0..3 {
                app.undo_erase().unwrap();
            }
            assert_eq!(pieces::list(&app.db).unwrap()[0]["name"], "dot");
            assert_eq!(
                app.tutor,
                [
                    "Keep this proof line",
                    drawing.to_string().as_str(),
                    "New Claude reply"
                ]
            );
        });
    }

    #[test]
    fn clear_page_and_undo_preserve_adjacent_work() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE workspace(id INTEGER PRIMARY KEY, content TEXT);
        CREATE TABLE steps(id INTEGER PRIMARY KEY,body TEXT);
        CREATE TABLE highlights(page INTEGER,body TEXT,expires INTEGER);",
        )
        .unwrap();
        for page in 0..3 {
            db.execute(
                "INSERT INTO steps(body) VALUES(?1)",
                [json!({"fixed_page":page,"body":format!("line {page}")}).to_string()],
            )
            .unwrap();
        }
        let mut app = Companion::new(db);
        app.session.draft = "Preserve my proof".into();
        app.session.strokes = vec![vec![[0., 0.4], [1., 0.6]], vec![[0., 1.4], [1., 1.6]]];
        app.session.pen_colors = vec!["red".into(), "blue".into()];
        let area = Rect::from_min_max(pos2(0., 1.), pos2(1., 2.));
        app.erase_selection(vec![], &[area], false, Some(1))
            .unwrap();
        let content = pages(&app.tutor);
        assert_eq!(content[0], ["line 0"]);
        assert!(content[1].is_empty());
        assert_eq!(content[2], ["line 2"]);
        assert_eq!(app.session.pen_colors, ["red"]);
        app.undo_erase().unwrap();
        assert_eq!(pages(&app.tutor)[1], ["line 1"]);
        assert_eq!(app.session.pen_colors, ["red", "blue"]);
        assert_eq!(app.session.draft, "Preserve my proof");
    }
}
pub use proof_companion::erase::Target;
use proof_companion::{erase::TutorUndo, BoardService};
struct InkChange {
    index: usize,
    original: Vec<[f32; 2]>,
    color: String,
    fragments: Vec<Vec<[f32; 2]>>,
}
#[derive(Default)]
pub struct Undo {
    ink: Vec<InkChange>,
    tutor: TutorUndo,
}
impl Companion {
    pub fn erase_selection(
        &mut self,
        targets: Vec<Target>,
        areas: &[Rect],
        whole: bool,
        clear: Option<usize>,
    ) -> Result<(), Box<dyn Error>> {
        let mut undo = Undo::default();
        let mut next = self.session.clone();
        for index in (0..self.session.strokes.len()).rev() {
            let original = &self.session.strokes[index];
            if let Some(fragments) = crate::selection::cut(original, areas, whole) {
                let color = self.session.pen_colors[index].clone();
                next.strokes
                    .splice(index..=index, fragments.iter().cloned());
                next.pen_colors.splice(
                    index..=index,
                    std::iter::repeat_n(color.clone(), fragments.len()),
                );
                undo.ink.push(InkChange {
                    index,
                    original: original.clone(),
                    color,
                    fragments,
                });
            }
        }
        undo.tutor = BoardService::new(&mut self.db).erase(
            &self.tutor,
            targets,
            clear,
            (!undo.ink.is_empty()).then_some(&next),
        )?;
        self.session = next;
        if let Some(page) = clear {
            self.overlay.highlights.retain(|(n, _, _)| *n != page);
        }
        if !undo.ink.is_empty() || !undo.tutor.is_empty() {
            self.overlay.erased.push(undo);
        }
        self.refresh_artwork()
    }

    fn refresh_artwork(&mut self) -> Result<(), Box<dyn Error>> {
        self.tutor = BoardService::new(&mut self.db).steps()?;
        self.overlay.observe(&self.tutor, false);

        Ok(())
    }

    pub fn undo_erase(&mut self) -> Result<(), Box<dyn Error>> {
        let Some(undo) = self.overlay.erased.last() else {
            return Ok(());
        };
        let mut next = self.session.clone();
        for change in undo.ink.iter().rev() {
            let i = change.index.min(next.strokes.len());
            let count = change
                .fragments
                .iter()
                .zip(&next.strokes[i..])
                .take_while(|(a, b)| a == b)
                .count();
            next.strokes.splice(i..i + count, [change.original.clone()]);
            next.pen_colors.splice(i..i + count, [change.color.clone()]);
        }
        BoardService::new(&mut self.db)
            .restore_erased(&undo.tutor, (!undo.ink.is_empty()).then_some(&next))?;
        self.session = next;
        self.overlay.erased.pop();
        self.refresh_artwork()
    }
}
