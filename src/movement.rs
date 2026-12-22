//! Group transforms in page coordinates. All edits commit or roll back together.
use crate::{
    artwork::Result,
    diagram::{Diagram, Shape},
    edits::Editor,
    indexed_pages,
    sync::nonce,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Bounds {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Bounds {
    fn overlaps(self, other: Self) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }
    fn rect([x, y, w, h]: [f64; 4]) -> Self {
        Self {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }
    fn point([x, y]: [f32; 2]) -> Self {
        Self::rect([x.into(), y.into(), 0., 0.])
    }
    fn union(self, b: Self) -> Self {
        Self {
            left: self.left.min(b.left),
            top: self.top.min(b.top),
            right: self.right.max(b.right),
            bottom: self.bottom.max(b.bottom),
        }
    }
    fn contains(self, b: Self) -> bool {
        self.left <= b.left && self.top <= b.top && self.right >= b.right && self.bottom >= b.bottom
    }
    pub(crate) fn shape(shape: &Shape) -> Self {
        match shape {
            Shape::Line { from, to } | Shape::Arrow { from, to } => {
                Self::point(*from).union(Self::point(*to))
            }
            Shape::Label { at, .. } => Self::point(*at),
            Shape::Circle {
                center: [x, y],
                radius,
            } => {
                let r = f64::from(*radius);
                Self::rect([f64::from(*x) - r, f64::from(*y) - r, 2. * r, 2. * r])
            }
            Shape::Path { points } => points
                .iter()
                .copied()
                .map(Self::point)
                .reduce(Self::union)
                .expect("Validated path has at least two points"),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Drawing {
    id: i64,
    original: String,
    indices: Vec<usize>,
}

#[derive(Serialize, Deserialize)]
struct Selection {
    page: usize,
    bounds: Bounds,
    names: Vec<String>,
    versions: Vec<i64>,
    drawings: Vec<Drawing>,
    // Populated only when copying. A selection holds no image bytes.
    copies: Vec<String>,
}

fn page_number(args: &Value, current: usize) -> Result<usize> {
    match args.get("page") {
        None => Ok(current + 1),
        Some(p) => p
            .as_u64()
            .filter(|v| (1..=100000).contains(v))
            .map(|v| v as usize)
            .ok_or("Invalid page".into()),
    }
}

fn drawing_body(raw: &str) -> Result<Value> {
    let row: Value = serde_json::from_str(raw)?;
    Ok(if row.get("fixed_page").is_some() {
        serde_json::from_str(row["body"].as_str().ok_or("Invalid drawing wrapper")?)?
    } else {
        row
    })
}

impl Selection {
    // Bounds are deliberately conservative. A preview may flag empty space
    // inside a triangle, but never exposes a staged solution.
    fn overlaps(&self, db: &Connection, page: usize, target: Bounds, paste: bool) -> Result<Value> {
        let mut names = Vec::new();
        for piece in crate::pieces::list(db)? {
            if piece["page"] != page || piece["hidden"] != false {
                continue;
            }
            let name = piece["name"].as_str().ok_or("Missing artwork name")?;
            if !paste && self.names.iter().any(|n| n == name) {
                continue;
            }
            if target.overlaps(Bounds::rect(serde_json::from_value(
                piece["bounds"].clone(),
            )?)) {
                names.push(name.to_owned());
            }
        }
        let mut shapes = 0;
        let mut query = db.prepare("SELECT id,body FROM steps ORDER BY id")?;
        let (ids, rows): (Vec<_>, Vec<_>) = query
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .unzip();
        for (index, raw) in indexed_pages(&rows).get(page - 1).into_iter().flatten() {
            let Some(diagram) = Diagram::parse(raw) else {
                continue;
            };
            let selected = self.drawings.iter().find(|d| d.id == ids[*index]);
            for (i, (shape, _, _)) in diagram.shapes.iter().enumerate() {
                if !paste && selected.is_some_and(|d| d.indices.contains(&i)) {
                    continue;
                }
                if target.overlaps(Bounds::shape(shape)) {
                    shapes += 1;
                }
            }
        }
        Ok(json!({"names":names,"diagram_shapes":shapes}))
    }

    fn select(db: &Connection, args: &Value, current: usize) -> Result<Self> {
        let page = page_number(args, current)?;
        let mut wanted = HashSet::new();
        let region = match (args.get("names"), args.get("region")) {
            (Some(Value::Array(names)), None) if (1..=100).contains(&names.len()) => {
                for n in names {
                    if !wanted.insert(n.as_str().ok_or("Expected a name")?) {
                        return Err("Duplicate piece name".into());
                    }
                }
                None
            }
            (None, Some(region)) => {
                let rect: [f64; 4] = serde_json::from_value(region.clone())?;
                let b = Bounds::rect(rect);
                if rect[2] <= 0.
                    || rect[3] <= 0.
                    || !Bounds::rect([0., 0., 1000., 700.]).contains(b)
                {
                    return Err("Invalid selection region".into());
                }
                Some(b)
            }
            _ => return Err("Select names or one region".into()),
        };
        let mut bounds = vec![];
        let mut names = vec![];
        let mut versions = vec![];
        let mut drawings = vec![];
        let mut query=db.prepare("SELECT name,version,json_extract(body,'$.bounds') FROM pieces JOIN piece_versions USING(name) WHERE page=?1 AND hidden=0 ORDER BY pieces.rowid")?;
        let mut rows = query.query([page - 1])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            let b = Bounds::rect(serde_json::from_str(&row.get::<_, String>(2)?)?);
            if wanted.remove(name.as_str()) || region.is_some_and(|area| area.contains(b)) {
                names.push(name);
                versions.push(row.get(1)?);
                bounds.push(b);
            }
        }
        if !wanted.is_empty() {
            return Err("Missing, hidden or off-page item".into());
        }
        if let Some(region) = region {
            let mut stmt = db.prepare("SELECT id,body FROM steps ORDER BY id")?;
            let (ids, steps): (Vec<i64>, Vec<String>) = stmt
                .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .unzip();
            for (index, raw) in indexed_pages(&steps).get(page - 1).into_iter().flatten() {
                let Some(diagram) = Diagram::parse(raw) else {
                    continue;
                };
                let mut indices = vec![];
                for (i, (shape, _, _)) in diagram.shapes.iter().enumerate() {
                    let b = Bounds::shape(shape);
                    if region.contains(b) {
                        indices.push(i);
                        bounds.push(b);
                    }
                }
                if !indices.is_empty() {
                    drawings.push(Drawing {
                        id: ids[*index],
                        original: steps[*index].clone(),
                        indices,
                    });
                }
            }
        }
        let bounds = bounds
            .into_iter()
            .reduce(Bounds::union)
            .ok_or("No visible items selected")?;
        Ok(Self {
            page,
            bounds,
            names,
            versions,
            drawings,
            copies: vec![],
        })
    }

    fn verify(&self, db: &Connection) -> Result<()> {
        for (name, version) in self.names.iter().zip(&self.versions) {
            let valid:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM piece_versions WHERE name=?1 AND version=?2 AND hidden=0 AND page=?3)",params![name,version,self.page-1],|r|r.get(0))?;
            if !valid {
                return Err("Selection changed. Select again.".into());
            }
        }
        for d in &self.drawings {
            if !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM steps WHERE id=?1 AND body=?2)",
                params![d.id, d.original],
                |r| r.get::<_, bool>(0),
            )? {
                return Err("Drawing changed. Select again.".into());
            }
        }
        Ok(())
    }

    fn report(&self) -> Value {
        let b = self.bounds;
        let shapes = self.drawings.iter().map(|d| d.indices.len()).sum::<usize>();
        json!({"page":self.page,"names":self.names,"versions":self.versions.iter().map(i64::to_string).collect::<Vec<_>>(),
            "diagram_shapes":shapes,"count":self.names.len()+shapes,"bounds":b.array(),
            "allowed_dx_before_move":[-b.left,1000.-b.right],"allowed_dy_before_move":[-b.top,700.-b.bottom]})
    }

    fn store(&self, e: &Editor, kind: &str) -> Result<String> {
        let token = nonce();
        let body = serde_json::to_string(self)?;
        if body.len() > 32 * 1024 * 1024 {
            return Err("Block exceeds 32 MiB. Select fewer items.".into());
        }
        e.db.execute(
            "INSERT INTO tutor_blocks VALUES(?1,?2,?3,?4,?5)",
            params![token, e.session, e.owner, kind, body],
        )?;
        e.db.execute(
            "DELETE FROM tutor_blocks WHERE rowid IN (
            SELECT rowid FROM (SELECT rowid,row_number() OVER (ORDER BY rowid DESC) AS n,
            sum(length(CAST(body AS BLOB))) OVER (ORDER BY rowid DESC) AS bytes FROM tutor_blocks)
            WHERE n>64 OR bytes>67108864)",
            [],
        )?;
        Ok(token)
    }

    fn load(e: &Editor, args: &Value, kind: &str) -> Result<Self> {
        let token = args[kind].as_str().ok_or("Missing block ID")?;
        let body:String=e.db.query_row("SELECT body FROM tutor_blocks WHERE token=?1 AND session=?2 AND owner=?3 AND kind=?4",
            params![token,e.session,e.owner,kind],|r|r.get(0)).optional()?.ok_or("Unknown or expired block ID")?;
        let result: Self = serde_json::from_str(&body)?;
        if kind == "selection_id" {
            result.verify(e.db)?;
        }
        Ok(result)
    }
}

