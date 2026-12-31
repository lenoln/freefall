//! One client session with the brain: send frames and element tables, run the
//! brain's commands through the mode gate, answer confirmations and queries.
//!
//! Defaults are the safe ones: dry-run mode (plan, post nothing), full-screen
//! capture unless the user picks Private mode, confirmations denied by a
//! client without UI, Esc twice stops everything.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::ask::{Confirmer, Question};
use crate::backend::{AxAction, Backends, OpenKind};
use crate::disclosure;
use crate::draw::{self, Item, Placement, Rect, Shape, Show, Spec, geometry};
use crate::lines::{self, Line};
use crate::live::{self, Live};
use crate::media::{self, MediaKind};
use crate::owner;
use crate::plan::{self, Mapping};
use crate::privacy::{self, CaptureScope, FrameGuard, TargetBinding};
use crate::protocol::brain::{AxFocus, EarlierTask};
use crate::protocol::*;
use crate::safety::{self, ConfirmPolicy, Decision, InputArbiter, UserEvent, UserEventKind};
use crate::transport::{Incoming, Transport};

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `client` in session.create, e.g. "freefall-windows/0.2".
    pub client_name: String,
    pub mode: Mode,
    pub scope: CaptureScope,
    pub drive_consent: bool,
    pub confirm: ConfirmPolicy,
    /// `platform` in session.create (macos, windows, linux): the brain plans
    /// ctrl shortcuts on Windows and Linux. From the client name by default.
    pub platform: Option<String>,
    /// The token the launcher started the brain with. Set: `start` sends
    /// the owner proof and fails unless the brain proves the same token, so
    /// nothing is captured for a program that only holds the port.
    pub owner_token: Option<String>,
}

impl ClientConfig {
    pub fn new(client_name: &str) -> Self {
        ClientConfig {
            client_name: client_name.to_string(),
            mode: Mode::DryRun,
            scope: CaptureScope::FullScreen { display: 1 },
            drive_consent: false,
            confirm: ConfirmPolicy::Deny,
            platform: platform_of(client_name).map(str::to_string),
            owner_token: None,
        }
    }
}

/// `start` with an owner token, when the brain did not prove it holds it.
pub const NOT_OURS: &str = "brain not verified: the program at the brain's address did not prove it is the brain \
     this launch started, so nothing was sent. Another program may hold the port; close Freefall and start it again";

/// The brain's close reason when it serves only the app that started it
/// (in the brain's server/__init__.py).
const OWNER_ONLY_REASON: &str = "serves only the app that started it";

/// Said instead of a bare close when another Freefall's brain holds the port.
pub const ANOTHER_FREEFALL: &str = "another Freefall is running, and its brain serves only the Freefall that started it, \
     so this run sent nothing. Close that Freefall first (on Windows, the \"Freefall brain\" window on the taskbar), \
     then start Freefall again";

fn closed(reason: Option<String>) -> String {
    match reason {
        Some(r) => format!("brain closed the session: {r}"),
        None => "brain closed the session".into(),
    }
}

/// A session refused because another Freefall started the brain gets the
/// plain words; any other error stays as it is.
fn another_freefall(error: String) -> String {
    if error.contains(OWNER_ONLY_REASON) {
        ANOTHER_FREEFALL.into()
    } else {
        error
    }
}

/// The same element by role and name, wherever it is now.
fn same_element(a: &AxElement, b: &AxElement) -> bool {
    a.role == b.role && a.title == b.title && a.label == b.label && a.placeholder == b.placeholder && a.id == b.id
}

/// An element's frame in global points.
fn element_rect(e: &AxElement, m: &Mapping) -> Rect {
    let k = [m.region[2] / m.frame[0] as f64, m.region[3] / m.frame[1] as f64];
    [
        m.region[0] + e.x as f64 * k[0],
        m.region[1] + e.y as f64 * k[1],
        e.w as f64 * k[0],
        e.h as f64 * k[1],
    ]
}

/// The drawings, also after a panic on the painting thread.
fn lock(store: &draw::SharedStore) -> std::sync::MutexGuard<'_, draw::Store> {
    store.lock().unwrap_or_else(|e| e.into_inner())
}

/// Drains the user's input since the last call (the OS monitor).
pub type UserMonitor = Box<dyn FnMut() -> Vec<UserEvent>>;

/// The longest a confirmation stays open; no answer by then is a no. Under
/// the brain's own minute, so the answer always reaches it in time.
const CONFIRM_WAIT_S: f64 = 45.0;
/// After a yes in drive mode: the hand that clicked it is still on the mouse,
/// and its next movement would read as a takeover. The action waits until
/// the user has been still this long,
const HANDS_OFF: Duration = Duration::from_millis(500);
/// and no longer than this.
const HANDS_OFF_MAX: Duration = Duration::from_secs(3);
/// How often an open confirmation is polled.
const CONFIRM_POLL: Duration = Duration::from_millis(50);

/// The brain's countdown, at most [`CONFIRM_WAIT_S`] (also for a value that
/// makes no sense), in whole seconds.
fn confirm_wait(requested: f64) -> u64 {
    if requested.is_finite() && requested > 0.0 {
        requested.min(CONFIRM_WAIT_S).ceil() as u64
    } else {
        CONFIRM_WAIT_S as u64
    }
}

const KEEP_FRAMES: usize = 16;
const KEEP_TABLES: usize = 8;

const POINTER_REFUSAL_HINT: &str =
    "Background pointer input refused. Check that the requested point is inside the target window and unobstructed.";
const KEYBOARD_REFUSAL_HINT: &str = "Background keyboard/text input refused. Check that the target window is still open and the intended field is selected.";

struct InputRefusal {
    cmd_id: String,
    hint: &'static str,
}

/// Only attribute refusals when the plan identifies exactly one input family.
fn refusal_hint(events: &[plan::PlannedEvent]) -> Option<&'static str> {
    let (mut pointer, mut keys) = (false, false);
    for e in events {
        match e {
            plan::PlannedEvent::MouseMove { .. }
            | plan::PlannedEvent::MouseDown { .. }
            | plan::PlannedEvent::MouseUp { .. }
            | plan::PlannedEvent::Scroll { .. } => pointer = true,
            plan::PlannedEvent::KeyDown { .. }
            | plan::PlannedEvent::KeyUp { .. }
            | plan::PlannedEvent::Unicode { .. } => keys = true,
            plan::PlannedEvent::Sleep { .. } => {}
        }
    }
    match (pointer, keys) {
        (true, false) => Some(POINTER_REFUSAL_HINT),
        (false, true) => Some(KEYBOARD_REFUSAL_HINT),
        _ => None,
    }
}

