use super::*;
use proof_companion::sync::{client::Link, nonce};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

enum Event {
    Request(Value, Instant),
    Done(String, Value),
    Closed,
}
struct Job {
    id: Value,
    key: String,
    client: String,
    start: Instant,
    worker: Option<Arc<AtomicBool>>,
    cancelled: bool,
    wait: bool,
}
fn error(message: impl ToString) -> Value {
    json!({"isError":true,"content":[{"type":"text","text":message.to_string()}]})
}
fn response(id: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

impl Job {
    fn cancel(&mut self, link: &Link) {
        self.cancelled = true;
        link.finished(&self.key, "cancelled");
        if let Some(flag) = &self.worker {
            flag.store(true, Ordering::Release);
        } else if self.client == link.client {
            let _ = link.send(&nonce(), "cancel", &json!({"request":self.key}));
        }
    }

    fn poll(&self, link: &Link) -> Result<Option<Value>> {
        let timeout = self.start.elapsed() >= Duration::from_millis(300);
        let Some(mut report) = link.reply(&self.key)? else {
            if timeout {
                return Err("No board acknowledgement within 300 ms".into());
            }
            return Ok(None);
        };
        if let Some(msg) = report["error"].as_str() {
            return Ok(Some(error(msg)));
        }
        if self.wait
            && matches!(
                report["state"].as_str(),
                Some("pending" | "first_frame_submitted")
            )
            && report["milestone_reached"] != true
        {
            if !timeout {
                return Ok(None);
            }
            report["state"] = json!("pending");
        }
        Ok(Some(
            json!({"content":[{"type":"text","text":report.to_string()}]}),
        ))
    }
}

fn start_job(
    link: &mut Link,
    jobs: &mut Vec<Job>,
    events: &mpsc::Sender<Event>,
    req: Value,
    start: Instant,
) -> Result<()> {
    link.refresh()?;
    let p = &req["params"];
    let name = p["name"].as_str().ok_or("Missing tool name")?;
    let key = nonce();
    static REGISTRY: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| {
        metadata(&json!({"method":"tools/list"})).expect("tool registry")
    });
    if !REGISTRY["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == name)
    {
        return Err("Unknown board tool".into());
    }
    link.started(&key, name);
    let mut job = Job {
        id: req["id"].clone(),
        key: key.clone(),
        client: link.client.clone(),
        start,
        worker: None,
        cancelled: false,
        wait: name == "cue",
    };
    match name {
        "cue" | "begin_turn" | "interrupt" | "cue_status" => {
            if jobs.len() >= 64 && name != "interrupt" {
                link.finished(&key, "busy");
                return Err("Too many waiting requests".into());
            }
            if let Err(e) = link.send(&key, name, &p["arguments"]) {
                link.finished(&key, "failed");
                return Err(e);
            }
        }
        _ => {
            if jobs.iter().filter(|j| j.worker.is_some()).count() >= 4 {
                link.finished(&key, "busy");
                return Err("Board workers busy".into());
            }
            let flag = Arc::new(AtomicBool::new(false));
            let guard = link
                .guard(flag.clone())
                .inspect_err(|_| link.finished(&key, "failed"))?;
            job.worker = Some(flag);
            let events = events.clone();
            let client = link.client.clone();
            thread::spawn(move || {
                let result = (|| -> Result<Value> {
                    guard.check()?;
                    let mut db = proof_companion::open()?;
                    let reply = call(&mut db, &req["params"], &guard.session, &client, || {
                        guard.check()
                    })?;
                    guard.check()?;
                    Ok(reply)
                })()
                .unwrap_or_else(error);
                let _ = events.send(Event::Done(key, result));
            });
        }
    }
    jobs.push(job);
    Ok(())
}

pub fn run() -> Result<()> {
    let (tx, rx) = mpsc::channel();
    let input = tx.clone();
    thread::spawn(move || {
        for line in io::stdin()
            .lock()
            .lines()
            .map_while(std::result::Result::ok)
        {
            let start = Instant::now();
            if let Ok(req) = serde_json::from_str(&line) {
                if input.send(Event::Request(req, start)).is_err() {
                    return;
                }
            }
        }
        let _ = input.send(Event::Closed);
    });
    let (output, lines) = mpsc::channel::<Value>();
    let writer = thread::spawn(move || {
        for line in lines {
            println!("{line}");
        }
    });
    let mut link = Link::open()?;
    let mut jobs: Vec<Job> = vec![];
    let mut closed = false;
    let mut heartbeat = Instant::now();
    while !closed || !jobs.is_empty() {
        let delay = if jobs.is_empty() { 100 } else { 4 };
        match rx.recv_timeout(Duration::from_millis(delay)) {
            Ok(Event::Request(req, _)) if req["method"] == "notifications/cancelled" => {
                if let Some(job) = jobs.iter_mut().find(|j| j.id == req["params"]["requestId"]) {
                    job.cancel(&link);
                }
            }
            Ok(Event::Request(req, start)) => {
                let Some(id) = req.get("id").cloned() else {
                    continue;
                };
                if req["method"] == "tools/call" {
                    if let Err(e) = start_job(&mut link, &mut jobs, &tx, req, start) {
                        output.send(response(&id, error(e)))?;
                    }
                } else if let Some(result) = metadata(&req) {
                    output.send(response(&id, result))?;
                } else {
                    output.send(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}))?;
                }
            }
            Ok(Event::Done(key, result)) => {
                if let Some(i) = jobs.iter().position(|j| j.key == key) {
                    let job = jobs.swap_remove(i);
                    if !job.cancelled {
                        link.finished(
                            &key,
                            if result["isError"] == true {
                                "failed"
                            } else {
                                "OK"
                            },
                        );
                        output.send(response(&job.id, result))?;
                    }
                }
            }
            Ok(Event::Closed) => {
                closed = true;
                for job in &mut jobs {
                    job.cancel(&link);
                }
            }
            Err(_) => {}
        }
        if heartbeat.elapsed() >= Duration::from_millis(250) {
            let connected = link.refresh().is_ok();
            for job in &mut jobs {
                if !job.cancelled && (!connected || job.client != link.client) {
                    job.cancel(&link);
                    output.send(response(&job.id, error("Sharing ended")))?;
                }
            }
            heartbeat = Instant::now();
        }
        jobs.retain(|job| {
            if job.worker.is_some() {
                return true;
            }
            let result = match job.poll(&link) {
                Ok(None) => return true,
                Ok(Some(result)) => result,
                Err(e) => error(e),
            };
            link.forget(&job.key);
            if !job.cancelled {
                let report = result["content"][0]["text"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok());
                let outcome = if result["isError"] == true {
                    "failed"
                } else {
                    report
                        .as_ref()
                        .and_then(|r| r["state"].as_str())
                        .unwrap_or("OK")
                };
                link.finished(&job.key, outcome);
                let _ = output.send(response(&job.id, result));
            }
            false
        });
    }
    drop(output);
    let _ = writer.join();
    Ok(())
}
