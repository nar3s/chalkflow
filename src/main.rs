#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod eraser;
mod overlay;
mod piece_view;
mod selection;
mod trace;
mod tutor_view;
use eframe::egui::{self, Color32, Pos2, Sense, Stroke, Vec2};
use proof_companion::{
    session::{Revision, Session},
    BoardService,
};
use rusqlite::Connection;
use std::time::{Duration, Instant};

struct Companion {
    session: Session,
    db: Connection,
    saved: String,
    last_save: Instant,
    status: String,
    tab: usize,
    selected: usize,
    pinned: bool,
    load_failed: bool,
    sharing: bool,
    host: Option<proof_companion::sync::Host>,
    shared: Option<Session>,
    shared_page: Option<usize>,
    activity: String,
    tutor: Vec<String>,
    sync: Instant,
    overlay: overlay::Overlay,
    view: tutor_view::TutorView,
    offset: f32,
    fullscreen: bool,
    call_view: bool,
    pan: bool,
    jump: String,
    message: String,
}

impl Companion {
    fn new(mut db: Connection) -> Self {
        let stored = BoardService::new(&mut db).workspace();
        let (session, status, load_failed) = match stored {
            Ok(raw) => match serde_json::from_str(&raw) {
                Ok(s) => (s, "Saved session restored".into(), false),
                Err(e) => (
                    Session::default(),
                    format!("Could not restore session; saving disabled: {e}"),
                    true,
                ),
            },
            Err(rusqlite::Error::QueryReturnedNoRows) => (
                Session::default(),
                "Ready — voice stays in your tutor app".into(),
                false,
            ),
            Err(e) => (
                Session::default(),
                format!("Could not read session; saving disabled: {e}"),
                true,
            ),
        };
        let mut session = session;
        session
            .pen_colors
            .resize(session.strokes.len(), "black".into());
        let tutor = BoardService::new(&mut db).steps().unwrap_or_default();
        let mut overlay = overlay::Overlay::default();
        let _ = proof_companion::pieces::init(&db);
        overlay.observe(&tutor, false);
        let call_view = std::env::args().any(|a| a == "--call-view");
        let page = if call_view {
            BoardService::new(&mut db).viewport().unwrap_or_default()
        } else {
            0
        };
        Self {
            session,
            db,
            saved: String::new(),
            last_save: Instant::now(),
            status,
            tab: 0,
            selected: 0,
            pinned: false,
            load_failed,
            host: None,
            shared: None,
            shared_page: None,
            activity: String::new(),
            sharing: std::env::args().any(|a| a == "--resume-sharing"),
            tutor,
            sync: Instant::now(),
            overlay,
            view: Default::default(),
            offset: page as f32,
            message: String::new(),
            fullscreen: false,
            call_view,
            pan: false,
            jump: String::new(),
        }
    }

    fn update_sharing(&mut self, ctx: &egui::Context) {
        if self.sharing && self.host.is_none() {
            match proof_companion::sync::Host::start(ctx.clone()) {
                Ok(host) => self.host = Some(host),
                Err(e) => {
                    self.sharing = false;
                    self.status = format!("Sharing unavailable: {e}");
                    return;
                }
            }
        }
        if let Err(e) = self.publish() {
            self.sharing = false;
            self.host = None;
            self.shared = None;
            self.shared_page = None;
            self.status = format!("Sharing failed: {e}");
        }
        // Keep the camera stable until the learner finishes a pen or eraser gesture.
        if self.sharing && !ctx.input(|i| i.pointer.primary_down()) {
            if let Some(host) = &self.host {
                match BoardService::new(&mut self.db).take_views(host.session()) {
                    Ok(commands) => self.view.receive(commands, &mut self.offset),
                    Err(err) => self.message = err.to_string(),
                }
            }
        }
    }