pub struct Client<T: Transport> {
    pub cfg: ClientConfig,
    t: T,
    b: Backends,
    started: Instant,
    ids: u64,
    pub session: Option<String>,
    seq: u32,
    voice_seq: u32,
    frames: VecDeque<(u32, Mapping)>,
    guard: FrameGuard,
    tables: VecDeque<(String, Vec<AxElement>)>,
    last_table: Option<(Vec<AxElement>, [u32; 2])>,
    table_serial: u32,
    arbiter: InputArbiter,
    /// Commands not finished yet, the running one first.
    queue: VecDeque<WireCommand>,
    /// When the `wait` at the front of the queue is over.
    wake: Option<Instant>,
    /// Results not sent yet.
    finished: Vec<CommandResult>,
    stopped: bool,
    live: Live,
    /// The OS user-input monitor (low-level hooks on Windows), polled between
    /// brain messages and before every command, so takeover and Esc twice
    /// fire while a batch runs.
    monitor: Option<UserMonitor>,
    /// Shows confirmations to the user; without one, `cfg.confirm` answers.
    confirmer: Option<Box<dyn Confirmer>>,
    /// The confirmation on screen, and when no answer becomes a no.
    asked: Option<(String, Instant)>,
    /// A confirmation the user approved in drive mode, and when: the brain
    /// hears it once their hands are off (`HANDS_OFF`).
    approved: Option<(String, Instant)>,
    /// The user's last input the monitor saw.
    last_user: Option<Instant>,
    /// The user's own input interrupted the agent (drive mode).
    pub taken_over: bool,
    /// The app `open` opened last in a full-screen background session: the
    /// only one input goes to. A Private session has its own binding.
    acting: Option<TargetBinding>,
    /// Local-only notes (never sent to the brain or a model).
    pub log: Vec<String>,
    /// The last command that ran, for `client.state`.
    last_cmd: Option<String>,
    pub said: Vec<String>,
    pub labels: Vec<String>,
    pub results: Vec<CommandResult>,
    /// Local Windows diagnostics, kept separate from the session log and wire results.
    refusals: Vec<InputRefusal>,
}

impl<T: Transport> Client<T> {
    pub fn new(cfg: ClientConfig, t: T, b: Backends) -> Self {
        let guard = FrameGuard::new(&cfg.scope);
        Client {
            cfg,
            t,
            b,
            started: Instant::now(),
            ids: 0,
            session: None,
            seq: 0,
            voice_seq: 0,
            frames: VecDeque::new(),
            guard,
            tables: VecDeque::new(),
            last_table: None,
            table_serial: 0,
            arbiter: InputArbiter::new(),
            queue: VecDeque::new(),
            wake: None,
            finished: Vec::new(),
            stopped: false,
            live: Live::Off,
            monitor: None,
            confirmer: None,
            asked: None,
            approved: None,
            last_user: None,
            taken_over: false,
            acting: None,
            log: Vec::new(),
            last_cmd: None,
            said: Vec::new(),
            labels: Vec::new(),
            results: Vec::new(),
            refusals: Vec::new(),
        }
    }

    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    fn send(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.ids += 1;
        let text = encode(kind, self.session.as_deref(), self.now(), self.ids, data);
        self.t.send_text(text)
    }

    fn binding(&self) -> Option<TargetBinding> {
        self.cfg.scope.binding()
    }

    /// Send `session.create` and wait for `session.created`.
    pub fn start(&mut self, timeout: Duration) -> Result<SessionCreated, String> {
        let mut modes = vec![Mode::DryRun];
        if self.cfg.mode != Mode::DryRun {
            modes.push(self.cfg.mode);
        }
        let target_app = match &self.cfg.scope {
            CaptureScope::Private { name, .. } => Some(name.clone()),
            CaptureScope::FullScreen { .. } => None,
        };
        let mut capabilities = vec![CAPABILITIES[0].to_string()];
        if target_app.is_some() {
            capabilities.push(CAPABILITIES[1].to_string()); // element tables need a bound target
        } else if self.cfg.mode == Mode::Background
            || (self.cfg.mode == Mode::Drive && self.cfg.platform.as_deref() == Some("windows"))
        {
            // `open "Name"` runs here: without this the planner presses the
            // Windows key, which this mode refuses.
            capabilities.push(CAPABILITIES[2].to_string());
        }
        if let Some(o) = &self.b.overlay {
            capabilities.push(CAPABILITIES[3].to_string());
            // Private mode captures the target's own windows: no drawing is in them.
            if target_app.is_none() {
                capabilities.push(CAPABILITIES[4].to_string());
            }
            // Drive mode clicks at screen points: no drawing may catch one.
            lock(&o.store()).click_through = self.cfg.mode == Mode::Drive;
        }
        if self.b.audio.is_some() {
            capabilities.extend(CAPABILITIES[5..].iter().map(|c| c.to_string()));
        }
        // The brain uses the first display until the frame metadata arrives.
        let mut displays = self.b.capture.displays();
        if self.cfg.platform.as_deref() == Some("windows")
            && let CaptureScope::Private { display, .. } = self.cfg.scope
            && let Some(index) = displays.iter().position(|d| d.id == display)
        {
            displays[..=index].rotate_right(1);
        }
        let mut create = SessionCreate {
            client: self.cfg.client_name.clone(),
            displays,
            modes,
            mode: self.cfg.mode,
            input_backend: if self.cfg.mode.posts_nothing() {
                "dry-run".into()
            } else {
                self.b.input.name().into()
            },
            target_app,
            capabilities,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            platform: self.cfg.platform.clone(),
            owner_nonce: None,
            owner_proof: None,
        };
        let mut expected = None;
        if let Some(token) = &self.cfg.owner_token {
            let nonce = owner::random_hex()?;
            create.owner_proof = Some(owner::proof(token, owner::Role::App, &nonce));
            expected = Some(owner::proof(token, owner::Role::Brain, &nonce));
            create.owner_nonce = Some(nonce);
        }
        self.send(ev::SESSION_CREATE, &create)?;
        let deadline = Instant::now() + timeout;
        let Some(expected) = expected else {
            while Instant::now() < deadline {
                let event = self.pump(deadline - Instant::now()).map_err(another_freefall)?;
                if let Some(BrainEvent::SessionCreated(c)) = event {
                    return Ok(c);
                }
            }
            return Err("no session.created from the brain".into());
        };
        // Until the brain proves the token, nothing it sends is acted on:
        // only session.created is read and every other event is dropped (no
        // command runs, no element table or confirmation reply goes out), as
        // in the Mac app. A brain started with a token closes a session that
        // does not prove it; one that does not answer is no more ours.
        while Instant::now() < deadline {
            let text = match self.t.recv(deadline - Instant::now()) {
                Ok(None) | Ok(Some(Incoming::Binary(_))) => continue,
                Ok(Some(Incoming::Text(t))) => t,
                Ok(Some(Incoming::Closed)) => {
                    let why = closed(self.t.close_reason());
                    return Err(another_freefall(format!("{NOT_OURS} ({why})")));
                }
                Err(e) => return Err(format!("{NOT_OURS} ({e})")),
            };
            let Ok(BrainEvent::SessionCreated(c)) = BrainEvent::parse(&text) else {
                continue;
            };
            if !c.owner_proof.as_deref().is_some_and(|p| owner::matches(p, &expected)) {
                return Err(NOT_OURS.into());
            }
            self.handle(&BrainEvent::SessionCreated(c.clone()))?;
            return Ok(c);
        }
        Err(format!("{NOT_OURS} (no session.created from the brain)"))
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_text_after(text, &[])
    }

