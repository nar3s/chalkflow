//! The live control plane is separate from the potentially large board database.
//! Only the GUI process owns animation clocks. SQLite carries requests, never Instants.
pub mod client;
pub mod engine;
mod signal;
use crate::{artwork::Result, pieces};
use engine::{Engine, State, Target};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use signal::Signal;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

pub type Shared = Arc<Mutex<Engine>>;
pub fn nonce() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("OS randomness unavailable");
    format!("{:032x}", u128::from_le_bytes(bytes))
}

fn channel() -> Result<Connection> {
    let db = Connection::open(crate::data_dir()?.join("control.sqlite3"))?;
    db.busy_timeout(Duration::from_millis(40))?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
        CREATE TABLE IF NOT EXISTS lease(id INTEGER PRIMARY KEY,session TEXT,tick INTEGER,generation INTEGER);
        CREATE TABLE IF NOT EXISTS inbox(id INTEGER PRIMARY KEY,session TEXT,client TEXT,request TEXT,method TEXT,args TEXT,generation INTEGER);
        CREATE TABLE IF NOT EXISTS replies(request TEXT PRIMARY KEY,result TEXT);
        CREATE TABLE IF NOT EXISTS last_call(id INTEGER PRIMARY KEY,session TEXT,request TEXT,number INTEGER,tool TEXT,outcome TEXT);
        CREATE TABLE IF NOT EXISTS peers(client TEXT PRIMARY KEY,session TEXT,tick INTEGER);")?;
    Ok(db)
}

pub struct Host {
    pub engine: Shared,
    session: String,
    alive: Arc<AtomicBool>,
    control: Connection,
    timer: Option<thread::JoinHandle<()>>,
    pub dirty: Arc<AtomicBool>,
}

impl Host {
    pub fn start(ctx: eframe::egui::Context) -> Result<Self> {
        let session = format!("s{}", nonce());
        let event = Signal::create(&session)?;
        let control = channel()?;
        let heartbeat = channel()?;
        let commands = channel()?;
        let db = crate::open()?;
        let alive = Arc::new(AtomicBool::new(true));
        let engine = Shared::default();
        let dirty = Arc::new(AtomicBool::new(true));
        control.execute_batch(
            "DELETE FROM inbox; DELETE FROM replies; DELETE FROM peers; DELETE FROM last_call;",
        )?;
        control.execute("INSERT OR REPLACE INTO lease VALUES(1,?1,0,0)", [&session])?;
        let timer = {
            let session = session.clone();
            let alive = alive.clone();
            thread::spawn(move || {
                while alive.load(Ordering::Acquire) {
                    thread::park_timeout(Duration::from_millis(500));
                    if !alive.load(Ordering::Acquire) {
                        break;
                    }
                    if let Ok(0) = heartbeat
                        .execute("UPDATE lease SET tick=tick+1 WHERE session=?1", [&session])
                    {
                        break;
                    }
                }
            })
        };
        {
            let mut worker = Coordinator {
                session: session.clone(),
                db,
                commands,
                engine: engine.clone(),
                ctx,
                dirty: dirty.clone(),
                waiting: HashMap::new(),
                peers: HashMap::new(),
                published_generation: 0,
            };
            let alive = alive.clone();
            thread::spawn(move || {
                while alive.load(Ordering::Acquire) {
                    let signalled = event.wait(20);
                    if !alive.load(Ordering::Acquire) {
                        break;
                    }
                    if let Err(e) = worker.pump(signalled) {
                        eprintln!("Live sync: {e}");
                    }
                }
            });
        }
        Ok(Self {
            session,
            alive,
            engine,
            control,
            timer: Some(timer),
            dirty,
        })
    }
    pub fn session(&self) -> &str {
        &self.session
    }
    pub fn activity(&self) -> rusqlite::Result<String> {
        let last = self
            .control
            .query_row(
                "SELECT number,tool,outcome FROM last_call WHERE session=?1",
                [&self.session],
                |r| {
                    Ok(format!(
                        "Call #{}   {}   ·   {}",
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?
                    ))
                },
            )
            .optional()?;
        Ok(last.unwrap_or_else(|| "Waiting for first tool call".into()))
    }
    pub fn stop(&self) {
        let mut engine = self.engine.lock().unwrap();
        engine.stop();
        drop(engine);
        Signal::wake(&self.session);
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.engine.lock().unwrap().stop();
        self.control
            .execute("DELETE FROM lease WHERE session=?1", [&self.session])
            .ok();
        let _ = self
            .control
            .execute("DELETE FROM last_call WHERE session=?1", [&self.session]);
        self.alive.store(false, Ordering::Release);
        Signal::wake(&self.session);
        if let Some(timer) = self.timer.take() {
            timer.thread().unpark();
            let _ = timer.join();
        }
    }
}

