use proof_companion::{
    guidance::{handle, take, Command},
    pieces,
};
use rusqlite::Connection;
use serde_json::{json, Value};

fn fixture() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    pieces::init(&db).unwrap();
    db.execute_batch("CREATE TABLE steps(id INTEGER PRIMARY KEY,body TEXT)")
        .unwrap();
    for (name, hidden) in [("visible", false), ("answer", true)] {
        let body = json!({"page":0,"bounds":[100,100,100,80],"hidden":hidden});
        db.execute(
            "INSERT INTO pieces VALUES(?1,?2)",
            [name, &body.to_string()],
        )
        .unwrap();
    }
    db
}

#[test]
fn view_is_private_temporary_and_page_scoped() {
    let db = fixture();
    let call = |tool: &str, args: Value| handle(&db, "lesson", 0, tool, &args, &json!({}));
    let before = pieces::list(&db).unwrap();
    for tool in ["point_at", "zoom_to"] {
        assert!(call(tool, json!({"name":"answer"})).is_err());
        assert!(call(tool, json!({"point":[-1,20]})).is_err());
        assert!(call(tool, json!({"region":[20,30,10,50],"page":2})).is_err());
        assert!(call(tool, json!({"name":"visible","point":[0,0]})).is_err());
    }
    assert!(call("zoom_to", json!({"point":[0,0],"factor":9})).is_err());
    assert!(call("point_at", json!({"point":[0,0],"seconds":0})).is_err());
    call("point_at", json!({"point":[0,0]})).unwrap();
    call("point_at", json!({"name":"visible","color":"green"})).unwrap();
    call("zoom_to", json!({"region":[50,60,180,200]})).unwrap();
    assert!(take(&db, "another").unwrap().is_empty());
    let commands = take(&db, "lesson").unwrap();
    assert_eq!(commands.len(), 2);
    assert!(
        matches!(&commands[1].command,Command::Point{at:[150.,140.],color,..} if color=="green")
    );
    assert!(take(&db, "lesson").unwrap().is_empty());
    call("zoom_to", json!({"reset":true})).unwrap();
    call("point_at", json!({"clear":true})).unwrap();
    let clear = take(&db, "lesson").unwrap();
    assert!(matches!(clear[0].command, Command::Reset));
    assert!(matches!(clear[1].command, Command::Hide));
    assert_eq!(pieces::list(&db).unwrap(), before);
}

#[test]
fn free_space_checks_visibility_geometry_and_normalized_ink() {
    let db = fixture();
    let find = |args: Value, ink: Value| {
        handle(&db, "lesson", 0, "find_space", &args, &json!({"ink":ink})).unwrap()
    };
    let full = json!({"width":1000,"height":700});
    assert_eq!(find(full.clone(), json!([]))["found"], false);
    db.execute("DELETE FROM pieces WHERE name='visible'", [])
        .unwrap();
    assert_eq!(find(full.clone(), json!([]))["found"], true);
    db.execute("INSERT INTO board_layout VALUES(1,1400,700,0)", [])
        .unwrap();
    // The first 200 pixels are outside the centered 1000-unit drawing area.
    assert_eq!(
        find(full.clone(), json!([[[0.02, 0.1], [0.1, 0.3]]]))["found"],
        true
    );
    assert_eq!(
        find(full.clone(), json!([[[0.5, 0.1], [0.5, 0.3]]]))["found"],
        false
    );
    assert_eq!(
        find(full.clone(), json!([[[0.5, 1.1], [0.5, 1.3]]]))["found"],
        true
    );
    db.execute(
        "INSERT INTO steps(body) VALUES(?1)",
        [json!({"page":1,"shapes":[{"kind":"line","from":[0,100],"to":[1000,100]}]}).to_string()],
    )
    .unwrap();
    let free = find(json!({"width":200,"height":150}), json!([]));
    assert!(free["bounds"][1].as_f64().unwrap() > 100.);
    assert_eq!(find(full, json!([]))["bounds"], Value::Null);
    assert_eq!(
        find(json!({"page":2}), json!([]))["bounds"],
        json!([0., 0., 300., 180.])
    );
}