    /// [`Client::send_text`] with the earlier requests of the conversation.
    pub fn send_text_after(&mut self, text: &str, earlier: &[EarlierTask]) -> Result<(), String> {
        let mut data = json!({ "text": text });
        if !earlier.is_empty() {
            data["earlier"] = json!(earlier);
        }
        self.send(ev::INPUT_TEXT_APPEND, &data)
    }

    /// Ask the brain for a live voice conversation with `provider`. The
    /// microphone opens only once the brain says that it is on.
    pub fn start_live(&mut self, provider: &str, speak: bool) -> Result<(), String> {
        if self.b.audio.is_none() {
            return Err("this client has no microphone support, so no Live".into());
        }
        if self.stopped {
            return Err("stopped by the user".into());
        }
        self.live = Live::Asked {
            provider: provider.into(),
            speak,
        };
        let start = LiveStart {
            provider: Some(provider.into()),
            speak: Some(speak),
        };
        self.send(ev::LIVE_START, &start)
    }

    /// Close the microphone and the speaker first, then tell the brain.
    pub fn stop_live(&mut self) -> Result<(), String> {
        let was = std::mem::replace(&mut self.live, Live::Off);
        if let Some(a) = &mut self.b.audio {
            a.close();
        }
        if was == Live::Off {
            return Ok(());
        }
        self.send(ev::LIVE_STOP, &json!({}))
    }

    pub fn live(&self) -> &Live {
        &self.live
    }

    fn live_state(&mut self, s: &LiveState) -> Result<(), String> {
        if !s.on {
            self.live = Live::Off;
            if let Some(a) = &mut self.b.audio {
                a.close();
            }
            return Ok(());
        }
        // Never asked for, or already stopped: the microphone stays closed.
        let Live::Asked { provider, speak } = &self.live else {
            return match self.live {
                Live::On { .. } => Ok(()),
                _ => self.send(ev::LIVE_STOP, &json!({})),
            };
        };
        // A fallback model is fine, another company was not accepted.
        let started = s.provider.as_deref().unwrap_or_default();
        let to = |spec: &str| disclosure::recipient(spec, &|_| None);
        let on = Live::On {
            fps: s.fps.filter(|f| f.is_finite()).unwrap_or(1.0).clamp(0.2, 5.0),
            speak: *speak,
        };
        let opened = if to(started) != to(provider) {
            Err(format!("Live started with {started:?} instead of {provider:?}"))
        } else {
            self.b
                .audio
                .as_mut()
                .ok_or("no microphone".into())
                .and_then(|a| a.listen())
        };
        if let Err(e) = opened {
            self.stop_live()?;
            return Err(e);
        }
        self.live = on;
        Ok(())
    }

    /// What the microphone heard, on its way to the live model.
    fn send_voice(&mut self) -> Result<(), String> {
        if self.stopped || !matches!(self.live, Live::On { .. }) {
            return Ok(());
        }
        let Some(audio) = &mut self.b.audio else {
            return Ok(());
        };
        let heard = match audio.heard() {
            Ok(h) => h,
            Err(e) => {
                self.stop_live()?;
                return Err(e);
            }
        };
        for pcm in heard {
            self.voice_seq = self.voice_seq.wrapping_add(1);
            let packet = media::encode(MediaKind::AudioIn, self.now(), self.voice_seq, &pcm);
            self.t.send_binary(packet)?;
        }
        Ok(())
    }

    /// The agent's voice, only while Live runs with spoken replies on.
    fn play(&mut self, packet: &[u8]) {
        if self.stopped || !matches!(self.live, Live::On { speak: true, .. }) {
            return;
        }
        let Ok((MediaKind::VoiceOut, _, _, pcm)) = media::decode(packet) else {
            return;
        };
        if let Some(audio) = &mut self.b.audio
            && let Err(e) = audio.play(pcm)
        {
            // Said once: the conversation goes on in writing.
            self.log.push(format!("no spoken replies: {e}"));
            if let Live::On { speak, .. } = &mut self.live {
                *speak = false;
            }
        }
    }