struct Coordinator {
    session: String,
    db: Connection,
    commands: Connection,
    engine: Shared,
    ctx: eframe::egui::Context,
    dirty: Arc<AtomicBool>,
    waiting: HashMap<String, (String, Value)>,
    peers: HashMap<String, (i64, Instant)>,
    published_generation: u64,
}

struct Command {
    id: i64,
    client: String,
    request: String,
    method: String,
    args: Value,
    generation: u64,
}
impl Coordinator {
    fn pump(&mut self, signalled: bool) -> Result<()> {
        let now = Instant::now();
        self.engine.lock().unwrap().tick(now);
        let mut query=self.commands.prepare_cached("SELECT id,client,request,method,args,generation FROM inbox WHERE session=?1 ORDER BY id LIMIT 64")?;
        let jobs = query
            .query_map([&self.session], |r| {
                Ok(Command {
                    id: r.get(0)?,
                    client: r.get(1)?,
                    request: r.get(2)?,
                    method: r.get(3)?,
                    args: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                    generation: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(query);
        for job in jobs {
            let reply = self
                .dispatch(&job)
                .unwrap_or_else(|e| json!({"error":e.to_string()}));
            if job.method == "cue"
                && reply.get("state").is_some()
                && matches!(
                    reply["state"].as_str(),
                    Some("pending" | "first_frame_submitted")
                )
            {
                if let Some(cue) = self.engine.lock().unwrap().find(
                    &job.client,
                    reply["turn"].as_str().unwrap(),
                    reply["cue_id"].as_str().unwrap(),
                ) {
                    self.waiting
                        .insert(job.request.clone(), (cue.key.clone(), reply.clone()));
                }
            }
            let tx = self.commands.transaction()?;
            if job.method != "cancel" && job.method != "disconnect" {
                tx.execute(
                    "INSERT OR REPLACE INTO replies VALUES(?1,?2)",
                    params![job.request, reply.to_string()],
                )?;
            }
            tx.execute("DELETE FROM inbox WHERE id=?1", [job.id])?;
            tx.commit()?;
            self.ctx.request_repaint();
        }
        let generation = self.engine.lock().unwrap().generation;
        if generation != self.published_generation {
            self.commands.execute(
                "UPDATE lease SET generation=?1 WHERE session=?2 AND generation<>?1",
                params![generation, self.session],
            )?;
            self.published_generation = generation;
        }
        if signalled {
            self.dirty.store(true, Ordering::Release);
            self.ctx.request_repaint();
        }
        self.check_peers()?;
        self.invalidate_replaced_targets()?;
        self.finish_reveals()?;
        let mut changes = vec![];
        {
            let engine = self.engine.lock().unwrap();
            for (request, (key, last)) in &self.waiting {
                if let Some(c) = engine.cues.iter().find(|c| c.key == *key) {
                    let report = c.report();
                    if report != *last {
                        changes.push((request.clone(), report, c.state.terminal()));
                    }
                }
            }
        }
        for (request, report, done) in changes {
            let updated = self.commands.execute(
                "UPDATE replies SET result=?1 WHERE request=?2",
                params![report.to_string(), request],
            )?;
            if done || updated == 0 {
                self.waiting.remove(&request);
            } else if let Some(entry) = self.waiting.get_mut(&request) {
                entry.1 = report;
            }
        }
        Ok(())
    }

    fn dispatch(&self, job: &Command) -> Result<Value> {
        let args = &job.args;
        let client = &job.client;
        let token = args["turn"].as_str();
        if args.get("turn").is_some() && token.is_none() {
            return Err("Expected a turn token".into());
        }
        let target = if job.method == "cue" && args["effect"] != "release" {
            let name = args["name"].as_str().ok_or("name required")?;
            self.db
                .query_row(
                    "SELECT version,hidden,page FROM piece_versions WHERE name=?1",
                    [name],
                    |r| {
                        Ok(Target {
                            version: r.get(0)?,
                            hidden: r.get(1)?,
                            page: r.get(2)?,
                        })
                    },
                )
                .optional()?
        } else {
            Some(Target {
                version: 0,
                hidden: false,
                page: 0,
            })
        };
        let mut engine = self.engine.lock().unwrap();
        if job.generation != engine.generation && job.method != "cue_status" {
            return Err("turn_required: call begin_turn to start a new explanation".into());
        }
        Ok(match job.method.as_str() {
            "hello" => {
                if args["reconnect"] == true {
                    engine.block(client);
                }
                json!({"session":self.session})
            }
            "begin_turn" => json!({"turn":engine.begin(client,args["host_turn_id"].as_str())?}),
            "interrupt" | "disconnect" => {
                let old = engine.interrupt(client, token)?;
                json!({"turn":old,"state":if old.is_some(){"cancelled"}else{"no_active_turn"}})
            }
            "cancel" => {
                engine.cancel_request(client, args["request"].as_str().unwrap_or_default());
                Value::Null
            }
            "cue" => engine.accept(
                client,
                &job.request,
                args,
                target.ok_or("Unknown piece. Check list_pages.")?,
                Instant::now(),
            )?,
            "cue_status" => engine
                .find(
                    client,
                    token.ok_or("turn required")?,
                    args["cue_id"].as_str().ok_or("cue_id required")?,
                )
                .ok_or("Unknown cue")?
                .report(),
            _ => return Err("Unknown control command".into()),
        })
    }

    fn check_peers(&mut self) -> Result<()> {
        let mut stmt = self
            .commands
            .prepare_cached("SELECT client,tick FROM peers WHERE session=?1")?;
        let now = Instant::now();
        for row in stmt.query_map([&self.session], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })? {
            let (id, tick) = row?;
            let sample = self.peers.entry(id).or_insert((tick, now));
            if sample.0 != tick {
                *sample = (tick, now);
            }
        }
        drop(stmt);
        let mut expired = vec![];
        for (id, (tick, last)) in &mut self.peers {
            if now.duration_since(*last) >= Duration::from_secs(3) {
                self.engine.lock().unwrap().interrupt(id, None)?;
                expired.push((id.clone(), *tick));
                self.ctx.request_repaint();
            }
        }
        for (id, tick) in expired {
            self.commands.execute(
                "DELETE FROM peers WHERE client=?1 AND tick=?2",
                params![id, tick],
            )?;
            self.peers.remove(&id);
        }
        Ok(())
    }

    fn invalidate_replaced_targets(&self) -> Result<()> {
        let active: Vec<_> = self
            .engine
            .lock()
            .unwrap()
            .cues
            .iter()
            .filter(|c| c.held || !c.state.terminal())
            .map(|c| (c.key.clone(), c.name.clone(), c.target.version))
            .collect();
        for (key, name, version) in active {
            if !self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM piece_versions WHERE name=?1 AND version=?2)",
                params![name, version],
                |r| r.get::<_, bool>(0),
            )? {
                let mut engine = self.engine.lock().unwrap();
                if let Some(c) = engine.cues.iter_mut().find(|c| c.key == key) {
                    c.held = false;
                    if !c.state.terminal() {
                        c.state = State::Cancelled;
                    }
                }
                drop(engine);
                self.ctx.request_repaint();
            }
        }
        Ok(())
    }

    // The only durable transition made by a reveal happens AFTER submission.
    // Try the writer without waiting. The next pump retries if SQLite is busy.
    fn finish_reveals(&mut self) -> Result<()> {
        let finishing: Vec<_> = self
            .engine
            .lock()
            .unwrap()
            .cues
            .iter()
            .filter(|c| c.state == State::Finishing)
            .map(|c| (c.key.clone(), c.name.clone(), c.target.version))
            .collect();
        for (key, name, version) in finishing {
            self.db.busy_timeout(Duration::ZERO)?;
            let tx = match self
                .db
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            {
                Ok(tx) => tx,
                Err(err) if err.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => {
                    return Ok(())
                }
                Err(err) => return Err(err.into()),
            };
            // Keep the original asset and version intact. Visibility is a small,
            // independent row so committing a large photo never rewrites its bytes.
            let updated = tx.execute(
                "UPDATE piece_versions SET hidden=0 WHERE name=?1 AND version=?2 AND hidden=1",
                params![name, version],
            )?;
            if updated > 0 {
                pieces::changed(&tx)?;
            }
            let mut engine = self.engine.lock().unwrap();
            engine.tick(Instant::now());
            let Some(c) = engine
                .cues
                .iter_mut()
                .find(|c| c.key == key && c.state == State::Finishing)
            else {
                continue;
            };
            if updated == 0 {
                c.state = State::Failed;
            } else {
                tx.commit()?;
                c.state = State::Complete;
                self.dirty.store(true, Ordering::Release);
            }
            drop(engine);
            self.ctx.request_repaint();
        }
        Ok(())
    }
}
