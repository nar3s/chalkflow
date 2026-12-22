use serde::Deserialize;
fn default_scale() -> f32 {
    1.
}
type Point = [f32; 2];
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Shape {
    Line {
        from: Point,
        to: Point,
    },
    Arrow {
        from: Point,
        to: Point,
    },
    Circle {
        center: Point,
        radius: f32,
    },
    Path {
        points: Vec<Point>,
    },
    Label {
        at: Point,
        text: String,
        #[serde(default = "default_scale")]
        font_scale: f32,
    },
}
pub const COLORS: [&str; 7] = ["teal", "blue", "red", "orange", "purple", "green", "black"];
pub fn rgb(name: &str) -> [u8; 3] {
    match name {
        "blue" => [30, 86, 203],
        "red" => [207, 38, 59],
        "orange" => [208, 90, 8],
        "purple" => [130, 54, 184],
        "green" => [36, 128, 56],
        "black" => [30, 32, 40],
        _ => [0, 106, 99],
    }
}
#[derive(Deserialize)]
pub struct TextStep {
    pub text: String,
    pub color: String,
}
pub struct Diagram {
    pub shapes: Vec<(Shape, Option<String>, Option<f32>)>,
    pub fade_ms: f32,
    pub page: Option<usize>,
}
impl Diagram {
    pub fn parse(raw: &str) -> Option<Self> {
        Self::validate(serde_json::from_str(raw).ok()?).ok()
    }
    pub fn validate(mut data: serde_json::Value) -> Result<Self, String> {
        let page = data
            .get("page")
            .map(|v| {
                v.as_u64()
                    .filter(|n| (1..=100000).contains(n))
                    .map(|n| n as usize - 1)
                    .ok_or("page must be 1 to 100000")
            })
            .transpose()?;
        let mut d = Self {
            shapes: vec![],
            fade_ms: 450.,
            page,
        };
        for (i, item) in data
            .get_mut("shapes")
            .and_then(|v| v.as_array_mut())
            .ok_or("Expected shapes array")?
            .iter_mut()
            .enumerate()
        {
            let fields = item.as_object_mut().ok_or("Expected a shape object")?;
            let color = fields
                .remove("color")
                .map(|v| {
                    v.as_str()
                        .filter(|c| COLORS.contains(c))
                        .map(str::to_owned)
                        .ok_or_else(|| {
                            format!("Shape {}: unsupported color. Use {:?}", i + 1, COLORS)
                        })
                })
                .transpose()?;
            let width = fields
                .remove("stroke")
                .or_else(|| fields.remove("stroke_width"))
                .map(|v| {
                    v.as_f64()
                        .filter(|w| (0.5..=32.).contains(w))
                        .map(|n| n as f32)
                        .ok_or_else(|| {
                            format!("Shape {}: stroke must be a number from 0.5 to 32", i + 1)
                        })
                })
                .transpose()?;
            d.shapes.push((
                serde_json::from_value(item.take()).map_err(|e| format!("Shape {}: {e}", i + 1))?,
                color,
                width,
            ));
        }
        if let Some(v) = data.get("fade_ms") {
            d.fade_ms = v
                .as_u64()
                .filter(|n| *n <= 60000)
                .ok_or("fade_ms must be 0 to 60000 milliseconds")? as f32;
        }
        let valid = |p: &Point| (0.0..=1000.).contains(&p[0]) && (0.0..=700.).contains(&p[1]);
        if d.shapes.is_empty() || d.shapes.len() > 200 {
            return Err("Use 1 to 200 shapes".into());
        }
        for (i, (shape, _, _)) in d.shapes.iter().enumerate() {
            let ok = match shape {
                Shape::Line { from, to } | Shape::Arrow { from, to } => {
                    valid(from) && valid(to) && from != to
                }
                Shape::Circle { center, radius } => {
                    valid(center) && *radius > 0. && *radius <= 350.
                }
                Shape::Path { points } => {
                    (2..=1000).contains(&points.len()) && points.iter().all(valid)
                }
                Shape::Label {
                    at,
                    text,
                    font_scale,
                } => valid(at) && text.len() <= 300 && (0.05..=20.).contains(font_scale),
            };
            if !ok {
                return Err(format!("Shape {}: check x 0..1000, y 0..700, nonzero lengths, radius 0..350, paths 2..1000 points and labels up to 300 bytes",i+1));
            }
        }
        Ok(d)
    }
}
pub const EXAMPLE: &str = r#"{"shapes":[{"kind":"path","points":[[220,180],[220,480],[620,480],[220,180]]},{"kind":"path","points":[[220,450],[250,450],[250,480]]},{"kind":"label","at":[180,330],"text":"3"},{"kind":"label","at":[420,520],"text":"4"},{"kind":"label","at":[460,310],"text":"5"},{"kind":"arrow","from":[690,220],"to":[500,370]},{"kind":"label","at":[700,180],"text":"Hypotenuse"},{"kind":"label","at":[450,610],"text":"3² + 4² = 5²"}]}"#;
