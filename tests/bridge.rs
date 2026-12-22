use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};
#[test]
fn live_round_trip() {
    let dir = std::env::temp_dir().join(format!("proof-test-{}", std::process::id()));
    std::env::set_var("LOCALAPPDATA", &dir);
    let db = proof_companion::open().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_board-link"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut send = |method: &str, params: Value| {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
        )
        .unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
    };
    assert_eq!(
        send("initialize", json!({}))["serverInfo"]["name"],
        "proof-board"
    );
    let registry = send("tools/list", json!({}));
    assert!(registry["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "draw_svg"));
    let read = json!({"name":"read_board"});
    let write = json!({"name":"append_step","arguments":{"text":"p² = 2q²"}});
    assert_eq!(send("tools/call", read.clone())["isError"], true);
    let host = proof_companion::sync::Host::start(Default::default()).unwrap();
    db.execute(
        "INSERT INTO live VALUES(1,?1,?2)",
        rusqlite::params![
            json!({"draft":"mine","ink":[[[0,0],[1,1]]]}).to_string(),
            host.session()
        ],
    )
    .unwrap();
    send("tools/call", write.clone());
    let result = send("tools/call", read);
    assert_eq!(host.activity().unwrap(), "Call #2   read_board   ·   OK");
    let failure = send(
        "tools/call",
        json!({"name":"go_to_page","arguments":{"page":0}}),
    );
    assert_eq!(failure["isError"], true);
    assert_eq!(
        host.activity().unwrap(),
        "Call #3   go_to_page   ·   failed"
    );
    assert!(result["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("p²"));
    assert!(result["content"][1]["data"]
        .as_str()
        .unwrap()
        .starts_with("iVBOR"));
    let mut sample: Value = serde_json::from_str(proof_companion::diagram::EXAMPLE).unwrap();
    sample["shapes"][0]["color"] = json!("blue");
    db.execute(
        "UPDATE live SET board=?1",
        [json!({"ink":[],"page":5,"tutor_color":"green"}).to_string()],
    )
    .unwrap();
    let nav = send(
        "tools/call",
        json!({"name":"go_to_page","arguments":{"page":2}}),
    );
    assert!(nav["isError"].is_null());
    assert_eq!(
        db.query_row("SELECT page FROM navigation", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    let reply = send("tools/call", json!({"name":"read_board"}));
    assert_eq!(
        serde_json::from_str::<Value>(reply["content"][0]["text"].as_str().unwrap()).unwrap()
            ["page"],
        2
    );
    sample["shapes"][0]["stroke"] = json!(6);
    sample["shapes"][1]["color"] = json!("red");
    let mut temp = sample.clone();
    temp["seconds"] = json!(4);
    temp["fade_ms"] = json!(1250);
    let flash = send(
        "tools/call",
        json!({"name":"draw_diagram","arguments":temp}),
    );
    assert!(flash["isError"].is_null());
    let highlights = proof_companion::highlights(&db).unwrap();
    assert_eq!(highlights[0].0, 1);
    assert_eq!(
        proof_companion::diagram::Diagram::parse(&highlights[0].1)
            .unwrap()
            .fade_ms,
        1250.
    );
    db.execute("UPDATE highlights SET expires=0", []).unwrap();
    assert!(proof_companion::highlights(&db).unwrap().is_empty());
    let invalid = json!({"name":"draw_diagram","arguments":{"shapes":[{"kind":"label","at":[-1,0],"text":"off board"}]}});
    assert_eq!(send("tools/call", invalid)["isError"], true);
    let draw = json!({"name":"draw_diagram","arguments":sample});
    assert!(send("tools/call", draw)["isError"].is_null());
    let follow = send(
        "tools/call",
        json!({"name":"draw_diagram","arguments":{"shapes":[{"kind":"circle","center":[120,120],"radius":36,"stroke":2.5}]}}),
    );
    assert!(follow["isError"].is_null(), "{follow}");
    let session = json!({"problem":"Triangle","draft":"Revised","reference":"","revisions":[{"proof":"Original","feedback":"Check"}],"strokes":[[[0.1,0.2],[0.4,0.5]],[[0.1,1.2],[0.4,1.5]]]});
    db.execute("INSERT INTO workspace VALUES(1,?1)", [session.to_string()])
        .unwrap();
    let mut tool = |name: &str, args: Value| {
        let reply = send("tools/call", json!({"name":name,"arguments":args}));
        assert!(reply["isError"].is_null(), "{name}: {reply}");
        reply["content"][0]["text"].as_str().unwrap().to_owned()
    };
    let square = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><polygon points="10,10 80,10 80,80 10,80" fill="blue"/></svg>"#;
    tool(
        "draw_svg",
        json!({"name":"shape","svg":square,"hidden":true}),
    );
    assert!(proof_companion::pieces::all(&db).unwrap()[0].hidden);
    tool("reveal_piece", json!({"name":"shape"}));
    let placement: Value = serde_json::from_str(&tool(
        "find_space",
        json!({"page":4,"width":250,"height":120}),
    ))
    .unwrap();
    assert_eq!(placement["found"], true);
    tool("zoom_to", json!({"name":"shape","factor":2.0}));
    tool("point_at", json!({"name":"shape","seconds":2.0}));
    let views = proof_companion::guidance::take(&db, host.session()).unwrap();
    assert_eq!(views.len(), 2);
    assert!(views.iter().all(|r| r.page == 1));
    let preview = tool(
        "move_items",
        json!({"page":2,"names":["shape"],"preview":true}),
    );
    assert!(preview.contains("shape"));
    let before = proof_companion::pieces::all(&db).unwrap().remove(0);
    tool(
        "move_items",
        json!({"page":2,"names":["shape"],"dx":-50,"dy":10}),
    );
    let moved = proof_companion::pieces::all(&db).unwrap().remove(0);
    assert_eq!(moved.bounds[0], before.bounds[0] - 50.);
    assert_eq!(moved.bounds[1], before.bounds[1] + 10.);
    assert_eq!(moved.art.png, before.art.png);
    assert_ne!(moved.version, before.version);
    let selected: Value =
        serde_json::from_str(&tool("select_items", json!({"names":["shape"]}))).unwrap();
    let copied: Value = serde_json::from_str(&tool(
        "copy_selection",
        json!({"selection_id":selected["selection_id"]}),
    ))
    .unwrap();
    tool(
        "transform_selection",
        json!({"selection_id":selected["selection_id"],"scale":0.5}),
    );
    assert_eq!(
        proof_companion::pieces::all(&db).unwrap()[0].bounds[2],
        moved.bounds[2] / 2.
    );
    tool(
        "paste_selection",
        json!({"copy_id":copied["copy_id"],"page":1,"position":[50,60]}),
    );
    assert_eq!(proof_companion::pieces::all(&db).unwrap().len(), 2);
    tool("undo_tutor", json!({}));
    tool("redo_tutor", json!({}));
    tool("undo_tutor", json!({}));
    tool("undo_tutor", json!({}));
    assert_eq!(
        proof_companion::pieces::all(&db).unwrap()[0].bounds,
        moved.bounds
    );
    tool(
        "rewrite_piece",
        json!({"name":"shape","svg":square.replace("blue","red")}),
    );
    assert_ne!(
        proof_companion::pieces::all(&db).unwrap()[0].art.png,
        moved.art.png
    );
    tool("undo_tutor", json!({}));
    tool("append_step", json!({"text":"Draft line"}));
    tool(
        "rewrite_step",
        json!({"original":"Draft line","text":"Corrected line"}),
    );
    assert!(
        proof_companion::pages(&proof_companion::steps(&db).unwrap())[1]
            .iter()
            .any(|s| s.contains("Corrected line"))
    );
    tool("undo_tutor", json!({}));
    tool("undo_tutor", json!({}));
    tool(
        "highlight_piece",
        json!({"name":"shape","duration_ms":3000}),
    );
    let items = proof_companion::pieces::all(&db).unwrap();
    assert!(!items[0].hidden);
    assert_eq!(items[0].duration, 3000);
    assert_eq!(items[0].art.paths[0].len(), 5);
    tool(
        "morph_piece",
        json!({"name":"shape","svg":square.replace("10,10 80,10","25,10 95,10")}),
    );
    tool(
        "put_image",
        json!({"name":"image","base64":items[0].art.png}),
    );
    tool("erase_piece", json!({"name":"image"}));
    tool(
        "write_math",
        json!({"name":"matrix","tex":r"\begin{pmatrix}1 & \frac{1}{2} \\ 3 & 4\end{pmatrix}"}),
    );
    let report = tool("list_pages", json!({}));
    assert!(report.contains("matrix") && report.contains("shape") && !report.contains("image"));
    let staged: Value =
        serde_json::from_str(&tool("select_items", json!({"names":["shape","matrix"]}))).unwrap();
    assert!(tool("new_page", json!({})).contains("\"page\":3"));
    tool(
        "stage_selection",
        json!({"selection_id":staged["selection_id"],"page":3}),
    );
    let staged_items = proof_companion::pieces::all(&db).unwrap();
    assert_eq!(
        staged_items
            .iter()
            .filter(|p| p.hidden && p.page == 2)
            .count(),
        2
    );
    tool("undo_tutor", json!({}));
    tool(
        "draw_svg",
        json!({"name":"hidden-answer","svg":square,"hidden":true}),
    );
    for _ in 0..2 {
        let saved = send(
            "tools/call",
            json!({"name":"save_session","arguments":{"takeaway":"Practice"}}),
        );
        assert!(saved["isError"].is_null(), "{saved}");
        let folder = std::path::Path::new(
            saved["content"][0]["text"]
                .as_str()
                .unwrap()
                .strip_prefix("Saved PDF, diagrams and session in ")
                .unwrap(),
        );
        assert!(folder.join("diagram-2.svg").exists());
        assert!(folder.join("proof.pdf").exists());
        assert!(!std::fs::read_to_string(folder.join("session.json"))
            .unwrap()
            .contains("hidden-answer"));
        assert!(folder.parent().unwrap().join("Progress.md").exists());
    }
    drop(host);
    assert_eq!(send("tools/call", write)["isError"], true);
    drop(input);
    assert!(child.wait().unwrap().success());
    drop(db);
    let saved = proof_companion::steps(&proof_companion::open().unwrap()).unwrap();
    assert_eq!(proof_companion::pages(&saved)[0][0], "p² = 2q²");
    assert_eq!(saved.len(), 3);
    let pages = proof_companion::pages(&saved);
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[1].len(), 2);
    let diagram = proof_companion::diagram::Diagram::parse(&pages[1][0]).unwrap();
    assert_eq!(diagram.shapes[0].1.as_deref(), Some("blue"));
    assert_eq!(diagram.shapes[0].2, Some(6.));
    assert_eq!(diagram.shapes[1].1.as_deref(), Some("red"));
    assert_eq!(diagram.shapes[2].1.as_deref(), Some("green"));
    std::fs::remove_file(dir.join("ProofCompanion/sessions.sqlite3")).unwrap();
}