    fn publish(&mut self) -> rusqlite::Result<()> {
        if self.sharing {
            if let Some(host) = &self.host {
                self.activity = host
                    .activity()
                    .unwrap_or_else(|_| "Tool status unavailable".into());
            }
            let mut board = BoardService::new(&mut self.db);
            if let Some(next) = board.clear_requested(&self.session, |page| {
                if let Some(host) = &self.host {
                    host.engine.lock().unwrap().invalidate_page(page);
                }
            })? {
                self.session = next;
            }
            self.tutor = board.steps()?;
            self.overlay.highlights = board.highlights()?;
            let nav = board.navigation()?;
            if let Some(page) = nav {
                self.view.reset();
                self.offset = page as f32;
            }
            let page = self.offset.round() as usize;
            let current = &self.session;
            let changed = self.shared.as_ref().is_none_or(|prev| {
                prev.problem != current.problem
                    || prev.draft != current.draft
                    || prev.strokes != current.strokes
                    || prev.tutor_color != current.tutor_color
            });
            if changed || nav.is_some() || self.shared_page != Some(page) {
                let raw=changed.then(||serde_json::json!({"problem":current.problem,"draft":current.draft,"ink":current.strokes,"page":page,"tutor_color":current.tutor_color}).to_string());
                let session = self.host.as_ref().map_or("offline", |host| host.session());
                board.publish(session, raw.as_deref(), page, nav)?;
                if changed {
                    self.shared = Some(self.session.clone());
                    self.persist();
                }
                self.shared_page = Some(page);
            }
        } else {
            self.host = None;
            self.shared = None;
            self.shared_page = None;
            self.view = Default::default();
            BoardService::new(&mut self.db).stop_sharing()?;
            self.overlay.highlights.clear();
        }
        self.sync = Instant::now();
        Ok(())
    }

    fn persist(&mut self) {
        if self.load_failed {
            return;
        }
        let result = serde_json::to_string(&self.session)
            .map_err(|e| e.to_string())
            .and_then(|raw| {
                if raw != self.saved {
                    BoardService::new(&mut self.db)
                        .save_workspace(&raw)
                        .map_err(|e| e.to_string())?;
                    self.saved = raw;
                    self.status = "Saved locally".into();
                }
                Ok(())
            });
        if let Err(e) = result {
            self.status = format!("Save failed — keep this window open: {e}");
        }
        self.last_save = Instant::now();
    }

    fn request(&self, mode: &str) -> String {
        format!(
            "Problem: {}\n\nMy attempt:\n{}\n\n{}",
            self.session.problem,
            numbered(&self.session.draft),
            mode
        )
    }
}

fn numbered(proof: &str) -> String {
    proof
        .lines()
        .enumerate()
        .map(|(i, line)| format!("{}. {}", i + 1, line))
        .collect::<Vec<_>>()
        .join("\n")
}