impl Bounds {
    pub(crate) fn array(self) -> [f64; 4] {
        [
            self.left,
            self.top,
            self.right - self.left,
            self.bottom - self.top,
        ]
    }
}

struct Transform {
    scale: f64,
    offset: [f64; 2],
}

impl Transform {
    fn point(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        [
            x * self.scale + self.offset[0],
            y * self.scale + self.offset[1],
        ]
    }
    fn rect(&self, b: Bounds) -> Bounds {
        let [x, y] = self.point([b.left, b.top]);
        let [right, bottom] = self.point([b.right, b.bottom]);
        Bounds {
            left: x,
            top: y,
            right,
            bottom,
        }
    }
    fn shape(&self, item: &mut Value) -> Result<()> {
        let shift = |p: &mut Value| -> Result<()> {
            *p = json!(self.point(serde_json::from_value(p.take())?));
            Ok(())
        };
        for key in ["from", "to", "at", "center"] {
            if let Some(p) = item.get_mut(key) {
                shift(p)?;
            }
        }
        if let Some(points) = item.get_mut("points").and_then(Value::as_array_mut) {
            for point in points {
                shift(point)?;
            }
        }
        if self.scale != 1. {
            if let Some(r) = item["radius"].as_f64() {
                item["radius"] = json!(r * self.scale);
            }
            if item["kind"] == "label" {
                item["font_scale"] = json!(item["font_scale"].as_f64().unwrap_or(1.) * self.scale);
            } else {
                let width = item["stroke"]
                    .as_f64()
                    .or_else(|| item["stroke_width"].as_f64())
                    .unwrap_or(2.4);
                item.as_object_mut()
                    .ok_or("Invalid shape")?
                    .remove("stroke_width");
                item["stroke"] = json!((width * self.scale).clamp(0.5, 32.));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Options {
    scale: Option<f64>,
    anchor: Option<String>,
    dx: f64,
    dy: f64,
    position: Option<[f64; 2]>,
    preview: bool,
}

fn apply(
    e: &mut Editor,
    mut block: Selection,
    args: &Value,
    page: usize,
    paste: bool,
) -> Result<Value> {
    let opts: Options = serde_json::from_value(args.clone())?;
    let scale = opts.scale.unwrap_or(1.);
    if !scale.is_finite() || scale <= 0. {
        return Err("Scale must be positive".into());
    }
    let b = block.bounds;
    let (ax, ay) = match opts.anchor.as_deref().unwrap_or("center") {
        "center" => ((b.left + b.right) / 2., (b.top + b.bottom) / 2.),
        "top_left" => (b.left, b.top),
        "top_right" => (b.right, b.top),
        "bottom_left" => (b.left, b.bottom),
        "bottom_right" => (b.right, b.bottom),
        _ => return Err("Unknown anchor".into()),
    };
    let delta = if paste && page == block.page { 20. } else { 0. };
    let [dx, dy] = if paste {
        let [x, y] = opts.position.unwrap_or([b.left + delta, b.top + delta]);
        [x - b.left, y - b.top]
    } else {
        [opts.dx, opts.dy]
    };
    let transform = Transform {
        scale,
        offset: [ax * (1. - scale) + dx, ay * (1. - scale) + dy],
    };
    let target = transform.rect(b);
    if !Bounds::rect([0., 0., 1000., 700.]).contains(target) {
        return Err(format!("Outside page. Fit {:?} inside 1000 by 700", target.array()).into());
    }
    let mut report = block.report();
    report["preview"] = json!(opts.preview);
    report["proposed_bounds"] = json!(target.array());
    if opts.preview {
        report["page"] = json!(page);
        report["possible_overlaps"] = block.overlaps(e.db, page, target, paste)?;
        report["applied"] = json!([0., 0.]);
        return Ok(report);
    }
    if !paste && scale == 1. && dx == 0. && dy == 0. {
        return Err("Provide a shift or scale".into());
    }
    for (i, name) in block.names.iter_mut().enumerate() {
        let raw = if paste {
            std::mem::take(&mut block.copies[i])
        } else {
            e.db.query_row("SELECT body FROM pieces WHERE name=?1", [&*name], |r| {
                r.get(0)
            })?
        };
        let mut value: Value = serde_json::from_str(&raw)?;
        let mut rect: [f64; 4] = serde_json::from_value(value["bounds"].clone())?;
        [rect[0], rect[1]] = transform.point([rect[0], rect[1]]);
        rect[2] *= scale;
        rect[3] *= scale;
        if rect[2] < 0.1 || rect[3] < 0.1 {
            return Err("Artwork would be too small".into());
        }
        value["bounds"][0] = json!(rect[0]);
        value["bounds"][1] = json!(rect[1]);
        if scale != 1. {
            value["bounds"] = json!(rect);
        }
        if paste {
            *name = format!("copy-{}", nonce());
            value["name"] = json!(name);
            value["page"] = json!(page - 1);
        }
        value["hidden"] = json!(false);
        value["action"] = json!("committed");
        e.piece(name, &value.to_string())?;
        block.versions[i] = e.db.query_row(
            "SELECT version FROM piece_versions WHERE name=?1",
            [&*name],
            |r| r.get(0),
        )?;
    }
    block.copies.clear();
    for d in &mut block.drawings {
        let mut body = drawing_body(&d.original)?;
        if paste {
            body["shapes"] = Value::Array(
                d.indices
                    .iter()
                    .map(|i| body["shapes"][*i].clone())
                    .collect(),
            );
            body["page"] = json!(page);
            d.indices = (0..d.indices.len()).collect();
        }
        for i in &d.indices {
            transform.shape(&mut body["shapes"][*i])?;
        }
        Diagram::validate(body.clone())?;
        let mut row: Value = serde_json::from_str(&d.original)?;
        d.original = if !paste && row.get("fixed_page").is_some() {
            row["body"] = Value::String(body.to_string());
            row.to_string()
        } else {
            body.to_string()
        };
        d.id = e.step((!paste).then_some(d.id), &d.original)?;
    }
    block.page = page;
    block.bounds = target;
    let result = block.report();
    for key in ["page", "names", "bounds", "versions"] {
        report[key] = result[key].clone();
    }
    report["applied"] = json!([dx, dy]);
    report["selection_id"] = json!(block.store(e, "selection_id")?);
    Ok(report)
}

pub fn edit(e: &mut Editor, tool: &str, args: &Value, current: usize) -> Result<Value> {
    match tool {
        "stage_selection" => {
            let block = Selection::load(e, args, "selection_id")?;
            let page = page_number(args, current)?;
            if !block.drawings.is_empty() {
                return Err("Stage named artwork only".into());
            }
            let mut names = vec![];
            for source in block.names {
                let name = format!("live-{page}-{source}");
                if name.len() > 120
                    || e.db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM pieces WHERE name=?1)",
                        [&name],
                        |r| r.get::<_, bool>(0),
                    )?
                {
                    return Err("Choose a fresh page and shorter source names".into());
                }
                let body: String = e.db.query_row(
                    "SELECT json_set(body,'$.name',?1,'$.page',?2,'$.hidden',json('true'))
                     FROM pieces WHERE name=?3",
                    params![name, page - 1, source],
                    |r| r.get(0),
                )?;
                e.piece(&name, &body)?;
                names.push(name);
            }
            Ok(json!({"page":page,"names":names}))
        }
        "move_items" | "transform_selection" => {
            let block = if tool == "transform_selection" {
                Selection::load(e, args, "selection_id")?
            } else {
                Selection::select(e.db, args, current)?
            };
            let page = block.page;
            apply(e, block, args, page, false)
        }
        "select_items" => {
            let block = Selection::select(e.db, args, current)?;
            let mut report = block.report();
            report["selection_id"] = json!(block.store(e, "selection_id")?);
            Ok(report)
        }
        "copy_selection" => {
            let mut block = Selection::load(e, args, "selection_id")?;
            for name in &block.names {
                block.copies.push(e.db.query_row(
                    "SELECT body FROM pieces WHERE name=?1",
                    [name],
                    |r| r.get(0),
                )?);
            }
            Ok(json!({"copy_id":block.store(e,"copy_id")?,"page":block.page}))
        }
        "paste_selection" => apply(
            e,
            Selection::load(e, args, "copy_id")?,
            args,
            page_number(args, current)?,
            true,
        ),
        _ => Err("Unknown editing tool".into()),
    }
}

pub fn move_items(tx: &Transaction, args: &Value, current: usize) -> Result<Value> {
    let mut editor = Editor::new(tx, "local", "local");
    let report = edit(&mut editor, "move_items", args, current)?;
    editor.finish()?;
    Ok(report)
}
