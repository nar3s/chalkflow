//! Transient tutor view commands and read-only placement queries.
//! Coordinates use the same 1000 x 700 page as draw_diagram.
use crate::repository::Repository;
pub use crate::repository::{init_guidance as init, take_views as take};
use crate::{
    artwork::Result,
    diagram::{Diagram, Shape},
    movement::Bounds,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
    Point {
        at: [f32; 2],
        color: String,
        seconds: f32,
    },
    Zoom {
        region: [f32; 4],
        factor: Option<f32>,
    },
    Reset,
    Hide,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub page: usize,
    pub command: Command,
    pub expires: i64,
}

fn target(db: &Connection, page: usize, args: &Value) -> Result<[f32; 4]> {
    let region = match (args.get("name"), args.get("point"), args.get("region")) {
        (Some(Value::String(name)), None, None) => Repository(db).visible_bounds(page, name)?,
        (None, Some(p), None) => {
            let [x, y]: [f32; 2] = serde_json::from_value(p.clone())?;
            [x, y, 0., 0.]
        }
        (None, None, Some(r)) => {
            let rect: [f32; 4] = serde_json::from_value(r.clone())?;
            if rect[2] <= 0. || rect[3] <= 0. {
                return Err("Use a positive width and height".into());
            }
            rect
        }
        _ => return Err("Choose exactly one name, point or region".into()),
    };
    let [x, y, w, h] = region;
    if !(x >= 0. && y >= 0. && x + w <= 1000. && y + h <= 700.) {
        return Err("Target outside 1000 by 700 page".into());
    }
    Ok(region)
}

fn number(args: &Value, key: &str, default: f32, min: f32, max: f32) -> Result<f32> {
    let Some(value) = args.get(key) else {
        return Ok(default);
    };
    value
        .as_f64()
        .map(|n| n as f32)
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| format!("{key} must be between {min} and {max}").into())
}

pub fn handle(
    db: &Connection,
    session: &str,
    current: usize,
    tool: &str,
    args: &Value,
    state: &Value,
) -> Result<Value> {
    let page = match args.get("page") {
        None => current,
        Some(n) => {
            n.as_u64()
                .filter(|p| (1..=100000).contains(p))
                .ok_or("Invalid page")? as usize
                - 1
        }
    };
    if tool == "find_space" {
        return find_space(db, page, args, state);
    }
    if page != current {
        return Err("Use go_to_page before pointing or zooming on a different page".into());
    }
    let command = match tool {
        "point_at" if args["clear"] == true => Command::Hide,
        "zoom_to" if args["reset"] == true => Command::Reset,
        "point_at" => {
            let [x, y, w, h] = target(db, page, args)?;
            let color = args["color"].as_str().unwrap_or("red");
            if !crate::diagram::COLORS.contains(&color) {
                return Err("Unknown pointer color".into());
            }
            Command::Point {
                at: [x + w / 2., y + h / 2.],
                color: color.into(),
                seconds: number(args, "seconds", 4., 0.5, 60.)?,
            }
        }
        "zoom_to" => Command::Zoom {
            region: target(db, page, args)?,
            factor: args
                .get("factor")
                .map(|_| number(args, "factor", 2., 1., 8.))
                .transpose()?,
        },
        _ => return Err("Unknown view tool".into()),
    };
    let request = Request {
        page,
        command,
        expires: crate::now_ms() + 5000,
    };
    Repository(db).queue_view(tool, session, &request)?;
    Ok(json!({"state":"queued","page":page+1,"view":request.command}))
}

// 5-unit cells let us scan every candidate with a rolling count of occupied
// columns. Work is bounded by the grid size, independent of the requested area.
const COLS: usize = 200;
const ROWS: usize = 140;
#[derive(Default)]
struct Space {
    cells: Vec<bool>,
    padding: f32,
}

