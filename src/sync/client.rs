//! One ordered control stream per MCP connection. No wait holds a transaction.
use super::*;

pub struct Link {
    db: Connection,
    pub client: String,
    pub session: String,
    generation: u64,
    sample: (i64, Instant),
    ping: Instant,
    connected: bool,
    reconnect: bool,
}

impl Link {
    pub fn open() -> Result<Self> {
        Ok(Self {
            db: channel()?,
            client: nonce(),
            session: String::new(),
            generation: 0,
            sample: (0, Instant::now()),
            ping: Instant::now(),
            connected: false,
            reconnect: false,
        })
    }
    pub fn refresh(&mut self) -> Result<()> {
        let lease = self
            .db
            .query_row(
                "SELECT session,tick,generation FROM lease WHERE id=1",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((session, tick, generation)) = lease else {
            self.connected = false;
            return Err("Turn on board sharing first.".into());
        };
        if session != self.session {
            self.connected = false;
            self.session = session;
            self.sample = (tick, Instant::now());
        }
        self.generation = generation;
        if self.connected && self.ping.elapsed() >= Duration::from_secs(3) {
            self.connected = false;
        }
        if tick > self.sample.0 {
            self.sample = (tick, Instant::now());
        }
        if self.sample.1.elapsed() >= Duration::from_secs(3) {
            self.connected = false;
            return Err("Sharing lease expired".into());
        }
        if !self.connected {
            self.client = nonce();
            let request = nonce();
            self.send(&request, "hello", &json!({"reconnect":self.reconnect}))?;
            let start = Instant::now();
            loop {
                if let Some(reply) = self.reply(&request)? {
                    self.forget(&request);
                    if reply["session"] != self.session {
                        return Err("Sharing session changed".into());
                    }
                    break;
                }
                if start.elapsed() > Duration::from_millis(150) {
                    return Err("Board unavailable".into());
                }
                thread::sleep(Duration::from_millis(3));
            }
            self.reconnect = true;
        }
        if !self.connected || self.ping.elapsed() >= Duration::from_millis(500) {
            self.db.execute(
                "INSERT INTO peers VALUES(?1,?2,1) ON CONFLICT(client) DO UPDATE SET tick=tick+1",
                params![self.client, self.session],
            )?;
            self.ping = Instant::now();
        }
        self.connected = true;
        Ok(())
    }
    pub fn send(&self, request: &str, method: &str, args: &Value) -> Result<()> {
        self.db.execute("INSERT INTO inbox(session,client,request,method,args,generation) VALUES(?1,?2,?3,?4,?5,?6)",
            params![self.session,self.client,request,method,args.to_string(),self.generation])?;
        self.wake();
        Ok(())
    }
    // Diagnostics are best effort. Never record tool arguments or returned data.
    pub fn started(&self, request: &str, tool: &str) {
        let _ = self.db.execute(
            "INSERT INTO last_call VALUES(1,?1,?2,1,?3,'running')
             ON CONFLICT(id) DO UPDATE SET request=?2,number=number+1,tool=?3,outcome='running'
             WHERE session=?1",
            params![self.session, request, tool],
        );
    }
    pub fn finished(&self, request: &str, outcome: &str) {
        // A slower, earlier worker must not overwrite the newest request.
        let _ = self.db.execute(
            "UPDATE last_call SET outcome=?1 WHERE session=?2 AND request=?3",
            params![outcome, self.session, request],
        );
        self.wake();
    }
    pub fn wake(&self) {
        Signal::wake(&self.session);
    }
    pub fn reply(&self, request: &str) -> Result<Option<Value>> {
        let raw: Option<String> = self
            .db
            .query_row(
                "SELECT result FROM replies WHERE request=?1",
                [request],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw.map(|s| serde_json::from_str(&s)).transpose()?)
    }
    pub fn forget(&self, request: &str) {
        let _ = self
            .db
            .execute("DELETE FROM replies WHERE request=?1", [request]);
    }

    pub fn guard(&self, cancelled: Arc<AtomicBool>) -> Result<Guard> {
        Ok(Guard {
            session: self.session.clone(),
            generation: self.generation,
            cancelled,
            db: Connection::open(crate::data_dir()?.join("control.sqlite3"))?,
        })
    }
}
impl Drop for Link {
    fn drop(&mut self) {
        if self.connected {
            let _ = self.send(&nonce(), "disconnect", &Value::Null);
        }
    }
}
pub struct Guard {
    pub session: String,
    generation: u64,
    cancelled: Arc<AtomicBool>,
    db: Connection,
}
impl Guard {
    pub fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire)
            || !self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM lease WHERE session=?1 AND generation=?2)",
                params![self.session, self.generation],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err("Cancelled or sharing session changed".into());
        }
        Ok(())
    }
}