    /// Capture and send one frame if the scope allows it, then the target's
    /// element table (Private mode). Returns whether a frame was sent.
    pub fn capture_once(&mut self) -> Result<bool, String> {
        if self.stopped || self.guard.tripped().is_some() {
            return Ok(false);
        }
        // Live layout first (#748): bounds, windows and input must agree
        // with the OS right now, not with startup coordinates.
        self.b.capture.refresh();
        let display = self.cfg.scope.display();
        let bounds = self.b.capture.display_bounds(display).ok_or("unknown display")?;
        let windows = self.b.capture.windows();
        let plan = match privacy::plan_capture(&self.cfg.scope, bounds, &windows) {
            Ok(p) => p,
            Err(why) => {
                self.log.push(format!("no frame: {why:?}"));
                return Ok(false);
            }
        };
        // Commands run in this same loop, so every input acknowledged so far
        // was posted before this instant and none during the grab.
        let captured = self.now();
        let frame = self.b.capture.grab(display, &plan)?;
        if !self.guard.allow(frame.owner, self.b.probe.as_ref()) {
            self.log
                .push(format!("capture stopped: {}", self.guard.tripped().unwrap_or("guard")));
            return Ok(false);
        }
        self.seq += 1;
        let seq = self.seq;
        let size = [frame.width, frame.height];
        self.t
            .send_binary(media::encode(MediaKind::ScreenFrame, self.now(), seq, &frame.jpeg))?;
        let private = plan.keep.is_some();
        let meta = FrameMeta {
            seq,
            width: frame.width,
            height: frame.height,
            display,
            scale: frame.width as f64 / plan.region[2],
            changed_rect: None,
            region: private.then_some(plan.region),
            windows: plan.windows,
            captured: Some(captured),
        };
        self.send(ev::FRAME_META, &meta)?;
        self.frames.push_back((
            seq,
            Mapping {
                region: plan.region,
                frame: size,
            },
        ));
        while self.frames.len() > KEEP_FRAMES {
            self.frames.pop_front();
        }
        if let Some(target) = self.binding() {
            self.send_table(target, seq, plan.region, size)?;
        }
        Ok(true)
    }

    fn send_table(&mut self, target: TargetBinding, seq: u32, region: [f64; 4], size: [u32; 2]) -> Result<(), String> {
        let tree = self.b.ax.tree(target, region, size)?;
        let (elements, truncated) = privacy::element_table(&tree, target, size);
        self.follow_elements(&elements, truncated, &Mapping { region, frame: size });
        if self.last_table.as_ref() == Some(&(elements.clone(), size))
            && let Some((table, _)) = self.tables.back()
        {
            let table = table.clone();
            return self.send(
                ev::AX_ELEMENTS,
                &AxElements {
                    table,
                    frame_seq: seq,
                    frame: size,
                    elements: None,
                    truncated: None,
                    unchanged: Some(true),
                },
            );
        }
        self.table_serial += 1;
        let table = format!("t{}", self.table_serial);
        self.tables.push_back((table.clone(), elements.clone()));
        while self.tables.len() > KEEP_TABLES {
            self.tables.pop_front();
        }
        self.last_table = Some((elements.clone(), size));
        self.send(
            ev::AX_ELEMENTS,
            &AxElements {
                table,
                frame_seq: seq,
                frame: size,
                elements: Some(elements),
                truncated: truncated.then_some(true),
                unchanged: None,
            },
        )
    }

    /// Receive and handle at most one message, and carry on after a `wait`
    /// that is over. Returns early when a `wait` ends before `timeout`.
    pub fn pump(&mut self, timeout: Duration) -> Result<Option<BrainEvent>, String> {
        self.send_draw_events()?;
        self.send_voice()?;
        self.poll_confirm()?;
        // The microphone fills a chunk every 40 ms.
        let timeout = match self.live {
            Live::On { .. } => timeout.min(Duration::from_millis(live::CHUNK_MS)),
            _ => timeout,
        };
        let timeout = if self.asked.is_some() || self.approved.is_some() {
            timeout.min(CONFIRM_POLL)
        } else {
            timeout
        };
        let left = |t: Instant| t.saturating_duration_since(Instant::now());
        let timeout = self.wake.map_or(timeout, |t| timeout.min(left(t)));
        let text = match self.t.recv(timeout)? {
            // Only when nothing has arrived: a stop already sent comes first.
            None => return self.run_queue().map(|_| None),
            Some(Incoming::Binary(b)) => {
                self.play(&b);
                return Ok(None);
            }
            Some(Incoming::Closed) => return Err(closed(self.t.close_reason())),
            Some(Incoming::Text(t)) => t,
        };
        let event = BrainEvent::parse(&text)?;
        self.handle(&event)?;
        Ok(Some(event))
    }

    fn handle(&mut self, event: &BrainEvent) -> Result<(), String> {
        match event {
            BrainEvent::SessionCreated(c) => self.session = Some(c.session.clone()),
            BrainEvent::Label(l) => {
                if matches!(l.label.as_str(), "Paused" | "Listening") {
                    // The task ended. As on macOS, what is left never runs and
                    // nothing stays held; the brain forgets its holds here too.
                    self.queue.clear();
                    self.wake = None;
                    self.release_input();
                    self.withdraw_confirm();
                    self.approved = None;
                }
                self.labels.push(l.label.clone());
            }
            BrainEvent::Say(s) => self.said.push(s.text.clone()),
            BrainEvent::Error(e) => self.log.push(format!("brain error {}: {}", e.code, e.message)),
            BrainEvent::Commands(c) => {
                self.queue.extend(c.cmds.iter().cloned());
                self.run_queue()?;
            }
            BrainEvent::ConfirmRequest(r) if self.confirmer.is_some() && !self.stopped => {
                // One at a time: a question still open was never answered.
                self.answer_confirm(false)?;
                let seconds = confirm_wait(r.countdown_s);
                self.asked = Some((r.confirm_id.clone(), Instant::now() + Duration::from_secs(seconds)));
                self.log.push(format!("confirm asked: {}", r.summary));
                // Drawings are above every window: none may hide or relabel
                // the question. `put` refuses new ones until it is answered.
                if let Some(o) = &self.b.overlay {
                    lock(&o.store()).clear(false);
                    o.wake();
                }
                if let Some(ui) = self.confirmer.as_mut() {
                    ui.ask(&Question {
                        id: r.confirm_id.clone(),
                        kind: "confirm",
                        text: r.summary.clone(),
                        seconds,
                    });
                }
            }
            BrainEvent::ConfirmRequest(r) => {
                let approved = self.cfg.confirm == ConfirmPolicy::Approve && !self.stopped;
                self.log.push(format!("confirm {:?}: {}", approved, r.summary));
                self.send(
                    ev::CONFIRM_REPLY,
                    &ConfirmReply {
                        confirm_id: r.confirm_id.clone(),
                        approved,
                    },
                )?;
            }
            BrainEvent::AxQuery(q) => {
                // Only the bound target's elements; without one, nothing (no other app is read).
                let (elements, frame) = match (self.binding(), self.frames.back().map(|(_, m)| *m)) {
                    (Some(target), Some(m)) => {
                        let tree = self.b.ax.tree(target, m.region, m.frame)?;
                        (privacy::element_table(&tree, target, m.frame).0, Some(m.frame))
                    }
                    _ => (Vec::new(), None),
                };
                let app = match &self.cfg.scope {
                    CaptureScope::Private { name, .. } => Some(name.clone()),
                    CaptureScope::FullScreen { .. } => None,
                };
                self.send(
                    ev::AX_RESULT,
                    &AxResult {
                        query_id: q.query_id.clone(),
                        app,
                        elements,
                        frame,
                    },
                )?;
            }
            BrainEvent::LiveState(s) => self.live_state(s)?,
            BrainEvent::LiveActivity(a) => {
                if a.interrupted == Some(true)
                    && let Some(audio) = &mut self.b.audio
                {
                    audio.flush();
                }
            }
            BrainEvent::TaskUpdated(_) | BrainEvent::LiveTranscript(_) | BrainEvent::Other(_) => {}
        }
        Ok(())
    }