impl eframe::App for Companion {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.sharing {
            self.view = Default::default();
        }
        if self.view.zoomed() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.view.reset();
        } else if self.call_view && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.call_view = false;
        } else if ctx.input(|i| {
            i.key_pressed(egui::Key::F11) || (self.fullscreen && i.key_pressed(egui::Key::Escape))
        }) {
            self.fullscreen = !self.fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
        }
        let dirty = self
            .host
            .as_ref()
            .is_some_and(|h| h.dirty.swap(false, std::sync::atomic::Ordering::AcqRel));
        if self.sharing
            && (dirty || self.host.is_none() || self.sync.elapsed() > Duration::from_millis(250))
        {
            self.update_sharing(ctx);
        }
        if let Err(e) = self
            .overlay
            .gallery
            .update(&mut BoardService::new(&mut self.db), ctx)
        {
            self.message = e.to_string();
        }
        let original_offset = self.offset;
        let board_only = self.fullscreen || self.call_view;
        if !board_only {
            egui::TopBottomPanel::top("header").show(ctx, |ui| {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.heading("Proof companion");
                    ui.separator();
                    ui.label("Think aloud. Keep your own work.");
                    if ui.checkbox(&mut self.pinned, "Keep on top").changed() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if self.pinned {
                            egui::WindowLevel::AlwaysOnTop
                        } else {
                            egui::WindowLevel::Normal
                        }));
                    }
                    if ui.button("Save").clicked() {
                        self.persist();
                    }
                    if ui.button("Export PDF").clicked() {
                        self.archive(false);
                    }
                    if ui.button("Archive & new").clicked() {
                        self.archive(true);
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    let changed = ui
                        .checkbox(&mut self.sharing, "Share board with local tutor tools")
                        .changed();
                    if changed {
                        self.update_sharing(ctx);
                    }
                    ui.small(if self.sharing {
                        self.activity.as_str()
                    } else {
                        "Sharing off"
                    });
                });
                ui.add_space(8.0);
            });
            egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.label(&self.status);
            if !self.message.is_empty(){ui.label(&self.message);}
            ui.small("Paste text with Ctrl+V. Reviews happen only when you share a request with your tutor.");
        });
            egui::SidePanel::right("proof").default_width(420.0).min_width(300.0).show(ctx, |ui| {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, 0, "My proof");
                ui.selectable_value(&mut self.tab, 1, "Reviews");
                ui.selectable_value(&mut self.tab, 2, "Reference");
            });
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                match self.tab {
                    0 => {
                        ui.label("Type here or paste your dictated proof from the tutor.");
                        ui.add(egui::TextEdit::multiline(&mut self.session.draft).desired_width(f32::INFINITY).desired_rows(18));
                        if ui.button("Save attempt & copy review request").clicked() && !self.session.draft.trim().is_empty() {
                            self.session.revisions.push(Revision { proof: self.session.draft.clone(), feedback: String::new() });
                            self.selected = self.session.revisions.len() - 1;
                            self.persist();
                            ctx.copy_text(self.request("Review only now. Identify the first gap by line number and ask how I would fix it. Do not give a complete solution unless I ask."));
                            self.tab = 1;
                        }
                        if ui.button("Copy hint request").clicked() {
                            ctx.copy_text(self.request("Give me one guiding question, then wait for my next attempt."));
                        }
                        if ui.button("Copy dictation instructions").clicked() {
                            ctx.copy_text("Write down my spoken proof in numbered mathematical statements. Preserve my reasoning. Flag unclear notation. Wait until I say review now before correcting anything.".into());
                        }
                    }
                    1 => {
                        ui.label("Each review keeps an unchanged copy of your attempt.");
                        for i in 0..self.session.revisions.len() {
                            ui.selectable_value(&mut self.selected, i, format!("Attempt {}", i + 1));
                        }
                        if let Some(revision) = self.session.revisions.get_mut(self.selected) {
                            ui.separator();
                            ui.label(numbered(&revision.proof));
                            ui.separator();
                            ui.label("Paste review feedback here; include the relevant line numbers.");
                            ui.add(egui::TextEdit::multiline(&mut revision.feedback).desired_width(f32::INFINITY).desired_rows(12));
                        } else { ui.label("No reviews yet. Save an attempt from My proof."); }
                    }
                    _ => {
                        ui.label("Optional worked proof — stored separately from your attempts.");
                        if ui.button("Copy worked-proof request").clicked() {
                            ctx.copy_text(format!("Give a complete numbered proof, stating where assumptions are used. Problem: {}", self.session.problem));
                        }
                        ui.add(egui::TextEdit::multiline(&mut self.session.reference).desired_width(f32::INFINITY).desired_rows(22));
                    }
                }
            });
        });
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            if !board_only {
                ui.heading("Problem");
                ui.add(
                    egui::TextEdit::multiline(&mut self.session.problem)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                );
                ui.horizontal(|ui| {
                    ui.heading("Whiteboard");
                    if ui.button("Copy problem").clicked() {
                        ctx.copy_text(self.session.problem.clone());
                    }
                });
            }
            let pages = proof_companion::pages(&self.tutor);
            self.overlay.observe(&self.tutor, true);
            if !board_only {
                self.overlay.tools(ui, &self.tutor);
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Default tutor color");
                ui.selectable_value(&mut self.session.tutor_color, None, "Auto");
                for name in proof_companion::diagram::COLORS {
                    let [r, g, b] = proof_companion::diagram::rgb(name);
                    let (rect, button) =
                        ui.allocate_exact_size(egui::vec2(21., 22.), Sense::click());
                    let color = Color32::from_rgb(r, g, b);
                    ui.painter().circle_filled(rect.center(), 7., color);
                    if self.session.tutor_color.as_deref() == Some(name) || button.hovered() {
                        ui.painter()
                            .circle_stroke(rect.center(), 10., Stroke::new(1.5, color));
                    }
                    if button
                        .on_hover_text(format!("Use {name} when no color is specified"))
                        .clicked()
                    {
                        self.session.tutor_color = Some(name.into());
                    }
                }
            });
            self.overlay.tint = self.session.tutor_color.clone();
            ui.horizontal_wrapped(|ui| {
                if ui
                    .selectable_label(!self.overlay.erase && !self.pan, "Pen")
                    .clicked()
                {
                    self.pan = false;
                    self.overlay.erase = false;
                }
                for name in proof_companion::diagram::COLORS {
                    let (rect, button) =
                        ui.allocate_exact_size(egui::vec2(21., 22.), Sense::click());
                    let color = overlay::ink(name);
                    ui.painter().circle_filled(rect.center(), 7., color);
                    if self.overlay.pen.as_deref().unwrap_or("black") == name || button.hovered() {
                        ui.painter()
                            .circle_stroke(rect.center(), 10., Stroke::new(1.5, color));
                    }
                    if button.on_hover_text(format!("Draw in {name}")).clicked() {
                        self.overlay.pen = Some(name.into());
                        self.pan = false;
                        self.overlay.erase = false;
                    }
                }
                if ui
                    .selectable_label(self.overlay.erase && !self.overlay.gesture.area, "Eraser")
                    .clicked()
                {
                    self.overlay.gesture.area = false;
                    self.pan = false;
                    self.overlay.erase = true;
                }
                if ui
                    .selectable_label(
                        self.overlay.erase && self.overlay.gesture.area,
                        "Erase area",
                    )
                    .on_hover_text("Drag a rectangle. Release to erase.")
                    .clicked()
                {
                    self.pan = false;
                    self.overlay.erase = true;
                    self.overlay.gesture.area = true;
                }
                if let Some(host) = &self.host {
                    for (label, redo) in [("Undo tutor", false), ("Redo tutor", true)] {
                        if ui.button(label).clicked() {
                            let result =
                                BoardService::new(&mut self.db).history(host.session(), redo);
                            self.message = result.err().map(|e| e.to_string()).unwrap_or_default();
                            self.shared_page = None;
                            ctx.request_repaint();
                        }
                    }
                }
                if ui.button("Undo stroke").clicked() {
                    self.session.strokes.pop();
                    self.session.pen_colors.pop();
                }
                if ui
                    .add_enabled(
                        !self.overlay.erased.is_empty(),
                        egui::Button::new("Undo erase"),
                    )
                    .clicked()
                {
                    if let Err(e) = self.undo_erase() {
                        self.message = e.to_string();
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                // Leave the normal Windows compositor in charge when switching
                // between a voice client and a captured board.
                if ui
                    .selectable_label(self.call_view, "Call view")
                    .on_hover_text(
                        "Show just the board in a regular window. Keep it open during voice calls.",
                    )
                    .clicked()
                {
                    self.call_view = !self.call_view;
                    if self.fullscreen {
                        self.fullscreen = false;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                    }
                }
                if ui
                    .button(if self.fullscreen {
                        "Exit full screen (Esc)"
                    } else {
                        "Full screen (F11)"
                    })
                    .clicked()
                {
                    self.fullscreen = !self.fullscreen;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
                }
                if ui
                    .add_enabled(self.view.zoomed(), egui::Button::new("Fit page"))
                    .on_hover_text("Reset zoom (Esc)")
                    .clicked()
                {
                    self.view.reset();
                }
                if ui.toggle_value(&mut self.pan, "Pan").clicked() {
                    self.overlay.erase = false;
                }
                let page = self.offset.round() as usize;
                if let Some(host) = &self.host {
                    if board_only {
                        ui.small(&self.activity);
                    }
                    let stopped = host.engine.lock().unwrap().stopped;
                    if stopped {
                        if ui.button("Resume cues").clicked() {
                            host.engine.lock().unwrap().resume();
                        }
                    } else if ui.button("Stop cues").clicked() {
                        host.stop();
                        self.view.reset();
                    }
                }
                if ui.button(format!("Clear page {}", page + 1)).clicked() {
                    if let Some(host) = &self.host {
                        host.engine.lock().unwrap().invalidate_page(page);
                    }
                    let area = egui::Rect::from_min_max(
                        egui::pos2(0., page as f32),
                        egui::pos2(1., page as f32 + 1.),
                    );
                    if let Err(e) = self.erase_selection(vec![], &[area], false, Some(page)) {
                        self.message = e.to_string();
                    }
                    ctx.request_repaint();
                }
                if ui.button("Top").clicked() {
                    self.offset = 0.;
                }
                if ui.button("Latest tutor step").clicked() {
                    self.offset = (pages.len() - 1) as f32;
                }
                if ui.button("Previous").clicked()
                    || ctx.input(|i| i.key_pressed(egui::Key::PageUp))
                {
                    self.offset = (self.offset.ceil() - 1.).max(0.);
                }
                if ui.button("Next page").clicked()
                    || ctx.input(|i| i.key_pressed(egui::Key::PageDown))
                {
                    self.offset = self.offset.floor() + 1.;
                }
                ui.label("Page");
                let field = ui.add(
                    egui::TextEdit::singleline(&mut self.jump)
                        .hint_text((self.offset.round() as usize + 1).to_string())
                        .desired_width(56.)
                        .char_limit(6),
                );
                let target = self
                    .jump
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=100000).contains(n));
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui
                    .add_enabled(target.is_some(), egui::Button::new("Go"))
                    .clicked()
                    || enter
                {
                    if let Some(page) = target {
                        self.offset = (page - 1) as f32;
                        self.jump.clear();
                        field.surrender_focus();
                    }
                }
                if !self.jump.is_empty() && target.is_none() {
                    ui.label("Enter 1–100000");
                }
                if board_only && self.sharing && ui.button("Stop sharing").clicked() {
                    self.sharing = false;
                    let _ = self.publish();
                }
            });
            let size = ui.available_size();
            let (response, painter) = ui.allocate_painter(
                egui::vec2((size.x - 14.).max(1.), size.y.max(1.)),
                if self.overlay.erase {
                    Sense::click_and_drag()
                } else {
                    Sense::drag()
                },
            );
            let track = egui::Rect::from_min_size(
                response.rect.right_top(),
                egui::vec2(14., response.rect.height()),
            );
            let bar = ui
                .interact(track, ui.id().with("board-scroll"), Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::Grab);
            let furthest = self
                .session
                .strokes
                .iter()
                .flatten()
                .map(|p| p[1].floor() as usize)
                .max()
                .unwrap_or(0);
            let limit = ctx.data_mut(|data| {
                let max = data.get_temp_mut_or_default::<f32>(egui::Id::new("board-pages"));
                if !bar.dragged() {
                    *max = max
                        .max(
                            pages
                                .len()
                                .max(furthest + 1)
                                .max(self.overlay.gallery.extent())
                                as f32,
                        )
                        .max(self.offset.floor() + 1.);
                }
                (*max).max(1.)
            });
            let thumb = (track.height() / (limit + 1.)).max(32.).min(track.height());
            let travel = (track.height() - thumb).max(1.);
            if bar.dragged() || bar.clicked() {
                if let Some(pos) = bar.interact_pointer_pos() {
                    self.offset =
                        ((pos.y - track.top() - thumb / 2.) / travel).clamp(0., 1.) * limit;
                }
            }
            ui.painter().rect_filled(
                track.shrink2(egui::vec2(4., 0.)),
                3.,
                Color32::from_rgb(225, 230, 231),
            );
            ui.painter().rect_filled(
                egui::Rect::from_min_size(
                    track.min + egui::vec2(4., travel * self.offset / limit),
                    egui::vec2(6., thumb),
                ),
                3.,
                Color32::from_rgb(44, 119, 116),
            );
            painter.rect_filled(response.rect, 8.0, Color32::from_rgb(249, 247, 240));
            if (response.contains_pointer() || bar.hovered()) && !response.dragged() {
                self.offset = (self.offset
                    - ui.input(|i| i.raw_scroll_delta.y) / response.rect.height().max(1.))
                .max(0.);
            }
            if self.pan && response.dragged() {
                self.offset = (self.offset
                    - response.drag_delta().y / response.rect.height().max(1.))
                .max(0.);
            }
            if self.offset != original_offset {
                self.view.reset();
            }
            let layout = (
                response.rect.width(),
                response.rect.height(),
                self.overlay.bottom,
            );
            if self.sharing
                && self.view.layout != Some(layout)
                && layout.0 > 0.
                && layout.1 > 0.
                && BoardService::new(&mut self.db).save_layout(layout).is_ok()
            {
                self.view.layout = Some(layout);
            }
            // Transform only board primitives. Hit testing uses the inverse camera.
            let camera = self.view.transform(response.rect);
            let inverse = camera.inverse();
            let screen = painter.clone();
            let mut painter = painter;
            painter.set_clip_rect(inverse.mul_rect(screen.clip_rect()));
            let first = painter.add(egui::Shape::Noop);
            let origin = response.rect.min - egui::vec2(0., self.offset * response.rect.height());
            let gesture = &mut self.overlay.gesture;
            if !self.overlay.erase
                || ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.pointer.primary_pressed())
            {
                gesture.path.clear();
            }
            let cursor = response
                .interact_pointer_pos()
                .or_else(|| response.hover_pos())
                .filter(|_| self.overlay.erase)
                .map(|pos| inverse * pos);
            let finish = self.overlay.erase && (response.clicked() || response.drag_stopped());
            if self.overlay.erase
                && (response.is_pointer_button_down_on() || finish || response.dragged())
            {
                if let Some(pos) = cursor {
                    if gesture.path.is_empty() {
                        if let Some(start) = ctx.input(|i| i.pointer.press_origin()) {
                            gesture.update(inverse * response.rect.clamp(start));
                        }
                    }
                    gesture.update(response.rect.clamp(pos));
                }
            }
            let areas = if finish { gesture.rectangles() } else { vec![] };
            self.overlay
                .gallery
                .frame(&painter, origin, response.rect, self.host.as_ref());
            let mut targets = vec![];
            for i in self.offset.floor() as usize..=self.offset.ceil() as usize {
                let rect = egui::Rect::from_min_size(
                    origin + egui::vec2(0., i as f32 * response.rect.height()),
                    response.rect.size(),
                );
                painter.hline(
                    rect.x_range(),
                    rect.top(),
                    Stroke::new(3., Color32::from_rgb(122, 151, 152)),
                );
                painter.text(
                    rect.right_top() + egui::vec2(-12., 10.),
                    egui::Align2::RIGHT_TOP,
                    format!("Page {}", i + 1),
                    egui::FontId::proportional(14.),
                    Color32::DARK_GRAY,
                );
                for k in 1..20 {
                    let y = rect.top() + k as f32 * rect.height() / 20.;
                    painter.hline(
                        rect.left()..=rect.left() + 8.,
                        y,
                        Stroke::new(1., Color32::GRAY),
                    );
                }
                let selection = areas
                    .iter()
                    .map(|r| r.intersect(rect.intersect(response.rect)))
                    .filter(|r| r.is_positive())
                    .collect::<Vec<_>>();
                let step = self.overlay.draw(
                    &painter.with_clip_rect(rect.intersect(response.rect)),
                    rect,
                    pages.get(i).map(Vec::as_slice).unwrap_or_default(),
                    i,
                    &selection,
                );
                let artwork = self.overlay.gallery.draw(
                    &painter.with_clip_rect(rect.intersect(response.rect)),
                    rect,
                    i,
                    &selection,
                );
                targets.extend(step);
                targets.extend(artwork);
            }
            // Coordinates are normalized to preserve work when the window is resized.
            if let Some(pos) = cursor {
                let red = Color32::from_rgb(190, 48, 39);
                let gesture = &self.overlay.gesture;
                if gesture.area {
                    if let Some(start) = gesture.path.first() {
                        let rect = egui::Rect::from_two_pos(*start, response.rect.clamp(pos));
                        painter.rect_filled(rect, 0., red.linear_multiply(0.12));
                        painter.rect_stroke(rect, 0., Stroke::new(1.5, red));
                    }
                } else {
                    painter.circle_stroke(pos, eraser::RADIUS, Stroke::new(1.5, red));
                    if gesture.path.len() > 1 {
                        painter.add(egui::Shape::line(
                            gesture.path.clone(),
                            Stroke::new(22., red.linear_multiply(0.2)),
                        ));
                    }
                }
            }
            if finish {
                let normalize = |p: Pos2| Pos2::ZERO + (p - origin) / response.rect.size();
                let ink_areas = areas
                    .iter()
                    .map(|r| egui::Rect::from_min_max(normalize(r.min), normalize(r.max)))
                    .collect::<Vec<_>>();
                let whole = !self.overlay.gesture.area;
                if response.clicked() && whole {
                    let ink_hit = self
                        .session
                        .strokes
                        .iter()
                        .any(|s| selection::cut(s, &ink_areas, true).is_some());
                    if ink_hit {
                        targets.clear()
                    } else {
                        targets = targets.pop().into_iter().collect();
                    }
                }
                self.overlay.gesture.path.clear();
                if !areas.is_empty() {
                    if let Err(e) = self.erase_selection(targets, &ink_areas, whole, None) {
                        self.message = e.to_string();
                    }
                }
                ctx.request_repaint();
            }
            if !self.pan && !self.overlay.erase && response.drag_started() {
                self.session.strokes.push(vec![]);
                self.session
                    .pen_colors
                    .push(self.overlay.pen.clone().unwrap_or_else(|| "black".into()));
            }
            if !self.pan && !self.overlay.erase && response.dragged() {
                if let Some(p) = response.interact_pointer_pos() {
                    if response.rect.contains(p) {
                        let local = inverse * p - origin;
                        let point = [
                            local.x / response.rect.width(),
                            local.y / response.rect.height(),
                        ];
                        if let Some(stroke) = self.session.strokes.last_mut() {
                            stroke.push(point);
                        }
                    }
                }
            }
            for (stroke, c) in self.session.strokes.iter().zip(&self.session.pen_colors) {
                let points: Vec<Pos2> = stroke
                    .iter()
                    .map(|p| {
                        origin
                            + Vec2::new(p[0] * response.rect.width(), p[1] * response.rect.height())
                    })
                    .collect();
                if points.len() > 1 {
                    painter.add(egui::Shape::line(points, Stroke::new(2.5, overlay::ink(c))));
                }
            }
            for i in self.offset.floor() as usize..=self.offset.ceil() as usize {
                let rect = egui::Rect::from_min_size(
                    origin + egui::vec2(0., i as f32 * response.rect.height()),
                    response.rect.size(),
                );
                self.overlay.flash(
                    &painter.with_clip_rect(rect.intersect(response.rect)),
                    rect,
                    i,
                );
            }
            if self.view.zoomed() {
                let end = painter.add(egui::Shape::Noop);
                ctx.graphics_mut(|g| {
                    g.entry(painter.layer_id())
                        .transform_range(first, end, camera)
                });
            }
            self.view.paint(&screen, response.rect, camera);
        });
        if self.last_save.elapsed() > Duration::from_secs(1) {
            self.persist();
        }
        ctx.request_repaint_after(Duration::from_millis(if self.sharing { 150 } else { 500 }));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.sharing = false;
        let _ = self.publish();
        self.persist();
    }
}

