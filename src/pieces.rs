//! Each named object owns one stable rectangle in board coordinates.
use crate::artwork::{Artwork, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Serialize, Deserialize)]
pub struct Piece {
    pub name: String,
    pub page: usize,
    pub bounds: [f32; 4],
    pub art: Artwork,
    pub action: String,
    #[serde(skip)]
    pub version: i64,
    pub duration: i64,
    pub previous: Vec<Vec<[f32; 2]>>,
    pub hidden: bool,
}

pub fn init(db: &Connection) -> rusqlite::Result<()> {
    crate::edits::init(db)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS pieces(name TEXT PRIMARY KEY,body TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS board_changes(id INTEGER PRIMARY KEY,revision INTEGER NOT NULL);
        INSERT OR IGNORE INTO board_changes VALUES(1,0);
        CREATE TABLE IF NOT EXISTS viewport(id INTEGER PRIMARY KEY,page INTEGER);
        CREATE TABLE IF NOT EXISTS clear_requests(page INTEGER PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS piece_versions(name TEXT PRIMARY KEY,version INTEGER,hidden INTEGER,page INTEGER);
        INSERT OR IGNORE INTO piece_versions SELECT name,random(),json_extract(body,'$.hidden'),json_extract(body,'$.page') FROM pieces WHERE NOT EXISTS (SELECT 1 FROM piece_versions v WHERE v.name=pieces.name);
        CREATE TRIGGER IF NOT EXISTS piece_added AFTER INSERT ON pieces BEGIN
          INSERT OR REPLACE INTO piece_versions VALUES(new.name,random(),json_extract(new.body,'$.hidden'),json_extract(new.body,'$.page')); END;
        CREATE TRIGGER IF NOT EXISTS piece_updated AFTER UPDATE ON pieces BEGIN
          UPDATE piece_versions SET version=random(),hidden=json_extract(new.body,'$.hidden'),page=json_extract(new.body,'$.page') WHERE name=new.name; END;
        CREATE TRIGGER IF NOT EXISTS piece_removed AFTER DELETE ON pieces BEGIN
          DELETE FROM piece_versions WHERE name=old.name; END;",
    )
}

pub fn revision(db: &Connection) -> rusqlite::Result<i64> {
    db.query_row("SELECT revision FROM board_changes WHERE id=1", [], |row| {
        row.get(0)
    })
}

pub fn all(db: &Connection) -> rusqlite::Result<Vec<Piece>> {
    let mut query = db.prepare(
        "SELECT body,version,hidden FROM pieces JOIN piece_versions USING(name) ORDER BY pieces.rowid",
    )?;
    let rows = query.query_map([], |r| {
        let mut piece: Piece = serde_json::from_str(&r.get::<_, String>(0)?).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
        })?;
        piece.version = r.get(1)?;
        piece.hidden = r.get(2)?;
        Ok(piece)
    })?;
    rows.collect()
}

pub fn list(db: &Connection) -> rusqlite::Result<Vec<Value>> {
    let mut query=db.prepare("SELECT name,page,json_extract(body,'$.bounds'),hidden,version FROM pieces JOIN piece_versions USING(name) ORDER BY pieces.rowid")?;
    let rows=query.query_map([],|r|Ok(json!({"name":r.get::<_,String>(0)?,"page":r.get::<_,usize>(1)?+1,
        "bounds":serde_json::from_str::<Value>(&r.get::<_,String>(2)?).unwrap_or_default(),"hidden":r.get::<_,bool>(3)?,"version":r.get::<_,i64>(4)?.to_string()})))?;
    rows.collect()
}

pub fn changed(db: &Connection) -> rusqlite::Result<usize> {
    db.execute("UPDATE board_changes SET revision=revision+1", [])
}

