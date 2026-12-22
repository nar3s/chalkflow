use base64::{engine::general_purpose::STANDARD, Engine};
use eframe::egui::*;
use proof_companion::pieces::Piece;

use proof_companion::sync::{
    engine::{Effect, Frame},
    Host, Shared,
};
use std::{
    collections::HashMap,
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

type Item = (Piece, RenderedPiece);
type Loaded = Result<Vec<Item>, String>;
#[derive(Default)]
struct Clock {
    elapsed: Duration,
    last: Option<Instant>,
}

#[derive(Default)]
pub struct Gallery {
    version: Option<i64>,
    items: Vec<Item>,
    loading: Option<(i64, mpsc::Receiver<Loaded>)>,
    order: HashMap<i64, usize>,
    clocks: HashMap<i64, Clock>,
    frames: Vec<Frame>,
    engine: Option<Shared>,
}
struct RenderedPiece {
    texture: TextureHandle,
    alpha: image::GrayImage,
    has_pixels: bool,
}
impl RenderedPiece {
    fn decode(piece: &Piece, ctx: &Context) -> Option<Self> {
        let bytes = STANDARD.decode(&piece.art.png).ok()?;
        let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
        let color =
            ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img);
        let alpha = image::GrayImage::from_fn(img.width(), img.height(), |x, y| {
            image::Luma([img.get_pixel(x, y)[3]])
        });
        Some(Self {
            has_pixels: alpha.as_raw().iter().any(|a| *a > 0),
            alpha,
            texture: ctx.load_texture(&piece.name, color, TextureOptions::LINEAR),
        })
    }
    fn touches(&self, rect: Rect, area: Rect) -> bool {
        if !rect.intersects(area) {
            return false;
        }
        let scale = vec2(self.alpha.width() as f32, self.alpha.height() as f32) / rect.size();
        let min = (area.min - rect.min) * scale;
        let max = (area.max - rect.min) * scale;
        (min.y as u32..(max.y.ceil() as u32).min(self.alpha.height())).any(|y| {
            (min.x as u32..(max.x.ceil() as u32).min(self.alpha.width()))
                .any(|x| self.alpha.get_pixel(x, y)[0] > 16)
        })
    }
}

