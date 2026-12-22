use eframe::egui::*;
use proof_companion::diagram::Shape as Item;
use std::f32::consts::{FRAC_PI_2, TAU};

fn distance(points: &[Pos2]) -> f32 {
    points.windows(2).map(|w| w[0].distance(w[1])).sum()
}

pub(crate) fn partial(points: &mut Vec<Pos2>, fraction: f32) {
    if fraction >= 1. {
        return;
    }
    let mut left = distance(points) * fraction.max(0.);
    for i in 1..points.len() {
        let len = points[i - 1].distance(points[i]);
        if len > 0. && left <= len {
            points[i] = points[i - 1].lerp(points[i], left / len);
            points.truncate(i + 1);
            break;
        }
        left -= len;
    }
}

pub fn weight(item: &Item) -> f32 {
    let units = match item {
        Item::Line { from, to } | Item::Arrow { from, to } => {
            Pos2::from(*from).distance((*to).into())
        }
        Item::Circle { radius, .. } => radius * TAU,
        Item::Path { points } => points
            .windows(2)
            .map(|w| Pos2::from(w[0]).distance(w[1].into()))
            .sum(),
        Item::Label { text, .. } => text.chars().count() as f32 * 28.,
    };
    units.clamp(110., 2400.)
}

pub fn draw(p: &Painter, item: Item, pen: Stroke, origin: Pos2, scale: f32, t: f32) {
    let point = |[x, y]: [f32; 2]| origin + vec2(x, y) * scale;
    let t = t.clamp(0., 1.);
    // Ease the pen into and out of each stroke.
    let f = t * t * (3. - 2. * t);
    let tip = match item {
        Item::Label {
            at,
            text,
            font_scale,
        } => {
            let font = FontId::proportional((26. * scale).clamp(14., 24.) * font_scale);
            let galley = p.layout_no_wrap(text, font, pen.color);
            let bounds = Rect::from_center_size(point(at), galley.size());
            let x = bounds.left() + bounds.width() * f;
            let mut clip = p.clip_rect();
            if t < 1. {
                clip.max.x = clip.max.x.min(x);
            }
            p.with_clip_rect(clip).galley(bounds.min, galley, pen.color);
            pos2(x, bounds.center().y)
        }
        Item::Arrow { from, to } => {
            let a = point(from);
            let b = point(to);
            let tip = a.lerp(b, f);
            p.line_segment([a, tip], pen);
            if f > 0.86 {
                let v =
                    (a - b).normalized() * (a.distance(b) * 0.22).min(18.) * ((f - 0.86) / 0.14);
                for sign in [-1., 1.] {
                    p.line_segment([tip, tip + v + v.rot90() * sign * 0.48], pen);
                }
            }
            tip
        }
        shape => {
            let mut path = match shape {
                Item::Line { from, to } => vec![point(from), point(to)],
                Item::Path { points } => points.into_iter().map(point).collect(),
                Item::Circle { center, radius } => (0..=128)
                    .map(|i| {
                        let angle = TAU * i as f32 / 128. - FRAC_PI_2;
                        point(center) + Vec2::angled(angle) * radius * scale
                    })
                    .collect(),
                _ => unreachable!(),
            };
            partial(&mut path, f);
            let tip = *path.last().unwrap();
            p.add(Shape::line(path, pen));
            tip
        }
    };
    if t < 1. {
        p.circle_filled(tip, 5., pen.color);
        p.circle_stroke(tip, 6., Stroke::new(1.5, Color32::WHITE));
        p.line_segment(
            [tip + vec2(3., -4.), tip + vec2(13., -18.)],
            Stroke::new(4., pen.color),
        );
        p.ctx()
            .request_repaint_after(std::time::Duration::from_millis(16));
    }
}

#[test]
fn trace_uses_distance_across_corners() {
    let mut path = vec![pos2(0., 0.), pos2(0., 10.), pos2(90., 10.)];
    partial(&mut path, 0.5);
    assert_eq!(path.last(), Some(&pos2(40., 10.)));
    assert_eq!(distance(&path), 50.);
}
