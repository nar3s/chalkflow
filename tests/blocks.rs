use proof_companion::{
    artwork::Result,
    edits::{self, Editor},
    movement, pieces, steps,
};
use rusqlite::Connection;
use serde_json::{json, Value};

fn fixture() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    pieces::init(&db).unwrap();
    db.execute_batch("CREATE TABLE steps(id INTEGER PRIMARY KEY,body TEXT);")
        .unwrap();
    let drawing = json!({"page":1,"shapes":[
        {"kind":"circle","center":[150,150],"radius":40,"stroke":4},
        {"kind":"label","at":[160,160],"text":"P"},
        {"kind":"line","from":[0,0],"to":[130,130]}]});
    db.execute("INSERT INTO steps(body) VALUES(?1)", [drawing.to_string()])
        .unwrap();
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10"/></svg>"#;
    let args = json!({"name":"A","bounds":[100,100,100,100],"svg":svg});
    pieces::handle(
        &db,
        "draw_svg",
        &args,
        0,
        pieces::prepare("draw_svg", &args).unwrap(),
    )
    .unwrap();
    db
}
fn run(db: &mut Connection, tool: &str, args: Value) -> Result<Value> {
    let tx = db.transaction()?;
    let mut e = Editor::new(&tx, "session", "tutor");
    let result = movement::edit(&mut e, tool, &args, 0)?;
    e.finish()?;
    tx.commit()?;
    Ok(result)
}
fn history(db: &mut Connection, redo: bool) -> Result<()> {
    let tx = db.transaction()?;
    edits::history(&tx, "session", Some("tutor"), redo)?;
    tx.commit()?;
    Ok(())
}

#[test]
fn mixed_group_preserves_neighbors_clipboard_and_undo() -> Result<()> {
    let mut db = fixture();
    let select = run(&mut db, "select_items", json!({"region":[100,100,100,100]}))?;
    assert_eq!(select["count"], 3);
    let id = &select["selection_id"];
    let copy = run(&mut db, "copy_selection", json!({"selection_id":id}))?;
    let args = json!({"selection_id":id,"scale":0.5,"dx":-20,"dy":10});
    let moved = run(&mut db, "transform_selection", args.clone())?;
    assert_eq!(moved["bounds"], json!([105., 135., 50., 50.]));
    let original = steps(&db)?;
    let d: Value = serde_json::from_str(&original[0])?;
    assert_eq!(d["shapes"][0]["radius"], 20.);
    assert_eq!(d["shapes"][1]["font_scale"], 0.5);
    assert_eq!(d["shapes"][2]["from"], json!([0, 0]));
    assert!(run(&mut db, "transform_selection", args).is_err());
    let paste = json!({"copy_id":copy["copy_id"],"page":2,"position":[10,10]});
    let first = run(&mut db, "paste_selection", paste.clone())?;
    let second = run(&mut db, "paste_selection", paste)?;
    assert_ne!(first["names"], second["names"]);
    assert_eq!(first["bounds"], json!([10., 10., 100., 100.]));
    assert_eq!(pieces::all(&db)?.len(), 3);
    history(&mut db, false)?;
    assert_eq!(pieces::all(&db)?.len(), 2);
    assert_eq!(steps(&db)?.len(), 2);
    history(&mut db, true)?;
    assert_eq!(pieces::all(&db)?[2].name, second["names"][0]);
    for _ in 0..3 {
        history(&mut db, false)?;
    }
    assert_eq!(pieces::all(&db)?[0].bounds, [100., 100., 100., 100.]);
    assert_eq!(steps(&db)?.len(), 1);
    Ok(())
}

#[test]
fn scope_preview_and_conflicts() -> Result<()> {
    let mut db = fixture();
    let selected = run(&mut db, "select_items", json!({"names":["A"]}))?;
    let args = json!({"selection_id":selected["selection_id"],"scale":2.,"preview":true});
    let tx = db.transaction()?;
    for (session, owner) in [("other", "tutor"), ("session", "other")] {
        let mut e = Editor::new(&tx, session, owner);
        assert!(movement::edit(&mut e, "transform_selection", &args, 0).is_err());
    }
    tx.commit()?;
    let before = pieces::list(&db)?;
    let preview = run(&mut db, "transform_selection", args)?;
    assert_eq!(preview["possible_overlaps"]["diagram_shapes"], 3);
    assert_eq!(preview["possible_overlaps"]["names"], json!([]));
    assert_eq!(pieces::list(&db)?, before);
    assert!(history(&mut db, false).is_err());
    run(&mut db, "move_items", json!({"names":["A"],"dx":2}))?;
    db.execute("DELETE FROM pieces WHERE name='A'", [])?;
    assert!(history(&mut db, false).is_err());
    assert!(pieces::all(&db)?.is_empty());
    Ok(())
}
