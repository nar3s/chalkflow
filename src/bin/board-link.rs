use base64::Engine;
use rusqlite::Connection;

use serde_json::{json, Value};
use std::io::{self, BufRead};
#[path = "board-link/tools.rs"]
mod tools;
#[cfg(test)]
use proof_companion::pieces;
use proof_companion::snapshot::Layers;
#[cfg(test)]
#[test]
fn cropped_page_includes_only_selected_ink() {
    let ink = json!([[[0.1, 21.1], [0.2, 21.2]], [[0.8, 21.8], [0.9, 21.9]]]);
    let image = snapshot(
        ink,
        21.,
        Some(&json!([0, 0, 300, 210])),
        &Layers::default(),
        "teal",
    )
    .unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(image)
        .unwrap();
    let pixels = image::load_from_memory(&bytes).unwrap().to_luma8();
    assert!(pixels.get_pixel(900, 630)[0] < 100);
    assert_eq!(pixels.get_pixel(50, 50)[0], 255);
}
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn snapshot(
    ink: Value,
    page: f32,
    region: Option<&Value>,
    layers: &Layers,
    default_color: &str,
) -> Result<String> {
    use resvg::tiny_skia::{
        Color, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform,
    };
    let strokes: Vec<Vec<[f32; 2]>> = serde_json::from_value(ink)?;
    let [x, y, w, h]: [f32; 4] =
        serde_json::from_value(region.cloned().unwrap_or(json!([0, 0, 1000, 700])))?;
    if !(x >= 0. && y >= 0. && w >= 10. && h >= 10. && x + w <= 1000. && y + h <= 700.) {
        return Err(
            "Choose a board region inside 1000 by 700, at least 10 units wide and high".into(),
        );
    }
    let scale = 1800. / w.max(h);
    let mut img = Pixmap::new((w * scale).ceil() as u32, (h * scale).ceil() as u32)
        .ok_or("Invalid snapshot size")?;
    img.fill(Color::WHITE);
    let view = Transform::from_row(scale, 0., 0., scale, -x * scale, -y * scale);
    layers.render(&mut img, view, default_color)?;
    let style = Stroke {
        width: (scale * 2.5).min(9.),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    let mut pen = Paint::default();
    pen.set_color_rgba8(18, 25, 35, 255);
    for stroke in strokes {
        let mut path = PathBuilder::new();
        for (i, [u, v]) in stroke.iter().enumerate() {
            let px = (u * 1000. - x) * scale;
            let py = ((v - page) * 700. - y) * scale;
            if i == 0 {
                path.move_to(px, py)
            } else {
                path.line_to(px, py)
            }
        }
        if let Some(path) = path.finish() {
            img.stroke_path(&path, &pen, &style, Transform::identity(), None)
        }
    }
    layers.render_highlights(&mut img, view)?;
    Ok(base64::engine::general_purpose::STANDARD.encode(img.encode_png()?))
}
fn call(
    db: &mut Connection,
    p: &Value,
    session_id: &str,
    client: &str,
    check: impl Fn() -> Result<()>,
) -> Result<Value> {
    use proof_companion::{BoardReply, BoardService};
    let args = &p["arguments"];
    let reply = BoardService::new(db).execute(
        p["name"].as_str().unwrap_or_default(),
        args,
        session_id,
        client,
        check,
    )?;
    let content = match reply {
        BoardReply::Text(text) => json!([{"type":"text","text":text}]),
        BoardReply::Snapshot {
            mut board,
            page,
            layers,
        } => {
            let ink = board
                .as_object_mut()
                .and_then(|b| b.remove("ink"))
                .ok_or("Missing ink")?;
            let png = snapshot(
                ink,
                page as f32,
                args.get("region"),
                &layers,
                board["tutor_color"].as_str().unwrap_or("teal"),
            )?;
            json!([{"type":"text","text":board.to_string()},{"type":"image","mimeType":"image/png","data":png}])
        }
    };
    Ok(json!({"content":content}))
}
#[path = "board-link/dispatch.rs"]
mod dispatch;
fn main() -> Result<()> {
    dispatch::run()
}
fn metadata(req: &Value) -> Option<Value> {
    let p = &req["params"];
    Some(match req["method"].as_str() {
        Some("initialize") => {
            let supported = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
            let protocol = p["protocolVersion"]
                .as_str()
                .filter(|v| supported.contains(v))
                .unwrap_or(supported[0]);
            json!({
                "protocolVersion":protocol,
                "capabilities":{"tools":{}},
                "instructions":"Proof Board is the learner's live whiteboard in both text and voice. When asked to check the current page, call list_pages. To see handwriting or drawings call read_board. To draw use draw_svg or draw_diagram. Confirm changes only after a successful tool result. Review only on request.",
                "serverInfo":{"name":"proof-board","version":env!("CARGO_PKG_VERSION")}
            })
        }
        Some("ping") => json!({}),
        Some("tools/list") => with_colors(json!({"tools":[
            {"name":"go_to_page","description":"Scroll the shared whiteboard to a page, counting from 1. Only move it on request.","inputSchema":{"type":"object","properties":{"page":{"type":"integer","minimum":1,"maximum":100000}},"required":["page"]}},
            {"name":"save_session","description":"Only on request, save the current session locally as a new PDF, SVG diagrams and JSON, and log progress. Returns the folder.","inputSchema":{"type":"object","properties":{"takeaway":{"type":"string"}}},"annotations":{"destructiveHint":false,"readOnlyHint":false}},
            {"name":"read_board","description":"Get current math problem, student's draft, handwriting image and tutor steps. Wait for an explicit review request before correcting the student.","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":true}},
            {"name":"draw_diagram","description":"Draw a complete labeled diagram on the whiteboard. Latest diagram is shown, prior diagrams saved. Coordinates [x,y] from top left to [1000,700], y down. Line and arrow use from,to. Circle uses center,radius. Path uses points for polylines or sampled curves. Label uses at,text centered. Leave top 140 units for proof steps.","inputSchema":{"type":"object","required":["shapes"],"properties":{"shapes":{"type":"array","minItems":1,"maxItems":200,"items":{"type":"object","required":["kind"],"properties":{"kind":{"enum":["line","arrow","circle","path","label"]},"from":point(),"to":point(),"at":point(),"center":point(),"radius":{"type":"number"},"points":{"type":"array","items":point()},"text":{"type":"string"}}}}}},"annotations":{"destructiveHint":false,"readOnlyHint":false}},
            {"name":"append_step","description":"Write one dictated step directly on the board. Preserve the student's reasoning. Only provide hints, review or solutions on request.","inputSchema":{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]},"annotations":{"destructiveHint":false,"readOnlyHint":false}}
        ]})),
        _ => return None,
    })
}
fn point() -> Value {
    json!({"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2})
}
fn with_colors(mut tools: Value) -> Value {
    let palette = json!({"type":"string","enum":proof_companion::diagram::COLORS});
    for tool in tools["tools"].as_array_mut().unwrap() {
        if tool["name"] == "read_board" {
            tool["description"]=json!("Read the shared Proof Board whiteboard, including the problem and draft plus a composite image of the requested page. Includes handwriting, tutor text, diagrams, visible SVG pieces, equations and photos. Use region for a close-up. Wait for a review request before correcting.");
            tool["inputSchema"]["properties"] = json!({"page":{"type":"integer","minimum":1,"description":"Read handwriting from this page without moving the user's view."},"region":{"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4,"description":"Zoom handwriting with [x,y,width,height] in 1000 by 700 page coordinates. Minimum size 10."}});
        } else if tool["name"] == "append_step" {
            tool["inputSchema"]["properties"]["color"] = palette.clone();
        } else if tool["name"] == "draw_diagram" {
            tool["description"]=json!("Add shapes to the current canvas without clearing it or moving the view. Optional page starts at 1. Each page spans 1000 by 700 units, y down. Each shape accepts color (teal, blue, red, orange, purple, green, black) and stroke (width 0.5 to 32). Line/arrow: from,to. Circle: center,radius. Path: points. Label: at,text. Use [x,y] points. At drawing level set seconds (1 to 60) for temporary marks and fade_ms for the final fade in milliseconds (default 450, 0 to vanish instantly). Omit both to keep the drawing.");
            let props = &mut tool["inputSchema"]["properties"];
            props["page"] = json!({"type":"integer","minimum":1,"maximum":100000,"description":"One-based section of the continuous board. Defaults to current section."});
            props["fade_ms"] = json!({"type":"integer","minimum":0,"maximum":60000,"description":"Fade duration within the lifetime set by seconds."});
            props["shapes"]["items"]["properties"]["stroke"] = json!({"type":"number","minimum":0.5,"maximum":32,"description":"Stroke width for this shape."});
            props["shapes"]["items"]["properties"]["color"] = palette.clone();
            props["seconds"] = json!({"type":"integer","minimum":1,"maximum":60,"description":"For a temporary highlight while explaining a point, set 4 seconds. Overlays the current page, then fades away. Omit to save a permanent diagram."});
        }
    }
    tools::extend(
        tools["tools"]
            .as_array_mut()
            .expect("Tool registry is an array"),
    );
    tools
}

#[cfg(test)]
mod read_tests {
    use super::*;

    fn invoke(db: &mut Connection, name: &str, args: Value) -> Value {
        db.execute("UPDATE live SET heartbeat='test'", []).unwrap();
        call(
            db,
            &json!({"name":name,"arguments":args}),
            "test",
            "tester",
            || Ok(()),
        )
        .unwrap()
    }
    fn image(db: &mut Connection, args: Value) -> image::RgbImage {
        let result = invoke(db, "read_board", args);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(result["content"][1]["data"].as_str().unwrap())
            .unwrap();
        image::load_from_memory(&bytes).unwrap().to_rgb8()
    }
    #[test]
    fn empty_board_starts_at_one_and_readback_contains_visible_layers() {
        let mut db = Connection::open_in_memory().unwrap();
        pieces::init(&db).unwrap();
        db.execute_batch(
            "CREATE TABLE live(id INTEGER PRIMARY KEY,board TEXT,heartbeat INTEGER);
            CREATE TABLE navigation(id INTEGER PRIMARY KEY,page INTEGER);
            CREATE TABLE highlights(page INTEGER,body TEXT,expires INTEGER);
            CREATE TABLE steps(id INTEGER PRIMARY KEY,body TEXT);
            INSERT INTO live VALUES(1,'{\"ink\":[],\"page\":5}',unixepoch());",
        )
        .unwrap();
        let first = invoke(&mut db, "new_page", json!({}));
        assert_eq!(
            serde_json::from_str::<Value>(first["content"][0]["text"].as_str().unwrap()).unwrap()
                ["page"],
            1
        );
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><rect width="100" height="100" fill="red"/></svg>"#;
        invoke(
            &mut db,
            "draw_svg",
            json!({"name":"box","svg":svg,"hidden":true,"bounds":[400,250,200,200]}),
        );
        let crop = json!({"region":[400,250,200,200]});
        let revision = pieces::revision(&db).unwrap();
        for tool in ["highlight_piece", "morph_piece"] {
            let mut args = json!({"name":"box"});
            if tool == "morph_piece" {
                args["svg"] = json!(svg);
            }
            db.execute("UPDATE live SET heartbeat='test'", []).unwrap();
            let err = call(
                &mut db,
                &json!({"name":tool,"arguments":args}),
                "test",
                "tester",
                || Ok(()),
            )
            .unwrap_err();
            assert!(err.to_string().contains("hidden"), "{tool}: {err}");
            assert_eq!(pieces::revision(&db).unwrap(), revision);
            assert!(pieces::all(&db).unwrap()[0].hidden);
        }
        assert_eq!(image(&mut db, crop.clone()).get_pixel(900, 900).0, [255; 3]);
        invoke(&mut db, "reveal_piece", json!({"name":"box"}));
        invoke(
            &mut db,
            "draw_diagram",
            json!({"shapes":[{"kind":"line","from":[40,200],"to":[300,200],"color":"blue","stroke":8}]}),
        );
        invoke(&mut db, "append_step", json!({"text":"x < y & z > 2"}));
        let page = image(&mut db, json!({}));
        assert_eq!(page.get_pixel(900, 630).0, [255, 0, 0]);
        assert_eq!(
            page.get_pixel(180, 360).0,
            proof_companion::diagram::rgb("blue")
        );
        assert!(page.rows().take(90).flatten().any(|px| px.0 != [255; 3]));
        assert_eq!(
            image(&mut db, crop.clone()).get_pixel(900, 900).0,
            [255, 0, 0]
        );
        invoke(&mut db, "new_page", json!({}));
        assert!(image(&mut db, json!({})).pixels().all(|p| p.0 == [255; 3]));
        invoke(&mut db, "erase_piece", json!({"name":"box"}));
        assert_eq!(
            image(&mut db, json!({"page":1})).get_pixel(900, 630).0,
            [255; 3]
        );
    }
}