impl Space {
    fn mark(&mut self, [x, y, w, h]: [f32; 4], margin: f32) {
        let pad = self.padding + margin;
        let left = ((x - pad) / 5.).floor().max(0.) as usize;
        let top = ((y - pad) / 5.).floor().max(0.) as usize;
        let right = (((x + w + pad) / 5.).floor() as usize)
            .saturating_add(1)
            .min(COLS);
        let bottom = (((y + h + pad) / 5.).floor() as usize)
            .saturating_add(1)
            .min(ROWS);
        if left >= right || top >= bottom || x + w + pad < 0. || y + h + pad < 0. {
            return;
        }
        for row in top..bottom {
            self.cells[row * COLS + left..row * COLS + right].fill(true);
        }
    }

    fn locate(&self, width: usize, height: usize) -> Option<[usize; 2]> {
        let mut heights = [0; COLS];
        for row in 0..ROWS {
            let mut run = 0;
            for (col, h) in heights.iter_mut().enumerate() {
                *h = if self.cells[row * COLS + col] {
                    0
                } else {
                    *h + 1
                };
                run = if *h >= height { run + 1 } else { 0 };
                if run >= width {
                    return Some([(col + 1 - width) * 5, (row + 1 - height) * 5]);
                }
            }
        }
        None
    }
}

fn find_space(db: &Connection, page: usize, args: &Value, state: &Value) -> Result<Value> {
    let width = number(args, "width", 300., 1., 1000.)?;
    let height = number(args, "height", 180., 1., 700.)?;
    let mut space = Space {
        cells: vec![false; ROWS * COLS],
        padding: number(args, "padding", 12., 0., 100.)?,
    };
    let (w, h, bottom) = Repository(db).layout()?;
    let unit = (w / 1000.).min(h / 700.);
    for bounds in Repository(db).page_bounds(page)? {
        space.mark(bounds, 0.);
    }
    let mut lines = 0.;
    for raw in crate::pages(&crate::steps(db)?)
        .get(page)
        .into_iter()
        .flatten()
    {
        if let Some(diagram) = Diagram::parse(raw) {
            for (shape, _, stroke) in diagram.shapes {
                let mut rect = Bounds::shape(&shape).array().map(|v| v as f32);
                let mut margin = stroke.unwrap_or(2.4) / unit;
                match shape {
                    Shape::Label {
                        at,
                        text,
                        font_scale,
                    } => {
                        let size = 26. * font_scale / unit;
                        let length = text.chars().count() as f32 * size;
                        rect = [at[0] - length / 2., at[1] - size / 2., length, size];
                    }
                    Shape::Arrow { .. } => margin += 22.,
                    _ => {}
                }
                space.mark(rect, margin);
            }
        } else {
            let text = serde_json::from_str::<crate::diagram::TextStep>(raw)
                .map_or_else(|_| raw.clone(), |s| s.text);
            lines += text
                .split('\n')
                .map(|line| ((line.chars().count() + 5) as f32 * 16. / (w - 32.).max(1.)).ceil())
                .sum::<f32>();
        }
    }
    if lines > 0. {
        let band = (24. + lines * 33.) / unit;
        space.mark([0., if bottom { 700. - band } else { 0. }, 1000., band], 0.);
    }
    // Ink is normalized across the entire viewport. Tutor artwork is centered
    // within it, preserving the aspect ratio even in a narrow window.
    if let Some(strokes) = state["ink"].as_array() {
        for stroke in strokes {
            let mut prev = None;
            for point in stroke.as_array().into_iter().flatten() {
                let [u, v]: [f32; 2] = serde_json::from_value(point.clone())?;
                let x = 500. + (u - 0.5) * w / unit;
                let y = 350. + (v - page as f32 - 0.5) * h / unit;
                let (a, b) = prev.unwrap_or((x, y));
                space.mark(
                    [x.min(a), y.min(b), (x - a).abs(), (y - b).abs()],
                    2. / unit,
                );
                prev = Some((x, y));
            }
        }
    }
    let pos = space.locate((width / 5.).ceil() as usize, (height / 5.).ceil() as usize);
    Ok(
        json!({"page":page+1,"found":pos.is_some(),"bounds":pos.map(|[x,y]|[x as f32,y as f32,width,height])}),
    )
}