    /// Show confirmations to the user with `ui` instead of answering them by
    /// `cfg.confirm`.
    pub fn set_confirmer(&mut self, ui: Box<dyn Confirmer>) {
        self.confirmer = Some(ui);
    }

    /// The user's answer to the open confirmation, or no once its time is up.
    fn poll_confirm(&mut self) -> Result<(), String> {
        if let Some((_, since)) = &self.approved {
            return if self.hands_off() || since.elapsed() >= HANDS_OFF_MAX {
                self.answer_confirm(true)
            } else {
                Ok(())
            };
        }
        let Some((id, deadline)) = &self.asked else {
            return Ok(());
        };
        if Instant::now() >= *deadline {
            return self.answer_confirm(false);
        }
        match self.confirmer.as_mut().and_then(|ui| ui.poll(id)) {
            Some(true) if self.cfg.mode == Mode::Drive => {
                self.approved = self.withdraw_confirm().map(|id| (id, Instant::now()));
                Ok(())
            }
            Some(approved) => self.answer_confirm(approved),
            None => Ok(()),
        }
    }

    /// The user has not touched the mouse or the keyboard for a moment.
    fn hands_off(&self) -> bool {
        self.last_user.is_none_or(|t| t.elapsed() >= HANDS_OFF)
    }

    /// Drive mode, before the task starts: wait until the user's hands are
    /// off the mouse and the keyboard, `HANDS_OFF_MAX` at most.
    pub fn wait_hands_off(&mut self) -> Result<(), String> {
        let start = Instant::now();
        self.poll_user()?;
        while !self.stopped && !self.hands_off() && start.elapsed() < HANDS_OFF_MAX {
            std::thread::sleep(CONFIRM_POLL);
            self.poll_user()?;
        }
        Ok(())
    }

    /// Answer the open confirmation, if any.
    fn answer_confirm(&mut self, approved: bool) -> Result<(), String> {
        let waiting = self.approved.take().map(|(id, _)| id);
        let Some(confirm_id) = self.withdraw_confirm().or(waiting) else {
            return Ok(());
        };
        let approved = approved && !self.stopped;
        self.log.push(format!("confirm {approved:?}"));
        self.send(ev::CONFIRM_REPLY, &ConfirmReply { confirm_id, approved })
    }

    /// Take the open confirmation off the screen without answering it.
    fn withdraw_confirm(&mut self) -> Option<String> {
        let (id, _) = self.asked.take()?;
        if let Some(ui) = self.confirmer.as_mut() {
            ui.close(&id);
        }
        Some(id)
    }

    /// Run queued commands up to a `wait` that is not over, and send their
    /// results. It never sleeps: frames, queries and stop go on meanwhile.
    fn run_queue(&mut self) -> Result<(), String> {
        while let Some(c) = self.queue.front().cloned() {
            // The user moves first: a takeover or Esc twice since the last
            // command NACKs the rest, which then never run.
            if self.poll_user()? != Decision::Ignore {
                break;
            }
            if let Ok(Line::Wait { ms }) = lines::parse(&c.line)
                && !self.stopped
            {
                let now = Instant::now();
                if now < *self.wake.get_or_insert(now + Duration::from_millis(ms)) {
                    break;
                }
                self.wake = None;
            }
            let result = self.execute(&c);
            self.last_cmd = Some(c.cmd_id.clone());
            self.finished.push(result);
            self.queue.pop_front();
        }
        self.send_results()
    }

    fn send_results(&mut self) -> Result<(), String> {
        if self.finished.is_empty() {
            return Ok(());
        }
        let results = std::mem::take(&mut self.finished);
        self.results.extend(results.iter().cloned());
        self.send(ev::COMMAND_RESULTS, &CommandResults { results })
    }

