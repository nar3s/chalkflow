use super::nonce;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Reveal,
    Focus,
    Release,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Pending,
    Offscreen,
    Submitted,
    Finishing,
    Complete,
    Cancelled,
    Expired,
    Failed,
}
impl State {
    pub fn terminal(self) -> bool {
        matches!(
            self,
            Self::Complete | Self::Cancelled | Self::Expired | Self::Failed
        )
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending | Self::Finishing => "pending",
            Self::Offscreen => "offscreen",
            Self::Submitted => "first_frame_submitted",
            Self::Complete => "complete",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
            Self::Failed => "failed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Target {
    pub version: i64,
    pub hidden: bool,
    pub page: usize,
}
#[derive(Clone)]
pub struct Frame {
    pub id: String,
    pub name: String,
    pub effect: Effect,
    pub progress: f32,
    pub final_frame: bool,
    pub strength: f32,
}

pub struct Cue {
    pub key: String,
    pub client: String,
    pub turn: String,
    pub id: String,
    pub request: String,
    pub name: String,
    pub target: Target,
    pub effect: Effect,
    pub state: State,
    reason: Option<&'static str>,
    pub deadline: Instant,
    duration: Duration,
    elapsed: Duration,
    last: Option<Instant>,
    pub first: bool,
    pub held: bool,
    pub sequence: u64,
    pub wait_complete: bool,
    signature: Value,
}

impl Cue {
    pub fn report(&self) -> Value {
        json!({"turn":self.turn,"cue_id":self.id,"sequence":self.sequence,"state":self.state.label(),
            "reason":self.reason.filter(|_|self.state==State::Offscreen),"page":self.target.page+1,
            "first_frame_submitted":self.first,"target_version":self.target.version.to_string(),
            "milestone_reached":self.state==State::Complete || (!self.wait_complete&&self.first&&matches!(self.state,State::Submitted|State::Finishing))})
    }
    fn cancel(&mut self) {
        self.held = false;
        if !self.state.terminal() {
            self.state = State::Cancelled;
        }
    }
}

#[derive(Default)]
struct Client {
    turn: Option<String>,
    sequence: u64,
    blocked: bool,
    seen: HashMap<String, String>,
}

#[derive(Default)]
pub struct Engine {
    clients: HashMap<String, Client>,
    pub cues: Vec<Cue>,
    pub stopped: bool,
    pub generation: u64,
}

impl Engine {
    pub fn begin(&mut self, client: &str, host_id: Option<&str>) -> Result<String, String> {
        if let Some(token) = host_id.and_then(|id| self.clients.get(client)?.seen.get(id)) {
            if self.clients[client].turn.as_ref() == Some(token) {
                return Ok(token.clone());
            }
            return Err("stale_turn".into());
        }
        self.interrupt(client, None)?;
        let token = nonce();
        let owner = self.clients.entry(client.into()).or_default();
        owner.turn = Some(token.clone());
        owner.sequence = 0;
        owner.blocked = false;
        if let Some(id) = host_id {
            owner.seen.insert(id.into(), token.clone());
        }
        self.stopped = false;
        Ok(token)
    }
    pub fn interrupt(
        &mut self,
        client: &str,
        token: Option<&str>,
    ) -> Result<Option<String>, String> {
        let owner = self.clients.entry(client.into()).or_default();
        if token.is_some() && token != owner.turn.as_deref() {
            return Err("stale_turn".into());
        }
        let old = owner.turn.take();
        if old.is_some() {
            owner.blocked = true;
            for c in &mut self.cues {
                if c.client == client {
                    c.cancel()
                }
            }
        }
        Ok(old)
    }
    pub fn block(&mut self, client: &str) {
        self.clients.entry(client.into()).or_default().blocked = true;
    }
    pub fn stop(&mut self) {
        self.generation += 1;
        self.stopped = true;
        for owner in self.clients.values_mut() {
            owner.turn = None;
            owner.blocked = true;
        }
        for c in &mut self.cues {
            c.cancel()
        }
    }
    pub fn resume(&mut self) {
        self.stopped = false;
        for owner in self.clients.values_mut() {
            owner.blocked = false;
        }
    }
    pub fn cancel_request(&mut self, client: &str, request: &str) {
        for c in &mut self.cues {
            if c.client == client && c.request == request {
                c.cancel();
            }
        }
    }
    pub fn resolve(&mut self, client: &str, provided: Option<&str>) -> Result<String, String> {
        let owner = self.clients.entry(client.into()).or_default();
        if let Some(token) = provided {
            if Some(token) != owner.turn.as_deref() {
                return Err("stale_turn".into());
            }
            return Ok(token.into());
        }
        if self.stopped || owner.blocked {
            return Err("turn_required: To start a new explanation, call begin_turn, then send the cue with the returned token.".into());
        }
        Ok(owner.turn.get_or_insert_with(nonce).clone())
    }
    pub fn find(&self, client: &str, turn: &str, id: &str) -> Option<&Cue> {
        self.cues
            .iter()
            .find(|c| c.client == client && c.turn == turn && c.id == id)
    }
    pub fn accept(
        &mut self,
        client: &str,
        request: &str,
        args: &Value,
        target: Target,
        now: Instant,
    ) -> Result<Value, String> {
        for field in ["sequence", "duration_ms", "deadline_ms"] {
            if args.get(field).is_some_and(|v| !v.is_u64()) {
                return Err(format!("Invalid {field}"));
            }
        }
        if args
            .get("milestone")
            .is_some_and(|v| v != "first_frame_submitted" && v != "complete")
        {
            return Err("Invalid milestone".into());
        }
        let turn = self.resolve(client, args["turn"].as_str())?;
        let id = args["cue_id"]
            .as_str()
            .filter(|v| !v.is_empty())
            .ok_or("cue_id required")?;
        let mut signature = args.clone();
        signature["turn"] = json!(turn);
        if let Some(c) = self.find(client, &turn, id) {
            return if signature == c.signature {
                Ok(c.report())
            } else {
                Err("cue_id already used with different arguments".into())
            };
        }
        if self.cues.len() >= 4096 {
            return Err("Cue history full. Restart sharing.".into());
        }
        let effect = match args["effect"].as_str() {
            Some("focus") => Effect::Focus,
            Some("reveal") => Effect::Reveal,
            Some("release") => Effect::Release,
            _ => return Err("Expected focus, reveal or release".into()),
        };
        if effect == Effect::Focus && target.hidden {
            return Err("Target is hidden. Reveal explicitly first.".into());
        }
        if let Some(v) = args.get("target_version") {
            if v.as_str() != Some(&target.version.to_string()) {
                return Err("stale_target".into());
            }
        }
        let owner = self.clients.get_mut(client).unwrap();
        let sequence = args["sequence"].as_u64().unwrap_or(owner.sequence + 1);
        if sequence <= owner.sequence || sequence > i64::MAX as u64 {
            return Err("stale_sequence".into());
        }
        let duration = args["duration_ms"].as_u64().unwrap_or(1000);
        let timeout = args["deadline_ms"].as_u64().unwrap_or(15000);
        if !(50..=60000).contains(&duration) || !(100..=120000).contains(&timeout) {
            return Err("Invalid duration or deadline".into());
        }
        owner.sequence = sequence;
        let name = args["name"].as_str().unwrap_or_default();
        if effect != Effect::Reveal {
            for c in &mut self.cues {
                if c.client == client && c.effect == Effect::Focus {
                    c.cancel();
                }
            }
        }
        let cue = Cue {
            client: client.into(),
            turn,
            id: id.into(),
            key: nonce(),
            request: request.into(),
            name: name.into(),
            target,
            effect,
            reason: None,
            state: if effect == Effect::Release {
                State::Complete
            } else {
                State::Pending
            },
            deadline: now + Duration::from_millis(timeout),
            duration: Duration::from_millis(duration),
            elapsed: Duration::ZERO,
            last: None,
            first: false,
            held: false,
            sequence,
            wait_complete: args["milestone"] == "complete",
            signature,
        };
        let report = cue.report();
        self.cues.push(cue);
        Ok(report)
    }
    pub fn tick(&mut self, now: Instant) {
        for c in &mut self.cues {
            if !c.state.terminal() && now >= c.deadline {
                c.state = State::Expired;
                c.held = false;
            }
        }
    }
    pub fn invalidate_page(&mut self, page: usize) {
        let owners: HashSet<_> = self
            .cues
            .iter()
            .filter(|c| c.target.page == page && (c.held || !c.state.terminal()))
            .map(|c| c.client.clone())
            .collect();
        for client in owners {
            let _ = self.interrupt(&client, None);
        }
    }

