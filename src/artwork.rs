//! Render local artwork once. The board and the PDF use the same pixels.
use base64::{engine::general_purpose::STANDARD, Engine};
use resvg::{tiny_skia, usvg};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    process::{Command, Stdio},
    sync::OnceLock,
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub type Point = [f32; 2];

#[derive(Serialize, Deserialize, Clone)]
pub struct Artwork {
    pub png: String,
    pub paths: Vec<Vec<Point>>,
    pub svg: Option<String>,
    pub aspect: f32,
}

pub(crate) fn options() -> &'static usvg::Options<'static> {
    static OPTIONS: OnceLock<usvg::Options> = OnceLock::new();
    OPTIONS.get_or_init(|| {
        let mut opt = usvg::Options::default();
        opt.image_href_resolver.resolve_string = Box::new(|_, _| None);
        opt.image_href_resolver.resolve_data = Box::new(|_, _, _| None);
        opt.fontdb_mut().load_system_fonts();
        opt.fontdb_mut().set_sans_serif_family("Arial");
        opt
    })
}

// Follow actual SVG path order. Flatten curves in screen units, never connect
// separate subpaths with a spurious line across the board.
fn contours(group: &usvg::Group, size: usvg::Size, out: &mut Vec<Vec<Point>>) {
    use tiny_skia::PathSegment::*;
    for node in group.children() {
        let path = match node {
            usvg::Node::Path(p) => p,
            usvg::Node::Group(g) => {
                contours(g, size, out);
                continue;
            }
            usvg::Node::Text(t) => {
                contours(t.flattened(), size, out);
                continue;
            }
            _ => continue,
        };
        let map = |mut p: tiny_skia::Point| {
            path.abs_transform().map_point(&mut p);
            kurbo::Point::new((p.x / size.width()) as f64, (p.y / size.height()) as f64)
        };
        let mut curve = kurbo::BezPath::new();
        for segment in path.data().segments() {
            match segment {
                MoveTo(p) => curve.move_to(map(p)),
                LineTo(p) => curve.line_to(map(p)),
                QuadTo(a, b) => curve.quad_to(map(a), map(b)),
                CubicTo(a, b, c) => curve.curve_to(map(a), map(b), map(c)),
                Close => curve.close_path(),
            }
        }
        kurbo::flatten(curve, 0.001, |el| {
            use kurbo::PathEl::*;
            match el {
                MoveTo(p) => out.push(vec![[p.x as f32, p.y as f32]]),
                LineTo(p) => {
                    if let Some(s) = out.last_mut() {
                        s.push([p.x as f32, p.y as f32])
                    }
                }
                ClosePath => {
                    if let Some(s) = out.last_mut() {
                        s.push(s[0])
                    }
                }
                _ => {}
            }
        });
    }
}

pub fn svg(source: &str) -> Result<Artwork> {
    if source.len() > 512000 {
        return Err("SVG must be under 512 KB".into());
    }
    let doc = roxmltree::Document::parse(source)?;
    if doc.root_element().tag_name().name() != "svg" {
        return Err("Expected an SVG root".into());
    }
    for node in doc.descendants().filter(|n| n.is_element()) {
        if matches!(
            node.tag_name().name(),
            "script" | "foreignObject" | "image" | "filter" | "animate" | "set" | "a"
        ) || node.attributes().any(|a| {
            a.name().starts_with("on") || (a.name() == "href" && !a.value().starts_with('#'))
        }) {
            return Err("Use static SVG with local references. For photos use put_image.".into());
        }
    }
    let tree = usvg::Tree::from_str(source, options())?;
    if tree.root().children().is_empty() {
        return Err("SVG contains no renderable shapes".into());
    }
    let size = tree.size();
    let scale = 1400. / size.width().max(size.height());
    let mut pix = tiny_skia::Pixmap::new(
        (size.width() * scale).ceil() as u32,
        (size.height() * scale).ceil() as u32,
    )
    .ok_or("Invalid SVG size")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pix.as_mut(),
    );
    let mut paths = Vec::new();
    contours(tree.root(), size, &mut paths);
    paths.retain(|p| p.len() > 1);
    if paths.iter().map(Vec::len).sum::<usize>() > 100000 {
        return Err("Too many points for one piece".into());
    }
    Ok(Artwork {
        png: STANDARD.encode(pix.encode_png()?),
        paths,
        svg: Some(source.into()),
        aspect: size.width() / size.height(),
    })
}

pub fn photo(base64: &str) -> Result<Artwork> {
    if base64.len() > 12000000 {
        return Err("Use a PNG or JPEG under 9 MB".into());
    }
    let bytes = STANDARD.decode(base64)?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode()?.thumbnail(1600, 1600);
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png)?;
    Ok(Artwork {
        png: STANDARD.encode(buf.into_inner()),
        paths: vec![],
        svg: None,
        aspect: img.width() as f32 / img.height() as f32,
    })
}

pub fn math(tex: &str) -> Result<Artwork> {
    if tex.len() > 8000 {
        return Err("Use a shorter equation".into());
    }
    let mut child = Command::new("node")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/src/math.cjs"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("Missing math input")?
        .write_all(tex.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err("MathJax could not typeset this TeX. Check syntax and installation.".into());
    }
    svg(std::str::from_utf8(&out.stdout)?)
}