impl Companion {
    fn archive(&mut self, new: bool) {
        let result = (|| -> Result<String, Box<dyn std::error::Error>> {
            if self.load_failed {
                return Err("Cannot archive while recovery is pending".into());
            }
            let fresh = new.then(|| Session {
                problem: String::new(),
                ..Session::default()
            });
            let path = BoardService::new(&mut self.db).archive(&self.session, fresh.as_ref())?;
            if let Some(fresh) = fresh {
                self.session = fresh;
                self.view = Default::default();
                self.sharing = false;
                self.host = None;
                self.shared = None;
                self.shared_page = None;
                self.tutor.clear();
                self.tab = 0;
                self.selected = 0;
                self.overlay = Default::default();
                self.offset = 0.;
                self.jump.clear();
                self.saved.clear();
            }
            Ok(path)
        })();
        self.message = match result {
            Ok(path) => format!("Saved to {path}"),
            Err(e) => format!("Export failed: {e}"),
        };
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut db = proof_companion::open()?;
    BoardService::new(&mut db).stop_sharing()?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_maximized(std::env::args().any(|arg| arg == "--call-view"))
            .with_inner_size([1200.0, 800.0])
            .with_min_inner_size([800.0, 550.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Proof companion",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::light());
            Ok(Box::new(Companion::new(db)))
        }),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn navigation_survives_new_steps() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE workspace(id INTEGER PRIMARY KEY, content TEXT);
        CREATE TABLE live(id INTEGER PRIMARY KEY,board TEXT,heartbeat INTEGER);
        CREATE TABLE navigation(id INTEGER PRIMARY KEY,page INTEGER);
        CREATE TABLE highlights(page INTEGER,body TEXT,expires INTEGER);
        CREATE TABLE steps(id INTEGER PRIMARY KEY,body TEXT);
        INSERT INTO navigation VALUES(1,1);",
        )
        .unwrap();
        for _ in 0..6 {
            db.execute(
                "INSERT INTO steps(body) VALUES(?1)",
                [proof_companion::diagram::EXAMPLE],
            )
            .unwrap();
        }
        let mut app = Companion::new(db);
        app.offset = 5.;
        app.sharing = true;
        app.publish().unwrap();
        let writes = app.db.total_changes();
        app.publish().unwrap();
        assert_eq!(writes, app.db.total_changes());
        let board: String = app
            .db
            .query_row("SELECT board FROM live", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&board).unwrap()["page"],
            1
        );
        app.db
            .execute("INSERT INTO steps(body) VALUES('more')", [])
            .unwrap();
        app.publish().unwrap();
        assert_eq!(app.offset, 1.);
        app.session.strokes = vec![vec![[0., 0.2], [1., 0.6]], vec![[0., 1.2], [1., 1.7]]];
        app.session.pen_colors = vec!["red".into(), "blue".into()];
        app.db
            .execute("INSERT INTO clear_requests VALUES(1)", [])
            .unwrap();
        app.publish().unwrap();
        let remaining = proof_companion::pages(&app.tutor);
        assert!(remaining[1].is_empty());
        assert!(!remaining[2].is_empty());
        assert_eq!(app.session.pen_colors, ["red"]);
        assert_eq!(app.session.strokes.len(), 1);
    }
    #[test]
    fn saved_attempt_survives_draft_changes_and_restart() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE workspace(id INTEGER PRIMARY KEY, content TEXT NOT NULL)")
            .unwrap();
        let mut app = Companion::new(db);
        app.session.draft = "Original argument".into();
        app.session.revisions.push(Revision {
            proof: app.session.draft.clone(),
            feedback: "Justify line 1".into(),
        });
        app.session.draft = "Revised argument".into();
        app.session.strokes.push(vec![[0.2, 0.3], [0.4, 0.5]]);
        app.persist();
        let restored = Companion::new(app.db);
        assert_eq!(restored.session.draft, "Revised argument");
        assert_eq!(restored.session.revisions[0].proof, "Original argument");
        assert_eq!(restored.session.revisions[0].feedback, "Justify line 1");
        assert_eq!(restored.session.strokes.len(), 1);
    }
}