impl Gallery {
    // Version metadata stays small even when the board includes large photos.
    // Release the SQLite snapshot before parsing JSON or decoding PNGs.
    pub fn update(
        &mut self,
        board: &mut proof_companion::BoardService,
        ctx: &Context,
    ) -> Result<(), String> {
        let version = board.artwork_revision().map_err(|e| e.to_string())?;
        if let Some((pending, rx)) = &self.loading {
            match rx.try_recv() {
                Ok(items) if *pending == version => {
                    self.loading = None;
                    let changed = items?;
                    for (piece, _) in &changed {
                        if self.version.is_some() && !piece.hidden && piece.action != "committed" {
                            self.clocks.insert(piece.version, Clock::default());
                        }
                    }
                    self.items.extend(changed);
                    self.items
                        .sort_by_key(|(piece, _)| self.order[&piece.version]);
                    self.version = Some(version);
                }
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                _ => self.loading = None,
            }
        }
        if self.version == Some(version) {
            return Ok(());
        }
        let changes = board
            .artwork_changes(|v| self.items.iter().any(|(p, _)| p.version == v))
            .map_err(|e| e.to_string())?;
        let versions = changes.versions;
        let changed = changes.changed;
        self.order = versions
            .iter()
            .enumerate()
            .map(|(i, (v, _))| (*v, i))
            .collect();
        self.items.retain_mut(|(p, _)| {
            let Some(index) = self.order.get(&p.version) else {
                return false;
            };
            p.hidden = versions[*index].1;
            true
        });
        self.clocks.retain(|key, _| self.order.contains_key(key));
        if changed.is_empty() {
            self.version = Some(version);
            return Ok(());
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.loading = Some((version, rx));
        std::thread::spawn(move || {
            let result = changed
                .into_iter()
                .map(|(v, hidden, body)| {
                    let mut piece: Piece =
                        serde_json::from_str(&body).map_err(|e| e.to_string())?;
                    piece.version = v;
                    piece.hidden = hidden;
                    let tex = RenderedPiece::decode(&piece, &ctx).ok_or("Cannot decode artwork")?;
                    Ok((piece, tex))
                })
                .collect();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        Ok(())
    }

    pub fn frame(&mut self, p: &Painter, origin: Pos2, viewport: Rect, host: Option<&Host>) {
        let mut visible = HashMap::new();
        let mut blocked = HashMap::new();
        if self.loading.is_some() {
            blocked.extend(self.order.keys().map(|v| (*v, "preparing")));
        }
        let now = Instant::now();
        let minimized = p.ctx().input(|i| i.viewport().minimized.unwrap_or(false));
        let clip = p.clip_rect().intersect(viewport).expand(0.1);
        for (piece, _) in &self.items {
            let board = Rect::from_min_size(
                origin + vec2(0., piece.page as f32 * viewport.height()),
                viewport.size(),
            );
            if !minimized && clip.contains_rect(bounds(piece, board)) {
                visible.insert(piece.name.clone(), piece.version);
            } else {
                let reason = if minimized {
                    "minimized"
                } else if board.intersects(clip.shrink(1.)) {
                    "clipped"
                } else {
                    "off_page"
                };
                blocked.insert(piece.version, reason);
                if let Some(clock) = self.clocks.get_mut(&piece.version) {
                    clock.last = None;
                }
            }
        }
        self.engine = host.map(|h| h.engine.clone());
        self.frames = self
            .engine
            .as_ref()
            .map(|e| e.lock().unwrap().render_frames(now, &visible, &blocked))
            .unwrap_or_default();
    }

    #[cfg(test)]
    pub fn loaded(&self) -> bool {
        self.version.is_some()
    }
    pub fn extent(&self) -> usize {
        self.items
            .iter()
            .map(|(p, _)| p.page + 1)
            .max()
            .unwrap_or(1)
    }

    pub fn draw(
        &mut self,
        p: &Painter,
        board: Rect,
        page: usize,
        areas: &[Rect],
    ) -> Vec<crate::eraser::Target> {
        let mut hit = vec![];
        for (piece, tex) in &mut self.items {
            if piece.page != page {
                continue;
            }
            let effects = || self.frames.iter().filter(|f| f.name == piece.name);
            let reveal = effects().find(|f| f.effect == Effect::Reveal);
            if piece.hidden && reveal.is_none() {
                continue;
            }
            let rect = bounds(piece, board);
            if !p.clip_rect().intersects(rect) {
                continue;
            }
            let mut t = 1.;
            if let Some(clock) = self
                .clocks
                .get_mut(&piece.version)
                .filter(|_| p.clip_rect().expand(0.1).contains_rect(rect))
            {
                let now = Instant::now();
                if let Some(last) = clock.last.replace(now) {
                    clock.elapsed += now.duration_since(last).min(Duration::from_millis(100));
                }
                t = (clock.elapsed.as_secs_f32() * 1000. / piece.duration as f32).min(1.);
            }
            if reveal.is_some() || effects().any(|f| f.effect == Effect::Focus) {
                self.clocks.remove(&piece.version);
                t = 1.;
            }
            render(
                p,
                piece,
                rect,
                tex.texture.id(),
                reveal.map_or(t, |f| f.progress),
                reveal.is_some(),
            );
            for effect in effects() {
                if effect.effect == Effect::Focus {
                    p.rect_stroke(
                        rect.shrink(2.),
                        4.,
                        Stroke::new(3. * effect.strength, Color32::from_rgb(248, 143, 20)),
                    );
                    p.ctx().request_repaint_after(Duration::from_millis(250));
                }
                if effect.effect == Effect::Reveal && (effect.progress < 0.004 || !tex.has_pixels) {
                    continue;
                }
                if let Some(engine) = &self.engine {
                    submit_after_draw(p, rect, engine.clone(), effect);
                }
            }
            if areas.iter().any(|area| tex.touches(rect, *area)) {
                hit.push(crate::eraser::Target::Piece(piece.name.clone()));
            }
        }
        hit
    }
}

fn bounds(piece: &Piece, board: Rect) -> Rect {
    let scale = (board.width() / 1000.).min(board.height() / 700.);
    let origin = board.center() - vec2(500., 350.) * scale;
    let [x, y, w, h] = piece.bounds;
    Rect::from_min_size(origin + vec2(x, y) * scale, vec2(w, h) * scale)
}

fn submit_after_draw(p: &Painter, rect: Rect, engine: Shared, frame: &Frame) {
    let id = frame.id.clone();
    let done = frame.final_frame;
    p.add(Shape::Callback(PaintCallback {
        rect,
        callback: Arc::new(egui_glow::CallbackFn::new(move |_, painter| {
            use eframe::glow::HasContext;
            let mut state = engine.lock().unwrap();
            let now = Instant::now();
            if !state.can_submit(&id, now) {
                return;
            }
            // SAFETY: egui_glow invokes this on the current GL context after
            // preceding meshes. Flush submits commands, without claiming scanout.
            unsafe {
                painter.gl().flush();
            }
            state.submit(&id, done, Instant::now());
        })),
    }));
}

fn render(p: &Painter, piece: &Piece, r: Rect, texture: TextureId, t: f32, replaying: bool) {
    let mut alpha = 1.;
    if t < 1. {
        p.ctx()
            .request_repaint_after(std::time::Duration::from_millis(16));
        match if replaying {
            "reveal"
        } else {
            piece.action.as_str()
        } {
            "highlight_piece" => {
                let pulse = 0.5 + 0.5 * (t * std::f32::consts::TAU * 3.).sin();
                let intensity = pulse * (1. - t).min(0.2) * 5.;
                for i in 1..=6 {
                    let glow = Color32::from_rgba_unmultiplied(
                        255,
                        155,
                        0,
                        (intensity * 180. / i as f32) as u8,
                    );
                    p.rect_stroke(r.expand(i as f32 * 1.8), 6., Stroke::new(2., glow));
                }
            }
            "morph_piece" => {
                alpha = ((t - 0.8) * 5.).max(0.);
                let eased = t * t * (3. - 2. * t);
                for (old, new) in piece.previous.iter().zip(&piece.art.paths) {
                    let n = old.len().max(new.len()).min(2048);
                    let points = (0..n)
                        .map(|i| {
                            let f = i as f32 / (n - 1) as f32;
                            r.min
                                + (sample(old, f) * (1. - eased) + sample(new, f) * eased)
                                    * r.size()
                        })
                        .collect();
                    p.add(Shape::line(
                        points,
                        Stroke::new(2.5, Color32::from_rgb(0, 109, 132)),
                    ));
                }
            }
            _ => {
                alpha = if piece.art.paths.is_empty() {
                    t
                } else {
                    ((t - 0.83) / 0.17).max(0.)
                };
                reveal(p, r, &piece.art.paths, t);
            }
        }
    }
    p.image(
        texture,
        r,
        Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
        Color32::WHITE.linear_multiply(alpha),
    );
}

fn sample(path: &[[f32; 2]], fraction: f32) -> Vec2 {
    let index = fraction * (path.len() - 1) as f32;
    let a = Vec2::from(path[index.floor() as usize]);
    let b = Vec2::from(path[index.ceil() as usize]);
    a + (b - a) * index.fract()
}

fn reveal(p: &Painter, r: Rect, paths: &[Vec<[f32; 2]>], t: f32) {
    let lengths: Vec<_> = paths
        .iter()
        .map(|path| {
            path.windows(2)
                .map(|w| ((Vec2::from(w[1]) - Vec2::from(w[0])) * r.size()).length())
                .sum::<f32>()
        })
        .collect();
    let mut left = lengths.iter().sum::<f32>() * t;
    let color = Color32::from_rgb(22, 75, 98).linear_multiply(((1. - t) * 6.).min(1.));
    for (path, length) in paths.iter().zip(lengths) {
        if length == 0. {
            continue;
        }
        let mut line = path
            .iter()
            .map(|pt| r.min + Vec2::from(*pt) * r.size())
            .collect::<Vec<_>>();
        if left < length {
            crate::trace::partial(&mut line, left / length);
            if let Some(tip) = line.last() {
                p.circle_filled(*tip, 4., color);
            }
        }
        p.add(Shape::line(line, Stroke::new(2., color)));
        left -= length;
        if left <= 0. {
            break;
        }
    }
}
