//! Display-only camera and pointer. Stored page coordinates never change.
use eframe::egui::{emath::TSTransform, pos2, Color32, Painter, Pos2, Rect, Stroke};
use proof_companion::guidance::{Command, Request};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct TutorView {
    pub layout: Option<(f32, f32, bool)>,
    zoom: Option<([f32; 4], Option<f32>)>,
    pointer: Option<Pointer>,
}

struct Pointer {
    from: Pos2,
    to: Pos2,
    color: Color32,
    started: Instant,
    seconds: f32,
}

impl Pointer {
    fn position(&self) -> Pos2 {
        let t = (self.started.elapsed().as_secs_f32() / 0.18).min(1.);
        self.from.lerp(self.to, t * t * (3. - 2. * t))
    }
}

fn page_point(page: Rect, p: Pos2) -> Pos2 {
    let scale = (page.width() / 1000.).min(page.height() / 700.);
    page.center() + (p - pos2(500., 350.)) * scale
}

impl TutorView {
    pub fn reset(&mut self) {
        self.zoom = None;
        self.pointer = None;
    }
    pub fn zoomed(&self) -> bool {
        self.zoom.is_some()
    }
    pub fn receive(&mut self, requests: Vec<Request>, offset: &mut f32) {
        for request in requests {
            if request.page != offset.round() as usize {
                continue;
            }
            match request.command {
                Command::Reset => self.zoom = None,
                Command::Hide => self.pointer = None,
                Command::Zoom { region, factor } => {
                    *offset = request.page as f32;
                    self.zoom = Some((region, factor));
                    self.pointer = None;
                }
                Command::Point {
                    at: [x, y],
                    color,
                    seconds,
                } => {
                    *offset = request.page as f32;
                    let to = pos2(x, y);
                    let from = self.pointer.as_ref().map_or(to, Pointer::position);
                    self.pointer = Some(Pointer {
                        from,
                        to,
                        color: crate::overlay::ink(&color),
                        seconds,
                        started: Instant::now(),
                    });
                }
            }
        }
    }

    pub fn transform(&mut self, rect: Rect) -> TSTransform {
        let Some(([x, y, w, h], factor)) = self.zoom else {
            return TSTransform::IDENTITY;
        };
        let unit = (rect.width() / 1000.).min(rect.height() / 700.);
        let fit = if w == 0. || h == 0. {
            2.5
        } else {
            (0.86 * rect.width() / (unit * w)).min(0.86 * rect.height() / (unit * h))
        };
        let scale = factor.unwrap_or(fit).clamp(1., 8.);
        let focus = page_point(rect, pos2(x + w / 2., y + h / 2.));
        // Never expose the gap beyond the edge of the page.
        let min = rect.min + rect.size() / (2. * scale);
        let max = rect.max - rect.size() / (2. * scale);
        if scale <= 1. {
            return TSTransform::IDENTITY;
        }
        let center = Rect::from_min_max(min, max).clamp(focus);
        let camera = TSTransform::new(rect.center().to_vec2() - center.to_vec2() * scale, scale);
        if self
            .pointer
            .as_ref()
            .is_some_and(|p| !rect.contains(camera * page_point(rect, p.to)))
        {
            self.zoom = None;
            return TSTransform::IDENTITY;
        }
        camera
    }

    pub fn paint(&mut self, p: &Painter, page: Rect, transform: TSTransform) {
        let Some(pointer) = &self.pointer else { return };
        let elapsed = pointer.started.elapsed().as_secs_f32();
        if elapsed >= pointer.seconds {
            self.pointer = None;
            return;
        }
        let pos = transform * page_point(page, pointer.position());
        let opacity = ((pointer.seconds - elapsed) / 0.25).min(1.);
        let color = pointer.color.linear_multiply(opacity);
        let pulse = (elapsed * 5.).sin();
        p.circle_filled(pos, 17. + pulse * 2., color.linear_multiply(0.12));
        p.circle_stroke(pos, 11. + pulse * 2., Stroke::new(2., color));
        p.circle_filled(pos, 4.5, Color32::WHITE.linear_multiply(opacity));
        p.circle_filled(pos, 3., color);
        p.ctx().request_repaint_after(Duration::from_millis(16));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zoom_keeps_ink_and_pointer_aligned() {
        let page = Rect::from_min_size(pos2(7., 125.), eframe::egui::vec2(1400., 700.));
        let mut view = TutorView::default();
        let mut offset = 2.;
        view.receive(
            vec![Request {
                page: 2,
                expires: i64::MAX,
                command: Command::Zoom {
                    region: [300., 200., 100., 100.],
                    factor: Some(2.),
                },
            }],
            &mut offset,
        );
        let t = view.transform(page);
        let focus = page_point(page, pos2(350., 250.));
        assert_eq!(t * focus, page.center());
        assert_eq!(t.inverse() * page.center(), focus);
        assert!(page.contains_rect(t.inverse().mul_rect(page)));
        view.reset();
        assert_eq!(view.transform(page), TSTransform::IDENTITY);
    }
}