    fn execute(&mut self, c: &WireCommand) -> CommandResult {
        let outcome = self.run(c);
        let at = self.now();
        match outcome {
            Ok(observed) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: true,
                at,
                error: None,
                observed: Some(observed),
            },
            Err(error) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: false,
                at,
                error: Some(error),
                observed: None,
            },
        }
    }

    fn run(&mut self, c: &WireCommand) -> Result<Value, String> {
        if self.stopped {
            return Err("bad_command: stopped by the user".into());
        }
        if let Some(done) = self.draw(c) {
            return done;
        }
        let line = lines::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        if !line.posts_input() {
            return Ok(json!({ "via": "noop" }));
        }
        // The opened app is gone: say so (the planner can open it again).
        if self
            .acting
            .is_some_and(|t| self.b.probe.start_time(t.pid) != Some(t.start_time))
        {
            self.acting = None;
        }
        let target = self.binding().or(self.acting);
        // `open` needs no target: in a full-screen session it picks one.
        let bound = target.is_some() || matches!(line, Line::Open { .. });
        safety::check_mode(self.cfg.mode, c.mode, self.cfg.drive_consent, bound)?;
        if line.is_element() {
            return self.run_element(c, &line);
        }
        if matches!(&line, Line::Release { key } if key == "all") {
            if self.cfg.mode == Mode::DryRun {
                return Ok(json!({ "via": "dry-run", "planned": ["release all"] }));
            }
            // The brain's own `release all` ends a drag where the pointer is.
            let released = self.release(false);
            return Ok(json!({ "via": "hid-events", "released": released }));
        }
        if let Line::Open { target } = &line {
            return self.open(target);
        }
        let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
        let mapping = self
            .frames
            .iter()
            .find(|(s, _)| *s == seq)
            .map(|(_, m)| *m)
            .ok_or("no_frame_mapping")?;
        let events = plan::plan(&line, &mapping)?;
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned }));
        }
        match self.b.input.post(&events, self.cfg.mode, target) {
            Ok(via) => Ok(json!({ "via": via })),
            Err(e) => {
                // Part of the events may have gone out: let go of anything
                // the agent still holds before reporting the failure.
                let released = self.release_input();
                if !released.is_empty() {
                    self.log.push(format!("released after a failed post: {released:?}"));
                }
                if self.cfg.platform.as_deref() == Some("windows")
                    && self.cfg.mode == Mode::Background
                    && e == "off_target_window"
                    && let Some(hint) = refusal_hint(&events)
                {
                    self.refusals.push(InputRefusal {
                        cmd_id: c.cmd_id.clone(),
                        hint,
                    });
                }
                Err(e)
            }
        }
    }

    /// Let go of every key and button the agent holds (drive mode), as a stop
    /// does: a held mouse button goes back to where it went down first.
    /// Returns the names released; a failure is logged, never fatal.
    pub fn release_input(&mut self) -> Vec<String> {
        self.release(true)
    }

    fn release(&mut self, back: bool) -> Vec<String> {
        if self.cfg.mode.posts_nothing() {
            return Vec::new();
        }
        let res = if back {
            self.b.input.let_go()
        } else {
            self.b.input.release_all()
        };
        match res {
            Ok(names) => names,
            Err(e) => {
                self.log.push(format!("release failed: {e}"));
                Vec::new()
            }
        }
    }

    /// The OS user-input monitor, polled between brain messages and before
    /// every command.
    pub fn set_user_monitor(&mut self, monitor: UserMonitor) {
        self.monitor = Some(monitor);
    }

    /// Feed everything the user did since the last poll to the session.
    /// Returns the strongest decision (KillAll over Interrupt over Ignore).
    pub fn poll_user(&mut self) -> Result<Decision, String> {
        let events = match self.monitor.as_mut() {
            Some(m) => m(),
            None => return Ok(Decision::Ignore),
        };
        let mut strongest = Decision::Ignore;
        for e in events {
            match self.on_user_event(e)? {
                Decision::KillAll => strongest = Decision::KillAll,
                Decision::Interrupt if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                _ => {}
            }
        }
        Ok(strongest)
    }

    /// `open "name"`: no input events. A session with a target app opens only
    /// that app (`Notepad` is `notepad.exe`), which is running already: no
    /// second instance starts, as it would not be the bound one. A full-screen
    /// session opens apps, folders and links, and its input then goes to the
    /// app opened last, as on macOS. In drive mode the app comes to the front,
    /// where the keys go. Dry-run only plans it.
    fn open(&mut self, name: &str) -> Result<Value, String> {
        let app = |s: &str| s.trim().to_lowercase().trim_end_matches(".exe").to_string();
        if let CaptureScope::Private { name: target, .. } = &self.cfg.scope
            && app(name) != app(target)
        {
            return Err("off_target_app".into());
        }
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
        }
        if let Some(target) = self.binding() {
            let visible = self
                .b
                .capture
                .windows()
                .iter()
                .any(|w| w.owner == target && w.on_screen);
            if !visible {
                return Err("open_failed: the shared app has no visible window".into());
            }
            if self.cfg.mode == Mode::Drive {
                self.b.open.bring_to_front(target)?;
            }
            return Ok(json!({ "via": "workspace", "open": OpenKind::App.as_str() }));
        }
        let found = self.b.open.resolve(name)?;
        let drive = self.cfg.mode == Mode::Drive;
        let app = self.b.open.open(&found, drive)?;
        // Drive input goes to what is in front, whichever app that is.
        if !drive && found.kind != OpenKind::Folder {
            // Never the app used before: the next keys are not for it.
            self.acting = app;
        }
        Ok(json!({ "via": "workspace", "open": found.kind.as_str() }))
    }

    /// A line that draws or points, when this client has an overlay: place
    /// it, keep it off password fields, show it. It posts nothing, so it runs in
    /// every mode. None: any other line.
    fn draw(&mut self, c: &WireCommand) -> Option<Result<Value, String>> {
        self.b.overlay.as_ref()?;
        let seq = c.frame_seq.or(c.seq);
        let mapping = self.frames.iter().find(|(s, _)| Some(*s) == seq).map(|(_, m)| *m);
        // Without its frame only lines with no coordinates can run.
        let size = mapping.map_or([u32::MAX; 2], |m| m.frame);
        let show = match draw::parse(&c.line, size, c.element.as_ref().map(|e| e.n))? {
            Ok(show) => show,
            Err(e) => return Some(Err(format!("bad_command: {e}"))),
        };
        Some(self.show(c, show, mapping).map(|()| json!({ "via": "overlay" })))
    }

    fn show(&mut self, c: &WireCommand, show: Show, mapping: Option<Mapping>) -> Result<(), String> {
        let element = match (show.element(), &c.element) {
            (Some(_), Some(r)) => {
                let target = self.binding().ok_or("no_target_app")?;
                let e = self.resolve(target, r)?;
                let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
                let at = element_rect(&e, &m);
                Some((e, at))
            }
            _ => None,
        };
        let spec = match show {
            Show::Draw(spec) => spec,
            Show::Clear => {
                let o = self.b.overlay.as_ref().ok_or("no overlay")?;
                lock(&o.store()).clear(false);
                o.wake();
                return Ok(());
            }
        };
        let o = self.b.overlay.as_ref().ok_or("no overlay")?;
        let has_place = !spec.nums.is_empty() || element.is_some();
        if spec.shape == Shape::Erase && !has_place {
            lock(&o.store()).erase_id(spec.id.as_deref().unwrap_or_default());
            o.wake();
            return Ok(());
        }
        let (display, place) = if let Some((_, r)) = &element {
            let d = geometry::display_at(&o.displays(), geometry::centre(*r)).ok_or("no display")?;
            (d, geometry::place_on(&spec, *r, d.0, d.1))
        } else if has_place {
            let m = mapping.ok_or("no_frame_mapping")?;
            let (x, y) = m.to_global(spec.nums[0], spec.nums[1])?;
            let d = geometry::display_at(&o.displays(), [x, y]).ok_or("no display")?;
            (d, geometry::place(&spec, &m, d.1))
        } else {
            // `answer "..."`: the display the user's pointer is on.
            let at = o.pointer();
            let d = geometry::display_at(&o.displays(), at).ok_or("no display")?;
            let place = Placement {
                rect: [at[0], at[1], 0.0, 0.0],
                points: Vec::new(),
                anchor: at,
            };
            (d, Some(place))
        };
        let place = place.ok_or("no_frame_mapping")?;
        if spec.shape == Shape::Erase {
            lock(&o.store()).erase_area(place.rect);
            o.wake();
            return Ok(());
        }
        self.put(spec, place, display, element.map(|(e, _)| e))
    }

    fn put(
        &mut self,
        spec: Spec,
        place: Placement,
        display: (Rect, f64),
        element: Option<AxElement>,
    ) -> Result<(), String> {
        if self.asked.is_some() {
            return Err("draw_paused: the user is answering a confirmation".into());
        }
        let target = self.binding();
        let o = self.b.overlay.as_mut().ok_or("no overlay")?;
        // A written answer is also part of the reply the caller prints.
        let answer = (spec.shape == Shape::Answer && !spec.text.is_empty()).then(|| spec.text.clone());
        let mut item = Item::new(spec, place, display, o.measure());
        item.element = element;
        if lock(&o.store()).paused() {
            return Err("draw_paused: the user turned drawing off".into());
        }
        let covers = item.covers();
        let area = covers
            .iter()
            .copied()
            .reduce(geometry::union)
            .unwrap_or(item.place.rect);
        let at = geometry::centre(item.place.rect);
        let under = o
            .under(area, at, target)
            .map_err(|e| format!("draw_secure_field: cannot tell whether a password field is there ({e})"))?;
        if under
            .secure
            .iter()
            .any(|f| covers.iter().any(|c| geometry::intersects(*c, *f)))
        {
            return Err("draw_secure_field: never drawn over a password field".into());
        }
        let floating = item.spec.shape == Shape::Answer && item.card_target().is_none();
        {
            let store = o.store();
            let mut store = lock(&store);
            let t = store.now();
            let id = store.add(item, t)?;
            if let Some((window, origin)) = under.window.filter(|_| !floating) {
                store.follow(id, window, origin);
            }
        }
        o.wake();
        self.said.extend(answer);
        Ok(())
    }

    /// Drawings on elements go where the element is now, or with it. A table
    /// cut short does not prove that an element is gone.
    fn follow_elements(&mut self, elements: &[AxElement], truncated: bool, m: &Mapping) {
        let Some(o) = &self.b.overlay else {
            return;
        };
        let store = o.store();
        let mut store = lock(&store);
        let t = store.now();
        let drawn: Vec<(u64, AxElement)> = store
            .items()
            .iter()
            .filter_map(|it| Some((it.id, it.element.clone()?)))
            .collect();
        for (id, old) in drawn {
            let away = |e: &&AxElement| (e.x - old.x).abs() + (e.y - old.y).abs();
            let now = elements.iter().filter(|e| same_element(e, &old)).min_by_key(away);
            if now.is_some() || !truncated {
                store.track_element(id, now.map(|e| (e.clone(), element_rect(e, m))), t);
            }
        }
        drop(store);
        o.wake();
    }

    /// Tell the brain what happened to its drawings.
    fn send_draw_events(&mut self) -> Result<(), String> {
        let Some(o) = &self.b.overlay else {
            return Ok(());
        };
        let events = {
            let store = o.store();
            let mut store = lock(&store);
            let t = store.now();
            store.tick(t);
            store.take_events()
        };
        for e in events {
            if !self.stopped && self.session.is_some() {
                self.send(ev::DRAW_EVENT, &e)?;
            }
        }
        Ok(())
    }

    /// Drawings the user can still see.
    pub fn drawings(&self) -> usize {
        let Some(o) = &self.b.overlay else {
            return 0;
        };
        lock(&o.store()).items().len()
    }

    /// The element a line names, read again: it must still be there with the
    /// same role, name and frame.
    fn resolve(&mut self, target: TargetBinding, r: &ElementRef) -> Result<AxElement, String> {
        let (_, table) = self.tables.iter().find(|(t, _)| *t == r.table).ok_or("stale_target")?;
        let el = table.iter().find(|e| e.n == Some(r.n)).cloned().ok_or("stale_target")?;
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let tree = self.b.ax.tree(target, m.region, m.frame)?;
        let (now, _) = privacy::element_table(&tree, target, m.frame);
        let near = |e: &AxElement| {
            same_element(e, &el)
                && (e.x - el.x).abs() <= 1
                && (e.y - el.y).abs() <= 1
                && (e.w - el.w).abs() <= 1
                && (e.h - el.h).abs() <= 1
        };
        now.into_iter().find(near).ok_or("stale_target".into())
    }

    fn run_element(&mut self, c: &WireCommand, line: &Line) -> Result<Value, String> {
        let target = self.binding().ok_or("no_target_app")?;
        let r = c.element.as_ref().ok_or("bad_command: element line without a table")?;
        let n = match line {
            Line::PressElement { n } | Line::TypeElement { n, .. } | Line::FocusElement { n } => *n,
            _ => unreachable!(),
        };
        if n != r.n {
            return Err("bad_command: element id differs from the table reference".into());
        }
        let current = self.resolve(target, r)?;
        let action = match line {
            Line::PressElement { .. } => AxAction::Press,
            Line::FocusElement { .. } => AxAction::Focus,
            Line::TypeElement { text, .. } => AxAction::Insert(text.clone()),
            _ => unreachable!(),
        };
        if current.enabled == Some(false) && action != AxAction::Focus {
            return Err("element_disabled".into());
        }
        // Background mode must not steal foreground focus (#747): a Focus
        // action (or Press on a text field, which focuses) is refused
        // recoverably so the planner can use coordinates or ask for Drive.
        // Dry-run above already planned it without posting anything.
        if self.cfg.mode == Mode::Background
            && (matches!(action, AxAction::Focus)
                || (matches!(action, AxAction::Press)
                    && matches!(current.role.as_str(), "field" | "combobox" | "document")))
        {
            return Err(
                "background_focus: focusing would steal the foreground in Background mode; use coordinates or Drive mode"
                    .into(),
            );
        }
        let read_back = json!({ "role": current.role, "title": current.title, "label": current.label });
        if self.cfg.mode == Mode::DryRun {
            let verb = match action {
                AxAction::Press => "press",
                AxAction::Focus => "focus",
                AxAction::Insert(_) => "insert",
            };
            return Ok(json!({ "via": "dry-run", "planned": [format!("ax {verb} #{n}")], "element": read_back }));
        }
        let via = self.b.ax.act(target, &current, &action)?;
        Ok(json!({ "via": via, "element": read_back }))
    }

    /// Feed one user input event from the OS monitor. Esc twice stops the
    /// session for good; other user input NACKs what is in flight.
    ///
    /// Takeover follows the macOS client: it applies while commands are in
    /// flight or the agent holds a key or button, and not in background or
    /// guide mode (the user keeps working elsewhere there). Esc twice applies
    /// in every mode. Both let go of whatever the agent holds.
    pub fn on_user_event(&mut self, e: UserEvent) -> Result<Decision, String> {
        if e.tag != safety::EVENT_TAG {
            self.last_user = Some(Instant::now());
        }
        if e.kind == (UserEventKind::KeyDown { escape: true })
            && e.tag != safety::EVENT_TAG
            && let Some(o) = &self.b.overlay
        {
            // One Esc wipes the drawings, and the brain hears it.
            lock(&o.store()).clear(true);
            o.wake();
            self.send_draw_events()?;
        }
        let interrupts = !matches!(self.cfg.mode, Mode::Background | Mode::Guide);
        let busy = interrupts && (!self.queue.is_empty() || !self.b.input.held().is_empty());
        let d = self.arbiter.observe(e, busy);
        let scope = match d {
            Decision::Ignore => return Ok(d),
            Decision::Interrupt => {
                self.taken_over = true;
                NackScope::UserInput
            }
            Decision::KillAll => {
                self.stopped = true;
                // The microphone closes even if the brain cannot be told.
                let _ = self.stop_live();
                self.answer_confirm(false)?;
                NackScope::Escape
            }
        };
        let released = self.release_input();
        self.wake = None;
        let cmd_ids: Vec<String> = self.queue.drain(..).map(|c| c.cmd_id).collect();
        let at = self.now();
        self.finished.extend(cmd_ids.iter().map(|id| CommandResult {
            cmd_id: id.clone(),
            ok: false,
            at,
            error: Some("bad_command: interrupted by the user".into()),
            observed: None,
        }));
        let nack = InputNack {
            scope,
            cmd_ids,
            released,
        };
        self.send(ev::INPUT_NACK, &nack)?;
        self.send_results()?;
        Ok(d)
    }

    /// `client.state` with the pointer and held keys. `frontmost` is the
    /// frontmost app instance; only the target's name is ever sent.
    pub fn send_state(
        &mut self,
        held: Vec<String>,
        pointer: Point,
        frontmost: Option<TargetBinding>,
    ) -> Result<(), String> {
        let state = ClientState {
            held,
            frontmost_app: privacy::frontmost_for_wire(frontmost, &self.cfg.scope),
            pointer,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            ax_focus: None,
        };
        self.send(ev::CLIENT_STATE, &state)
    }

    /// Drive mode: tell the brain what has the keyboard, so its safety gate
    /// knows whether a Space or a Return lands in a text field or on a
    /// button. In a Private session only the bound app's element is named.
    /// Not while commands wait: they would make the report old.
    pub fn report_focus(&mut self) -> Result<(), String> {
        if self.cfg.mode != Mode::Drive || self.stopped || self.session.is_none() || !self.queue.is_empty() {
            return Ok(());
        }
        let binding = self.binding();
        let focus = self.b.ax.focus().filter(|f| binding.is_none_or(|b| b == f.app));
        let (x, y) = self.b.input.pointer().unwrap_or_default();
        let state = ClientState {
            held: self.b.input.held(),
            frontmost_app: privacy::frontmost_for_wire(focus.as_ref().map(|f| f.app), &self.cfg.scope),
            pointer: Point { x, y },
            drive_consent: Some(self.cfg.drive_consent),
            ax_focus: focus.map(|f| AxFocus {
                role: f.role,
                title: f.title,
                context: (!f.context.is_empty()).then_some(f.context),
                after_cmd: self.last_cmd.clone(),
            }),
        };
        self.send(ev::CLIENT_STATE, &state)
    }

    /// The CLI prints these once at exit, after releasing input.
    pub fn refusal_hints(&self) -> impl Iterator<Item = String> + '_ {
        self.refusals.iter().map(|r| format!("{}: {}", r.cmd_id, r.hint))
    }
}

/// Exit, an error or a panic: never leave a key, a button or the microphone on.
impl<T: Transport> Drop for Client<T> {
    fn drop(&mut self) {
        let _ = self.release_input();
        let _ = self.stop_live();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_hint_needs_one_unambiguous_input_family() {
        use crate::lines::parse;
        use crate::plan::plan;
        let m = Mapping {
            region: [0.0, 0.0, 10.0, 10.0],
            frame: [10, 10],
        };
        let planned = |l: &str| plan(&parse(l).unwrap(), &m).unwrap();
        assert_eq!(refusal_hint(&planned("click 1 1")), Some(POINTER_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned(r#"type "x""#)), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("press a")), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("wait 10")), None, "sleeps only");
        assert_eq!(refusal_hint(&[]), None, "nothing to post");
        let mixed = [planned("click 1 1"), planned("press a")].concat();
        assert_eq!(refusal_hint(&mixed), None, "both families: no guess");
    }
}
