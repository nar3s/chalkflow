//! Compose a stable, full-detail board image without capturing the desktop.
//! Animated objects use their completed geometry, even during a reveal.
use crate::{
    artwork::{options, Result},
    diagram::{rgb, Diagram, Shape, TextStep},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use resvg::{
    tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform},
    usvg,
};
use rusqlite::Connection;
use std::fmt::Write;

#[derive(Default)]
pub struct Layers {
    pub steps: Vec<String>,
    pictures: Vec<([f32; 4], String)>,
    highlights: Vec<String>,
}

impl Layers {
    pub fn load(db: &Connection, page: usize, steps: &[String]) -> Result<Self> {
        // Fetch only the pixels we need, not the path data or the original SVG.
        let mut stmt=db.prepare("SELECT json_extract(body,'$.bounds'), json_extract(body,'$.art.png')
            FROM pieces JOIN piece_versions USING(name) WHERE page=?1 AND hidden=0 ORDER BY pieces.rowid")?;
        let mut pictures = Vec::new();
        let mut rows = stmt.query([page])?;
        while let Some(row) = rows.next()? {
            pictures.push((
                serde_json::from_str(&row.get::<_, String>(0)?)?,
                row.get(1)?,
            ));
        }
        let mut flash = db.prepare("SELECT body FROM highlights WHERE page=?1 AND expires>?2")?;
        let highlights = flash
            .query_map(rusqlite::params![page, crate::now_ms()], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let steps = crate::pages(steps)
            .into_iter()
            .nth(page)
            .unwrap_or_default();
        Ok(Self {
            steps,
            pictures,
            highlights,
        })
    }

    pub fn render(&self, img: &mut Pixmap, view: Transform, default_color: &str) -> Result<()> {
        draw_steps(img, view, &self.steps, default_color)?;
        for ([x, y, w, h], data) in &self.pictures {
            let source = Pixmap::decode_png(&STANDARD.decode(data)?)?;
            let local = Transform::from_row(
                w / source.width() as f32,
                0.,
                0.,
                h / source.height() as f32,
                *x,
                *y,
            );
            let paint = PixmapPaint {
                quality: FilterQuality::Bilinear,
                ..Default::default()
            };
            img.draw_pixmap(0, 0, source.as_ref(), &paint, view.pre_concat(local), None);
        }
        Ok(())
    }

    pub fn render_highlights(&self, img: &mut Pixmap, view: Transform) -> Result<()> {
        draw_steps(img, view, &self.highlights, "teal")
    }
}

fn escape(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn color(name: &str) -> String {
    let [r, g, b] = rgb(name);
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn draw_steps(
    img: &mut Pixmap,
    view: Transform,
    steps: &[String],
    default_color: &str,
) -> Result<()> {
    if steps.is_empty() {
        return Ok(());
    }
    let mut svg = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="700" font-family="Arial" fill="none" stroke-linecap="round" stroke-linejoin="round">"#,
    );
    let mut lines = Vec::new();
    for raw in steps {
        let Some(diagram) = Diagram::parse(raw) else {
            lines.push(
                serde_json::from_str::<TextStep>(raw).unwrap_or_else(|_| TextStep {
                    text: raw.clone(),
                    color: default_color.into(),
                }),
            );
            continue;
        };
        for (item, tint, width) in diagram.shapes {
            let ink = color(tint.as_deref().unwrap_or(default_color));
            let width = width.unwrap_or(2.4);
            let style = format!(r#"stroke="{ink}" stroke-width="{width}""#);
            match item {
                Shape::Circle {
                    center: [x, y],
                    radius,
                } => write!(svg, r#"<circle cx="{x}" cy="{y}" r="{radius}" {style}/>"#)?,
                Shape::Line {
                    from: [x, y],
                    to: [a, b],
                }
                | Shape::Arrow {
                    from: [x, y],
                    to: [a, b],
                } => {
                    write!(svg, r#"<path d="M{x} {y} L{a} {b}" {style}/>"#)?;
                    if matches!(item, Shape::Arrow { .. }) {
                        let angle = (b - y).atan2(a - x).to_degrees();
                        let length = ((a - x).hypot(b - y) * 0.22).min(18.);
                        let wing = length * 0.48;
                        write!(
                            svg,
                            r#"<path transform="translate({a} {b}) rotate({angle})" d="M-{length} -{wing} L0 0 L-{length} {wing}" {style}/>"#
                        )?;
                    }
                }
                Shape::Path { points } => {
                    write!(svg, r#"<polyline {style} points=""#)?;
                    for [x, y] in points {
                        write!(svg, "{x},{y} ")?;
                    }
                    svg.push_str("\"/>");
                }
                Shape::Label {
                    at: [x, y],
                    text,
                    font_scale,
                } => write!(
                    svg,
                    r#"<text x="{x}" y="{}" text-anchor="middle" font-size="{}" fill="{ink}">{}</text>"#,
                    y + 8. * font_scale,
                    26. * font_scale,
                    escape(&text)
                )?,
            }
        }
    }
    let mut y = 32;
    for (i, line) in lines.iter().enumerate() {
        let text = format!("{}.  {}", i + 1, line.text);
        for row in text.lines() {
            for chunk in row.chars().collect::<Vec<_>>().chunks(84) {
                write!(
                    svg,
                    r#"<text x="16" y="{y}" font-size="19" fill="{}">{}</text>"#,
                    color(&line.color),
                    escape(&chunk.iter().collect::<String>())
                )?;
                y += 25;
            }
        }
    }
    svg.push_str("</svg>");
    let tree = usvg::Tree::from_str(&svg, options())?;
    resvg::render(&tree, view, &mut img.as_mut());
    Ok(())
}
