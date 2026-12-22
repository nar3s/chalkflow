use eframe::egui::*;
use proof_companion::diagram::{rgb, TextStep};
use proof_companion::diagram::{Diagram, EXAMPLE};
pub fn ink(name: &str) -> Color32 {
    let [r, g, b] = rgb(name);
    Color32::from_rgb(r, g, b)
}
#[derive(Default)]
pub struct Overlay {
    pub gallery: crate::piece_view::Gallery,
    sample: bool,
    count: usize,
    pub(crate) bottom: bool,
    hide: bool,
    pub highlights: Vec<(usize, String, i64)>,
    demo_until: i64,
    instant: bool,
    slow: bool,
    started: std::collections::HashMap<String, std::time::Instant>,
    pub tint: Option<String>,
    pub pen: Option<String>,
    pub erase: bool,
    pub erased: Vec<crate::eraser::Undo>,
    pub gesture: crate::selection::Gesture,
}
impl Overlay {
    pub fn observe(&mut self, steps: &[String], animate: bool) {
        self.started.retain(|_, t| t.elapsed().as_secs() < 15);
        if self.count == steps.len() {
            return;
        }
        if animate && !self.instant {
            for raw in steps.iter().skip(self.count) {
                self.started.insert(raw.clone(), std::time::Instant::now());
            }
        }
        self.count = steps.len();
        self.sample = false;
        self.hide = false;
    }
    fn elapsed(&self, raw: &str) -> f32 {
        if self.instant {
            return f32::INFINITY;
        }
        self.started
            .get(raw)
            .map(|t| t.elapsed().as_secs_f32() * if self.slow { 0.55 } else { 1. })
            .unwrap_or(f32::INFINITY)
    }
    pub fn tools(&mut self, ui: &mut Ui, steps: &[String]) {
        ui.horizontal_wrapped(|ui| {
            if ui.toggle_value(&mut self.sample, "Triangle demo").clicked() && self.sample {
                self.instant = false;
                self.hide = false;
                self.started
                    .insert(EXAMPLE.into(), std::time::Instant::now());
            }
            let mut hand = !self.instant;
            if ui.checkbox(&mut hand, "Hand drawing").changed() {
                self.instant = !hand;
                self.started.clear();
            }
            if hand {
                ui.checkbox(&mut self.slow, "Slow");
                if ui.button("Replay").clicked() {
                    self.hide = false;
                    if self.sample {
                        self.started
                            .insert(EXAMPLE.into(), std::time::Instant::now());
                    } else if let Some(raw) =
                        steps.iter().rev().find(|s| Diagram::parse(s).is_some())
                    {
                        self.started.insert(raw.clone(), std::time::Instant::now());
                    }
                }
            }
            if self.sample && ui.button("Highlight for 4s").clicked() {
                self.demo_until = proof_companion::now_ms() + 4000;
            }
            ui.checkbox(&mut self.bottom, "Text at bottom");
            ui.checkbox(&mut self.hide, "Ink only");
        });
    }
    pub fn draw(
        &self,
        p: &Painter,
        r: Rect,
        steps: &[String],
        page: usize,
        areas: &[Rect],
    ) -> Vec<crate::eraser::Target> {
        if self.hide {
            return vec![];
        }
        let mut hit = vec![];
        let demo = [EXAMPLE.to_owned()];
        let drawings = if self.sample { &demo[..] } else { steps };
        for (index, raw) in drawings.iter().enumerate() {
            let Some(mut d) = Diagram::parse(raw) else {
                continue;
            };
            for (_, c, _) in &mut d.shapes {
                if c.is_none() {
                    *c = self.tint.clone();
                }
            }
            if !self.sample {
                for (i, (item, _, width)) in d.shapes.iter().enumerate() {
                    if areas
                        .iter()
                        .any(|area| crate::selection::touches(item, r, *area, width.unwrap_or(2.4)))
                    {
                        hit.push(crate::eraser::Target::Step {
                            page,
                            index,
                            shape: Some(i),
                        });
                    }
                }
            }
            Self::paint(p, r, d, 1., false, self.elapsed(raw))
        }
        let lines: Vec<_> = steps
            .iter()
            .enumerate()
            .filter(|(_, s)| Diagram::parse(s).is_none())
            .collect();
        let mut y = if self.bottom {
            r.bottom() - 12.
        } else {
            r.top() + 12.
        };
        for (i, (index, s)) in lines.into_iter().enumerate() {
            let step = serde_json::from_str::<TextStep>(s).unwrap_or_else(|_| TextStep {
                text: s.to_string(),
                color: self.tint.clone().unwrap_or_else(|| "teal".into()),
            });
            let color = ink(&step.color);
            let elapsed = self.elapsed(s);
            let visible = (elapsed * 32.) as usize;
            if visible < step.text.chars().count() {
                p.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(25));
            }
            let galley = p.layout(
                format!(
                    "{}.  {}",
                    i + 1,
                    step.text.chars().take(visible).collect::<String>()
                ),
                FontId::proportional(19.),
                color,
                (r.width() - 32.).max(10.),
            );
            let h = galley.size().y + 6.;
            if self.bottom {
                y -= h;
            }
            let start = pos2(r.left() + 16., y);
            if areas.iter().any(|area| {
                Rect::from_min_size(start, galley.size())
                    .expand(2.)
                    .intersects(*area)
            }) {
                hit.push(crate::eraser::Target::Step {
                    page,
                    index,
                    shape: None,
                });
            }
            p.galley(start, galley, color);
            if !self.bottom {
                y += h;
            }
        }
        hit
    }
    pub fn flash(&self, p: &Painter, r: Rect, page: usize) {
        if self.hide {
            return;
        }
        if self.sample && self.demo_until > proof_companion::now_ms() {
            let remaining = self.demo_until - proof_companion::now_ms();
            Self::paint(p,r,Diagram::parse(r#"{"shapes":[{"kind":"circle","center":[460,310],"radius":40,"color":"red"}]}"#).unwrap(),(remaining as f32/450.).clamp(0.,1.),true,f32::INFINITY);
            p.ctx()
                .request_repaint_after(std::time::Duration::from_millis(30));
        }
        for (n, raw, end) in &self.highlights {
            let remaining = *end - proof_companion::now_ms();
            if *n == page && remaining > 0 {
                if let Some(d) = Diagram::parse(raw) {
                    let alpha = (remaining as f32 / d.fade_ms.max(1.)).min(1.);
                    let life = serde_json::from_str::<serde_json::Value>(raw)
                        .ok()
                        .and_then(|v| v["seconds"].as_f64())
                        .unwrap_or(1.) as f32;
                    let elapsed = if self.instant {
                        f32::INFINITY
                    } else {
                        (life - remaining as f32 / 1000.).max(0.)
                    };
                    Self::paint(p, r, d, alpha, true, elapsed);
                    p.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(if alpha < 1. {
                            16
                        } else {
                            60
                        }));
                }
            }
        }
    }
    fn paint(p: &Painter, r: Rect, d: Diagram, opacity: f32, temp: bool, elapsed: f32) {
        let scale = (r.width() / 1000.).min(r.height() / 700.);
        let origin = r.center() - vec2(500., 350.) * scale;
        let total: f32 = d.shapes.iter().map(|s| crate::trace::weight(&s.0)).sum();
        let duration = if temp {
            0.55
        } else {
            (total / 650.).clamp(0.45, 7.)
        };
        let mut remaining = total * (elapsed / duration).min(1.);
        let complete = elapsed >= duration;
        for (item, color, width) in d.shapes {
            let weight = crate::trace::weight(&item);
            let t = if complete {
                1.
            } else {
                (remaining / weight).clamp(0., 1.)
            };
            let color = ink(color.as_deref().unwrap_or("teal")).linear_multiply(opacity);
            let pen = Stroke::new(width.unwrap_or(if temp { 4. } else { 2.4 }), color);
            crate::trace::draw(p, item, pen, origin, scale, t);
            if t < 1. {
                break;
            }
            remaining -= weight;
        }
    }
}
