//! Real stdio connector and board coordinator, with controlled render callbacks.
use proof_companion::{
    pieces,
    sync::{engine::State, Host},
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn wait_until(mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "Timed out waiting for board"
        );
        thread::sleep(Duration::from_millis(3));
    }
}

#[test]
fn sync_over_stdio() {
    let dir = std::env::temp_dir().join(proof_companion::sync::nonce());
    std::env::set_var("LOCALAPPDATA", &dir);
    let db = proof_companion::open().unwrap();
    let args = json!({"name":"test","hidden":true,"svg":r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20"><circle cx="10" cy="10" r="8"/></svg>"#});
    pieces::handle(
        &db,
        "draw_svg",
        &args,
        0,
        pieces::prepare("draw_svg", &args).unwrap(),
    )
    .unwrap();
    let version = pieces::all(&db).unwrap()[0].version;
    let visible = std::collections::HashMap::from([("test".to_owned(), version)]);
    let host = Host::start(Default::default()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_board-link"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut send = |id: u32, name: &str, args: Value| {
        let req = if name == "cancel" {
            json!({"method":"notifications/cancelled","params":{"requestId":id}})
        } else {
            json!({"id":id,"method":"tools/call","params":{"name":name,"arguments":args}})
        };
        writeln!(input, "{req}").unwrap();
    };
    let mut receive = || {
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_ne!(response["result"]["isError"], true, "{response}");
        let body: Value =
            serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        (response["id"].as_u64().unwrap(), body)
    };
    let cue = |id: &str| json!({"cue_id":id,"name":"test","effect":"reveal"});
    let frame = |done| {
        let mut engine = host.engine.lock().unwrap();
        let now = Instant::now();
        let frame = engine.frames(now, &visible).remove(0);
        engine.submit(&frame.id, done, now);
    };
    send(1, "cue", cue("early"));
    wait_until(|| !host.engine.lock().unwrap().cues.is_empty());
    thread::sleep(Duration::from_millis(80));
    frame(false);
    let (_, first) = receive();
    assert_eq!(first["state"], "first_frame_submitted");
    assert!(pieces::all(&db).unwrap()[0].hidden);
    send(2, "interrupt", json!({}));
    assert_eq!(receive().1["state"], "cancelled");
    send(3, "begin_turn", json!({}));
    let token = receive().1["turn"].clone();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    send(4, "cue", cue("blocked"));
    wait_until(|| host.engine.lock().unwrap().cues.len() == 2);
    send(5, "interrupt", json!({}));
    let mut results = [receive(), receive()];
    results.sort_by_key(|r| r.0);
    assert_eq!(results[0].1["state"], "cancelled");
    assert_eq!(results[1].1["turn"], token);
    db.execute_batch("ROLLBACK").unwrap();
    send(6, "begin_turn", json!({}));
    let token = receive().1["turn"].clone();
    send(7, "cue", cue("cancel"));
    send(7, "cancel", Value::Null);
    wait_until(|| {
        host.engine
            .lock()
            .unwrap()
            .cues
            .get(2)
            .is_some_and(|c| c.state == State::Cancelled)
    });
    let start = Instant::now();
    send(8, "cue", cue("late"));
    let (id, pending) = receive();
    assert_eq!(id, 8);
    assert_eq!(pending["state"], "pending");
    assert!(start.elapsed() >= Duration::from_millis(290));
    thread::sleep(Duration::from_millis(150));
    frame(true);
    wait_until(|| host.engine.lock().unwrap().cues[3].state == State::Complete);
    send(9, "cue_status", json!({"turn":token,"cue_id":"late"}));
    assert_eq!(receive().1["state"], "complete");
    assert!(!pieces::all(&db).unwrap()[0].hidden);
    send(
        10,
        "cue",
        json!({"cue_id":"timeout","name":"test","effect":"focus","deadline_ms":120}),
    );
    assert_eq!(receive().1["state"], "expired");
    let mut observer = proof_companion::sync::client::Link::open().unwrap();
    observer.refresh().unwrap();
    let previous = observer.session.clone();
    host.stop();
    wait_until(|| {
        observer.refresh().unwrap();
        observer.send("blocked", "cue", &cue("stopped")).unwrap();
        wait_until(|| observer.reply("blocked").unwrap().is_some());
        let result = observer.reply("blocked").unwrap().unwrap();
        observer.forget("blocked");
        result["error"]
            .as_str()
            .is_some_and(|msg| msg.contains("call begin_turn"))
    });
    drop(host);
    assert!(observer.refresh().is_err());
    let next = Host::start(Default::default()).unwrap();
    observer.refresh().unwrap();
    assert_ne!(previous, next.session());
    observer.send("retry", "cue", &cue("retry")).unwrap();
    wait_until(|| observer.reply("retry").unwrap().is_some());
    assert!(observer.reply("retry").unwrap().unwrap()["error"]
        .as_str()
        .unwrap()
        .contains("call begin_turn"));
    observer.send("recover", "begin_turn", &json!({})).unwrap();
    wait_until(|| observer.reply("recover").unwrap().is_some());
    assert!(observer.reply("recover").unwrap().unwrap()["turn"].is_string());
    drop(input);
    assert!(child.wait().unwrap().success());
}
