use proof_companion::{movement::move_items, pages, pieces, steps};
use rusqlite::Connection;
use serde_json::{json, Value};

#[test]
fn rectangular_selection_preserves_neighbors_and_styles() {
    let mut db = Connection::open_in_memory().unwrap();
    pieces::init(&db).unwrap();
    db.execute_batch("CREATE TABLE steps(id INTEGER PRIMARY KEY,body TEXT)")
        .unwrap();
    let diagram = json!({"shapes":[
        {"kind":"circle","center":[300,250],"radius":20,"stroke":5,"color":"blue"},
        {"kind":"line","from":[280,200],"to":[320,260]},
        {"kind":"path","points":[[280,200],[300,250],[320,260]]},
        {"kind":"label","at":[300,240],"text":"A"},
        {"kind":"arrow","from":[300,250],"to":[900,250]}]});
    for page in [0, 1] {
        let row = json!({"fixed_page":page,"body":diagram.to_string()});
        db.execute("INSERT INTO steps(body) VALUES(?1)", [row.to_string()])
            .unwrap();
    }
    for (name, x, hidden) in [("a", 250, true), ("b", 300, false), ("secret", 270, true)] {
        let body = json!({"name":name,"bounds":[x,200,50,40],"page":0,"hidden":hidden});
        db.execute(
            "INSERT INTO pieces VALUES(?1,?2)",
            [name, &body.to_string()],
        )
        .unwrap();
    }
    // A live reveal commits visibility separately from the asset.
    db.execute("UPDATE piece_versions SET hidden=0 WHERE name='a'", [])
        .unwrap();
    let tx = db.transaction().unwrap();
    let before = pieces::list(&tx).unwrap();
    let original = steps(&tx).unwrap();
    let mut request = json!({"region":[250,180,120,120],"preview":true});
    let selection = move_items(&tx, &request, 0).unwrap();
    assert_eq!(selection["names"], json!(["a", "b"]));
    assert_eq!(selection["diagram_shapes"], 4);
    assert_eq!(pieces::list(&tx).unwrap(), before);
    assert_eq!(original, steps(&tx).unwrap());
    assert!(move_items(&tx, &json!({"names":["a","secret"],"dx":10}), 0).is_err());
    request["preview"] = json!(false);
    request["dx"] = json!(-260);
    assert!(move_items(&tx, &request, 0).is_err());
    assert_eq!(pieces::list(&tx).unwrap(), before);
    assert_eq!(original, steps(&tx).unwrap());
    request["dx"] = json!(-100);
    request["dy"] = json!(50);
    move_items(&tx, &request, 0).unwrap();
    tx.commit().unwrap();
    let after = pieces::list(&db).unwrap();
    assert_eq!(after[0]["bounds"], json!([150.0, 250.0, 50, 40]));
    assert_eq!(after[0]["hidden"], false);
    assert_eq!(after[1]["bounds"][0], 200.0);
    assert_eq!(after[2], before[2]);
    let layout = pages(&steps(&db).unwrap());
    assert_eq!(layout[1][0], diagram.to_string());
    let body: Value = serde_json::from_str(&layout[0][0]).unwrap();
    let shapes = &body["shapes"];
    assert_eq!(shapes[0]["center"], json!([200.0, 300.0]));
    assert_eq!(shapes[0]["stroke"], 5);
    assert_eq!(shapes[0]["color"], "blue");
    assert_eq!(shapes[1]["from"], json!([180.0, 250.0]));
    assert_eq!(shapes[2]["points"][2], json!([220.0, 310.0]));
    assert_eq!(shapes[3]["at"], json!([200.0, 290.0]));
    assert_eq!(shapes[4], diagram["shapes"][4]);
}
