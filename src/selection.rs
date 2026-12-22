//! Board selection geometry, in screen pixels until a gesture finishes.
use eframe::egui::{vec2, Pos2, Rect};
use proof_companion::diagram::Shape;

#[derive(Default)]
pub struct Gesture {
    pub area: bool,
    pub path: Vec<Pos2>,
}

impl Gesture {
    pub fn update(&mut self, pos: Pos2) {
        if self.area && self.path.len() == 2 {
            self.path.pop();
        }
        if self.path.last() != Some(&pos) {
            self.path.push(pos);
        }
    }
    pub fn rectangles(&self) -> Vec<Rect> {
        let Some(&start) = self.path.first() else {
            return vec![];
        };
        if self.area {
            let r = Rect::from_two_pos(start, *self.path.last().unwrap());
            return if r.width() >= 2. && r.height() >= 2. {
                vec![r]
            } else {
                vec![]
            };
        }
        let mut rects = vec![Rect::from_center_size(start, vec2(22., 22.))];
        for pair in self.path.windows(2) {
            let n = (pair[0].distance(pair[1]) / 8.).ceil() as usize;
            for i in 1..=n {
                rects.push(Rect::from_center_size(
                    pair[0].lerp(pair[1], i as f32 / n as f32),
                    vec2(22., 22.),
                ));
            }
        }
        rects
    }
}

// Intersect the segment with both axis intervals. Return fractions along
// the segment so the outside portions keep their exact end points.
fn inside(a: Pos2, b: Pos2, r: Rect) -> Option<(f32, f32)> {
    let mut entry = 0_f32;
    let mut exit = 1_f32;
    for axis in 0..2 {
        let delta = b[axis] - a[axis];
        if delta == 0. {
            if a[axis] < r.min[axis] || a[axis] > r.max[axis] {
                return None;
            }
            continue;
        }
        let u = (r.min[axis] - a[axis]) / delta;
        let v = (r.max[axis] - a[axis]) / delta;
        entry = entry.max(u.min(v));
        exit = exit.min(u.max(v));
    }
    (entry <= exit).then_some((entry, exit))
}

pub fn touches(item: &Shape, board: Rect, area: Rect, width: f32) -> bool {
    let scale = (board.width() / 1000.).min(board.height() / 700.);
    let origin = board.center() - vec2(500., 350.) * scale;
    let point = |[x, y]: [f32; 2]| origin + vec2(x, y) * scale;
    let area = area.expand(width / 2.);
    match item {
        Shape::Line { from, to } | Shape::Arrow { from, to } => {
            inside(point(*from), point(*to), area).is_some()
        }
        Shape::Circle { center, radius } => {
            let c = point(*center);
            let radius = radius * scale;
            area.clamp(c).distance(c) <= radius
                && [area.min, area.max, area.left_bottom(), area.right_top()]
                    .iter()
                    .any(|p| p.distance(c) >= radius)
        }
        Shape::Path { points } => points
            .windows(2)
            .any(|s| inside(point(s[0]), point(s[1]), area).is_some()),
        Shape::Label {
            at,
            text,
            font_scale,
        } => {
            let size = (26. * scale).clamp(14., 24.) * font_scale;
            Rect::from_center_size(
                point(*at),
                vec2(text.chars().count() as f32 * size * 0.56, size),
            )
            .intersects(area)
        }
    }
}

pub fn cut(stroke: &[[f32; 2]], areas: &[Rect], whole_stroke: bool) -> Option<Vec<Vec<[f32; 2]>>> {
    let mut result = vec![];
    let mut run = vec![];
    let mut changed = false;
    for pair in stroke.windows(2) {
        let a = Pos2::from(pair[0]);
        let b = Pos2::from(pair[1]);
        let hit = areas.iter().find_map(|&r| inside(a, b, r));
        if let Some((start, end)) = hit {
            changed = true;
            if whole_stroke {
                return Some(vec![]);
            }
            if start > 0. {
                if run.is_empty() {
                    run.push(pair[0]);
                }
                run.push(a.lerp(b, start).into());
            }
            if run.len() > 1 {
                result.push(std::mem::take(&mut run));
            }
            run.clear();
            if end < 1. {
                run.push(a.lerp(b, end).into());
                run.push(pair[1]);
            }
        } else {
            if run.is_empty() {
                run.push(pair[0]);
            }
            run.push(pair[1]);
        }
    }
    if run.len() > 1 {
        result.push(run);
    }
    changed.then_some(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;
    #[test]
    fn area_cuts_the_middle_even_between_sparse_samples() {
        let area = Rect::from_min_max(pos2(0.25, 0.), pos2(0.75, 1.));
        let parts = cut(&[[0., 0.5], [1., 0.5]], &[area], false).unwrap();
        assert_eq!(
            parts,
            vec![vec![[0., 0.5], [0.25, 0.5]], vec![[0.75, 0.5], [1., 0.5]]]
        );
    }
}