    // Only the render thread advances animation time. Offscreen calls explicitly
    // break the interval, and a long gap without frames never skips a reveal.
    pub fn frames(&mut self, now: Instant, visible: &HashMap<String, i64>) -> Vec<Frame> {
        self.render_frames(now, visible, &HashMap::new())
    }
    pub fn render_frames(
        &mut self,
        now: Instant,
        visible: &HashMap<String, i64>,
        blocked: &HashMap<i64, &'static str>,
    ) -> Vec<Frame> {
        self.tick(now);
        let mut frames = vec![];
        let mut active = HashSet::new();
        for c in &mut self.cues {
            if c.state.terminal() && !c.held {
                continue;
            }
            if c.effect == Effect::Reveal && !active.insert(c.turn.clone()) {
                continue;
            }
            if visible.get(&c.name) != Some(&c.target.version) {
                c.last = None;
                if !c.held && c.state != State::Finishing {
                    c.reason = blocked.get(&c.target.version).copied();
                    c.state = if c.reason == Some("preparing") {
                        State::Pending
                    } else {
                        State::Offscreen
                    };
                }
                continue;
            }
            if c.state == State::Offscreen || (c.state == State::Pending && c.first) {
                c.state = if c.first {
                    State::Submitted
                } else {
                    State::Pending
                };
            }
            if let Some(last) = c.last.replace(now) {
                let delta = now.saturating_duration_since(last);
                if delta <= Duration::from_millis(500) {
                    c.elapsed += delta;
                }
            }
            let progress = (c.elapsed.as_secs_f32() / c.duration.as_secs_f32()).min(1.);
            frames.push(Frame {
                id: c.key.clone(),
                name: c.name.clone(),
                effect: c.effect,
                progress,
                final_frame: progress >= 1. || c.effect == Effect::Focus,
                strength: if c.elapsed > Duration::from_secs(15) {
                    0.25
                } else {
                    1.
                },
            });
        }
        frames
    }
    pub fn can_submit(&self, key: &str, now: Instant) -> bool {
        self.cues.iter().any(|c| {
            c.key == key && now < c.deadline && matches!(c.state, State::Pending | State::Submitted)
        })
    }
    pub fn submit(&mut self, key: &str, final_frame: bool, now: Instant) {
        self.tick(now);
        let Some(c) = self.cues.iter_mut().find(|c| c.key == key) else {
            return;
        };
        if c.state.terminal() || matches!(c.state, State::Offscreen | State::Finishing) {
            return;
        }
        c.first = true;
        c.state = if !final_frame {
            State::Submitted
        } else if c.effect == Effect::Reveal && c.target.hidden {
            State::Finishing
        } else {
            c.held = c.effect == Effect::Focus;
            State::Complete
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn staged() -> Target {
        Target {
            hidden: true,
            version: 42,
            page: 1,
        }
    }

    #[test]
    fn pause_retry_and_expiry_never_skip_forward() {
        let mut engine = Engine::default();
        let t = Instant::now();
        let args = json!({"cue_id":"a","name":"answer","effect":"reveal","deadline_ms":2000});
        let reply = engine.accept("a", "r", &args, staged(), t).unwrap();
        let visible = HashMap::from([("answer".to_string(), 42)]);
        let first = engine
            .frames(t + Duration::from_millis(450), &visible)
            .remove(0);
        assert_eq!(first.progress, 0.);
        let next = t + Duration::from_millis(530);
        let frame = engine.frames(next, &visible).remove(0);
        engine.submit(&frame.id, false, next);
        let retry = engine.accept("a", "retry", &args, staged(), next).unwrap();
        assert_eq!(reply["turn"], retry["turn"]);
        assert_eq!(retry["state"], "first_frame_submitted");
        assert_eq!(engine.cues.len(), 1);
        assert!(engine.frames(next, &HashMap::new()).is_empty());
        assert_eq!(
            engine.frames(t + Duration::from_secs(1), &visible)[0].progress,
            frame.progress
        );
        engine.tick(t + Duration::from_secs(2));
        engine.submit(&frame.id, true, t + Duration::from_secs(3));
        assert_eq!(engine.cues[0].state, State::Expired);
        assert!(engine
            .frames(t + Duration::from_secs(4), &visible)
            .is_empty());
    }

    #[test]
    fn interruptions_are_scoped_and_stop_requires_recovery() {
        let mut e = Engine::default();
        assert_eq!(e.interrupt("a", None).unwrap(), None);
        let a = e.resolve("a", None).unwrap();
        let b = e.resolve("b", None).unwrap();
        assert_eq!(e.interrupt("a", None).unwrap(), Some(a.clone()));
        let newer = e.begin("a", Some("new")).unwrap();
        assert_eq!(e.begin("a", Some("new")).unwrap(), newer);
        assert!(e.interrupt("a", Some(&a)).is_err());
        assert_eq!(e.resolve("a", None).unwrap(), newer);
        assert_eq!(e.resolve("b", None).unwrap(), b);
        e.stop();
        assert!(e
            .resolve("a", None)
            .unwrap_err()
            .contains("call begin_turn"));
        e.begin("a", None).unwrap();
        assert!(e.resolve("b", None).is_err());
    }

    #[test]
    fn reveal_queue_and_hidden_focus() {
        let mut e = Engine::default();
        let t = Instant::now();
        let focus = json!({"cue_id":"f","name":"x","effect":"focus"});
        assert!(e.accept("a", "1", &focus, staged(), t).is_err());
        for name in ["x", "y"] {
            e.accept(
                "a",
                name,
                &json!({"name":name,"effect":"reveal","cue_id":name}),
                staged(),
                t,
            )
            .unwrap();
        }
        let visible = HashMap::from([("x".to_string(), 42), ("y".to_string(), 42)]);
        let frames = e.frames(t, &visible);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].name, "x");
        e.cancel_request("a", "x");
        assert_eq!(e.frames(t, &visible)[0].name, "y");
        e.invalidate_page(1);
        assert!(e.frames(t, &visible).is_empty());
    }
}