// Rasterization and MathJax may take longer than a board heartbeat. Keep
// that work out of the SQLite transaction and verify sharing again on commit.
pub fn prepare(tool: &str, args: &Value) -> Result<Option<Artwork>> {
    if tool == "rewrite_piece" {
        return match (args.get("svg"), args.get("tex")) {
            (Some(_), None) => prepare("draw_svg", args),
            (None, Some(_)) => prepare("write_math", args),
            _ => Err("Choose either svg or tex".into()),
        };
    }
    Ok(match tool {
        "draw_svg" | "morph_piece" => Some(crate::artwork::svg(
            args["svg"].as_str().ok_or("Missing svg")?,
        )?),
        "put_image" => Some(crate::artwork::photo(
            args["base64"].as_str().ok_or("Missing base64")?,
        )?),
        "write_math" => Some(crate::artwork::math(
            args["tex"].as_str().ok_or("Missing tex")?,
        )?),
        _ => None,
    })
}
pub fn handle(
    db: &Connection,
    tool: &str,
    args: &Value,
    current: usize,
    prepared: Option<Artwork>,
) -> Result<String> {
    let name = args["name"].as_str().unwrap_or("").trim();
    if name.is_empty() || name.len() > 120 {
        return Err("Choose a piece name up to 120 bytes".into());
    }
    let duration = args
        .get("duration_ms")
        .map(|n| {
            n.as_i64()
                .filter(|ms| (100..=60000).contains(ms))
                .ok_or("Use 100 to 60000 milliseconds")
        })
        .transpose()?
        .unwrap_or(2500);
    let piece = match tool {
        "draw_svg" | "put_image" | "write_math" => {
            if db.query_row(
                "SELECT EXISTS(SELECT 1 FROM pieces WHERE name=?1)",
                [name],
                |r| r.get::<_, bool>(0),
            )? {
                return Err("Name already in use. Choose another name or morph the piece.".into());
            }
            let art = prepared.ok_or("Missing artwork")?;
            let page = args
                .get("page")
                .map(|n| {
                    n.as_u64()
                        .filter(|p| (1..=100000).contains(p))
                        .map(|n| n as usize - 1)
                        .ok_or("Page out of range")
                })
                .transpose()?
                .unwrap_or(current);
            let [x, y, w, h]: [f32; 4] = serde_json::from_value(
                args.get("bounds")
                    .cloned()
                    .unwrap_or(json!([60, 100, 880, 540])),
            )?;
            if !(x >= 0. && y >= 0. && w >= 1. && h >= 1. && x + w <= 1000. && y + h <= 700.) {
                return Err("Fit [x,y,width,height] inside 1000 by 700".into());
            }
            let width = w.min(h * art.aspect);
            let height = width / art.aspect;
            let bounds = [x + (w - width) / 2., y + (h - height) / 2., width, height];
            Piece {
                name: name.into(),
                page,
                bounds,
                art,
                action: "draw".into(),
                version: 0,
                duration,
                previous: vec![],
                hidden: args["hidden"].as_bool().unwrap_or(false),
            }
        }
        "erase_piece" => {
            crate::edits::remove_piece(db, name)?;
            changed(db)?;
            return Ok(format!("Erased {name}"));
        }
        "reveal_piece" | "highlight_piece" | "morph_piece" | "rewrite_piece" => {
            let (raw, hidden): (String, bool) = db
                .query_row(
                    "SELECT body,hidden FROM pieces JOIN piece_versions USING(name) WHERE name=?1",
                    [name],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(|_| "Unknown piece. Check list_pages.")?;
            let mut piece: Piece = serde_json::from_str(&raw)?;
            piece.hidden = hidden;
            if piece.hidden && tool != "reveal_piece" {
                return Err("Target is hidden. Use an explicit reveal cue first.".into());
            }
            piece.previous.clear();
            if tool == "rewrite_piece" {
                if piece.page != current {
                    return Err("Only rewrite visible artwork on the current page".into());
                }
                let art = prepared.ok_or("Missing replacement artwork")?;
                let [x, y, w, h] = piece.bounds;
                let width = w.min(h * art.aspect);
                let height = width / art.aspect;
                piece.bounds = [x + (w - width) / 2., y + (h - height) / 2., width, height];
                piece.art = art;
            } else if tool == "morph_piece" {
                let next = prepared.ok_or("Missing morph target")?;
                if next.paths.is_empty() || next.paths.len() != piece.art.paths.len() {
                    return Err("Morph needs matching vector contours in source and target".into());
                }
                piece.previous = piece.art.paths;
                piece.art = next;
            }
            piece.duration = duration;
            piece.action = tool.into();
            if tool == "reveal_piece" {
                piece.hidden = false;
            }
            piece
        }
        _ => return Err("Unknown piece command".into()),
    };
    crate::edits::put_piece(db, name, &serde_json::to_string(&piece)?)?;
    changed(db)?;
    Ok(format!(
        "{} on page {}: {name}",
        piece.action,
        piece.page + 1
    ))
}
