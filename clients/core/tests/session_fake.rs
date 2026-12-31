//! A whole client session against a scripted brain in memory, with the fake
//! OS backends. Nothing on this machine is captured or touched.

use std::time::{Duration, Instant};

use freefall_client_core::backend::{AxAction, Focus, Input};
use freefall_client_core::draw::Under;
use freefall_client_core::fakes::{self, FakeAudio, FakeHandles, FakeOverlay};
use freefall_client_core::live::{CHUNK, Live};
use freefall_client_core::media;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::{AxNode, CaptureScope, TargetBinding};
use freefall_client_core::protocol::*;
use freefall_client_core::safety::{ConfirmPolicy, Decision, UserEvent, UserEventKind};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use freefall_client_core::{Client, ClientConfig};
use serde_json::{Value, json};

const APP: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const T: Duration = Duration::from_millis(200);

struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string()).unwrap();
    }
    /// The next text event from the client (binary frames are returned as `media`).
    fn next(&mut self) -> (String, Value) {
        match self.0.recv(T).unwrap().expect("client sent nothing") {
            Incoming::Text(t) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                (v["type"].as_str().unwrap().to_string(), v["data"].clone())
            }
            Incoming::Binary(b) => {
                let (kind, ts, seq, _) = media::decode(&b).unwrap();
                ("media".into(), json!({"kind": kind as u8, "ts": ts, "seq": seq}))
            }
            Incoming::Closed => panic!("closed"),
        }
    }
    fn expect(&mut self, kind: &str) -> Value {
        let (k, d) = self.next();
        assert_eq!(k, kind, "{d}");
        d
    }
    fn idle(&mut self) -> bool {
        self.0.recv(Duration::from_millis(20)).unwrap().is_none()
    }
}

fn session(mode: Mode, private: bool) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (backends, handles) = fakes::backends(private.then_some(APP));
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = mode;
    if private {
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: APP,
            name: "FixtureApp".into(),
        };
    }
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    let create = brain.expect("session.create");
    assert_eq!(create["mode"], json!(mode.as_str()));
    (c, brain, handles)
}

fn command(brain: &mut Brain, c: &mut Client<MemTransport>, cmds: Value) -> Vec<Value> {
    brain.say("computer.commands", json!({ "cmds": cmds }));
    c.pump(T).unwrap();
    brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone()
}

fn button(title: &str, rect: [i64; 4], enabled: bool) -> AxNode {
    AxNode {
        role: "button".into(),
        title: Some(title.into()),
        enabled,
        owner: Some(APP),
        rect,
        ..Default::default()
    }
}

#[test]
fn frames_say_they_were_captured_after_the_inputs_before_them() {
    // The brain's settle counts a frame captured after a command's `at` as
    // showing that command, even when the frame beats the acknowledgement.
    let (mut c, mut brain, _h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let first = brain.expect("media.frame.meta")["captured"].as_f64().unwrap();
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "click 640 360", "frame_seq": 1, "mode": "dry-run"}]),
    );
    let at = r[0]["at"].as_f64().unwrap();
    assert!(first <= at);
    std::thread::sleep(Duration::from_millis(2));
    assert!(c.capture_once().unwrap());
    let ts = brain.expect("media")["ts"].as_f64().unwrap();
    let captured = brain.expect("media.frame.meta")["captured"].as_f64().unwrap();
    assert!(at < captured && captured <= ts, "{at} < {captured} <= {ts}");
}

#[test]
fn commands_inherit_the_batch_frame_unless_they_name_their_own() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    assert_eq!(brain.expect("media")["seq"], 1);
    brain.expect(ev::FRAME_META);
    let mut send = |batch| {
        brain.say(ev::COMMANDS, batch);
        c.pump(T).unwrap();
        brain.expect(ev::COMMAND_RESULTS)["results"].take()
    };

    let results = send(json!({"frame_seq": 1, "cmds": [
        {"cmd_id": "batch", "line": "click 10 20"},
        {"cmd_id": "legacy", "line": "click 10 20", "seq": 99},
        {"cmd_id": "own", "line": "click 10 20", "frame_seq": 0, "seq": 1}
    ]}));
    assert_eq!(results[0]["ok"], true, "{results}");
    assert_eq!(results[0]["observed"]["planned"][0], "mouse_move 10.5 20.5");
    assert_eq!(results[1]["ok"], true);
    assert_eq!(results[2]["error"], "no_frame_mapping");

    let results = send(json!({"frame_seq": 99, "cmds": [
        {"cmd_id": "override", "line": "click 10 20", "frame_seq": 1},
        {"cmd_id": "unavailable", "line": "click 10 20", "seq": 1}
    ]}));
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["error"], "no_frame_mapping");

    let results = send(json!({"cmds": [
        {"cmd_id": "legacy", "line": "click 10 20", "seq": 1},
        {"cmd_id": "missing", "line": "click 10 20"}
    ]}));
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["error"], "no_frame_mapping");
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn full_screen_dry_run_plans_and_posts_nothing() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    assert_eq!(brain.expect("media")["seq"], json!(1));
    let meta = brain.expect("media.frame.meta");
    assert_eq!((meta["width"].clone(), meta.get("region")), (json!(1280), None));
    assert!(brain.idle(), "no element table without a bound target");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 640 360", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c2", "line": "type \"hello\"", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c3", "line": "say \"hi\"", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c4", "line": "click 640 360", "frame_seq": 99, "mode": "dry-run"},
            {"cmd_id": "c5", "line": "click 640 360", "frame_seq": 1, "mode": "drive"},
            {"cmd_id": "c6", "line": "press #1", "frame_seq": 1, "mode": "dry-run", "element": {"table": "t1", "n": 1}},
        ]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("dry-run"));
    assert_eq!(
        r[0]["observed"]["planned"],
        json!(["mouse_move 640.5 360.5", "mouse_down left", "mouse_up left"])
    );
    assert_eq!(r[1]["observed"]["planned"], json!(["unicode 5 chars"]));
    assert_eq!(r[2]["observed"]["via"], json!("noop"));
    assert_eq!(r[3]["error"], json!("no_frame_mapping"));
    assert!(r[4]["error"].as_str().unwrap().starts_with("bad_command: mode drive"));
    assert_eq!(r[5]["error"], json!("no_target_app"));
    assert!(h.posted.borrow().is_empty(), "dry-run never posts");
    assert!(h.ax_reads.borrow().is_empty(), "no app is read without a target");
}

#[test]
fn confirmations_are_denied_and_queries_never_read_other_apps() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert_eq!(c.cfg.confirm, ConfirmPolicy::Deny);
    brain.say(
        "confirm.request",
        json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "press return (send)", "countdown_s": 60}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k1", "approved": false})
    );
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("ax.result"),
        json!({"query_id": "q1", "app": null, "elements": []})
    );
    assert!(h.ax_reads.borrow().is_empty());
}

#[test]
fn private_background_session_acts_on_the_target_without_the_pointer() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    h.tree.borrow_mut().extend([
        button("Search", [600, 300, 80, 30], true),
        button("Later", [100, 100, 80, 30], false),
    ]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    assert_eq!(meta["region"], json!([92.0, 92.0, 816.0, 516.0]));
    assert_eq!(meta["windows"], json!(1));
    let table = brain.expect("ax.elements");
    assert_eq!(table["table"], json!("t1"));
    assert_eq!(table["elements"][0]["title"], json!("Search"));
    assert_eq!(table["elements"][1]["enabled"], json!(false));
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    assert_eq!(brain.expect("ax.elements")["unchanged"], json!(true));

    let el = |n| json!({"table": "t1", "n": n});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)},
            {"cmd_id": "c2", "line": "type #1 \"Jev\"", "frame_seq": 2, "mode": "background", "element": el(1)},
            {"cmd_id": "c3", "line": "press #2", "frame_seq": 2, "mode": "background", "element": el(2)},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 2, "mode": "background", "element": {"table": "t9", "n": 1}},
            {"cmd_id": "c5", "line": "click 10 10", "frame_seq": 2, "mode": "background"},
        ]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("ax-press"));
    assert_eq!(r[1]["observed"]["via"], json!("ax-insert"));
    assert_eq!(r[2]["error"], json!("element_disabled"));
    assert_eq!(r[3]["error"], json!("stale_target"));
    assert_eq!(r[4]["observed"]["via"], json!("pid-events"));
    assert_eq!(h.acted.borrow().len(), 2);
    assert!(h.posted.borrow().iter().all(|(m, _)| *m == Mode::Background));

    // The element moved: the old table no longer holds.
    h.tree.borrow_mut()[0].rect = [10, 10, 80, 30];
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c6", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)}]),
    );
    assert_eq!(r[0]["error"], json!("stale_target"));
    // Queries answer with the target's elements only.
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    let res = brain.expect("ax.result");
    assert_eq!(res["app"], json!("FixtureApp"));
    assert_eq!(res["elements"].as_array().unwrap().len(), 2);
    assert!(h.ax_reads.borrow().iter().all(|b| *b == APP));
}

#[test]
fn background_refuses_focus_stealing_element_lines_and_says_why() {
    // #747: in Background mode a focus line, or a press on a text field (which
    // focuses it), would pull the target to the front. The client refuses it
    // before the backend is called, and the refusal goes back to the brain as
    // a failed result with a reason, never dropped.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let field = AxNode {
        role: "field".into(),
        title: Some("Name".into()),
        enabled: true,
        owner: Some(APP),
        rect: [300, 400, 200, 30],
        ..Default::default()
    };
    h.tree
        .borrow_mut()
        .extend([button("Search", [600, 300, 80, 30], true), field]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    let table = brain.expect("ax.elements");
    assert_eq!(table["elements"][0]["title"], json!("Search"));
    assert_eq!(table["elements"][1]["role"], json!("field"));

    let el = |n| json!({"table": "t1", "n": n});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "focus #1", "frame_seq": 1, "mode": "background", "element": el(1)},
            {"cmd_id": "c2", "line": "press #2", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c3", "line": "focus #2", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 1, "mode": "background", "element": el(1)},
            {"cmd_id": "c5", "line": "type #2 \"Ada\"", "frame_seq": 1, "mode": "background", "element": el(2)},
        ]),
    );
    assert_eq!(r.len(), 5, "every line gets a result: {r:?}");
    for (i, id) in ["c1", "c2", "c3"].iter().enumerate() {
        assert_eq!(r[i]["cmd_id"], json!(id));
        assert_eq!(r[i]["ok"], json!(false), "{id} is refused: {}", r[i]);
        let why = r[i]["error"].as_str().expect("a refusal carries its reason");
        assert!(why.starts_with("background_focus: "), "{why}");
        assert!(why.contains("Drive mode"), "the reason says what to do instead: {why}");
    }
    // Pressing a button and typing into a field still run in Background.
    assert_eq!(r[3]["observed"]["via"], json!("ax-press"));
    assert_eq!(r[4]["observed"]["via"], json!("ax-insert"));
    let acted = h.acted.borrow();
    assert_eq!(acted.len(), 2, "the refused lines never reached the backend: {acted:?}");
    assert!(acted.iter().all(|(_, a)| *a != AxAction::Focus));
}

#[test]
fn private_capture_stops_for_good_when_the_pid_is_reused() {
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    h.alive.borrow_mut().insert(APP.pid, 999); // same pid, another process
    assert!(!c.capture_once().unwrap());
    h.alive.borrow_mut().insert(APP.pid, APP.start_time);
    assert!(!c.capture_once().unwrap(), "latched");
    assert!(brain.idle(), "nothing sent after the guard tripped");
    assert_eq!(*h.grabs.borrow(), 2);
    assert!(c.log.iter().any(|l| l.contains("pid was reused")));
}

#[test]
fn escape_twice_nacks_and_stops_every_later_command() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    let esc = |t| UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    };
    assert_eq!(c.on_user_event(esc(1.0)).unwrap(), Decision::Ignore);
    assert_eq!(c.on_user_event(esc(1.4)).unwrap(), Decision::KillAll);
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "escape", "cmd_ids": [], "released": []})
    );
    assert!(c.stopped());
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "background"}]),
    );
    assert_eq!(r[0]["ok"], json!(false));
    assert!(h.posted.borrow().is_empty());
    assert!(!c.capture_once().unwrap());
}

#[test]
fn guide_mode_refuses_every_acting_command_and_posts_nothing() {
    let (mut c, mut brain, h) = session(Mode::Guide, true);
    h.tree.borrow_mut().push(button("Search", [600, 300, 80, 30], true));
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    let el = json!({"table": "t1", "n": 1});
    // A brain (buggy or compromised) sending acting lines in guide: every one refused here.
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c2", "line": "press return", "frame_seq": 1},
            {"cmd_id": "c3", "line": "type \"hi\"", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 1, "mode": "guide", "element": el},
            {"cmd_id": "c5", "line": "focus #1", "frame_seq": 1, "mode": "guide", "element": el},
            {"cmd_id": "c6", "line": "scroll 10 10 0 3", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c7", "line": "say \"It is the blue button\"", "frame_seq": 1, "mode": "guide"},
        ]),
    );
    for res in &r[..6] {
        assert_eq!(res["ok"], json!(false), "{res}");
        assert_eq!(res["error"], json!("bad_command: guide mode never acts"), "{res}");
    }
    assert_eq!(r[6]["observed"]["via"], json!("noop"), "say is not input");
    assert!(h.posted.borrow().is_empty(), "nothing posted in guide");
    assert!(h.acted.borrow().is_empty(), "no accessibility action in guide");
}

#[test]
fn windows_private_session_announces_the_selected_display_before_the_first_frame() {
    use freefall_client_core::backend::{Capture, Frame};
    use freefall_client_core::privacy::{CapturePlan, WindowInfo};

    struct Screens(fakes::FakeCapture);

    impl Capture for Screens {
        fn displays(&self) -> Vec<DisplayInfo> {
            let screen = |id, origin| DisplayInfo {
                id,
                origin,
                ..self.0.display.clone()
            };
            vec![
                screen(1, [0.0, 0.0]),
                screen(3, [1280.0, 0.0]),
                screen(7, [-1280.0, -200.0]),
            ]
        }
        fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
            let d = self.displays().into_iter().find(|d| d.id == display)?;
            Some([d.origin[0], d.origin[1], d.width_pt, d.height_pt])
        }
        fn windows(&self) -> Vec<WindowInfo> {
            vec![WindowInfo {
                owner: APP,
                rect: [-1280.0, -200.0, 1280.0, 800.0],
                on_screen: true,
            }]
        }
        fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
            self.0.grab(display, plan)
        }
    }

    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    let (mut backends, h) = fakes::backends(Some(APP));
    backends.capture = Box::new(Screens(fakes::FakeCapture {
        owner: Some(APP),
        ..Default::default()
    }));
    let mut cfg = ClientConfig::new("freefall-windows/0.1");
    cfg.scope = CaptureScope::Private {
        display: 7,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    let create: SessionCreate = serde_json::from_value(brain.expect("session.create")).unwrap();
    assert_eq!(create.displays.iter().map(|d| d.id).collect::<Vec<_>>(), [7, 1, 3]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    assert_eq!(meta["display"], 7);
    assert_eq!(meta["region"], json!([-1280.0, -200.0, 1280.0, 800.0]));
    brain.expect("ax.elements");
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "p", "line": "click 10 10", "frame_seq": 1, "mode": "dry-run"}]),
    );
    assert_eq!(r[0]["observed"]["planned"][0], "mouse_move -1269.5 -189.5");
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn each_capture_cycle_reads_the_live_display_layout() {
    // Public #748: a monitor moved after startup. The session refreshes the
    // layout before it reads bounds, so the frame's region follows the
    // monitor instead of the startup coordinates (Private mode found no
    // target window there before).
    use freefall_client_core::backend::{Capture, Frame};
    use freefall_client_core::privacy::{CapturePlan, WindowInfo};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Moving {
        inner: fakes::FakeCapture,
        /// Where the OS has the monitor now; `live` catches up on refresh.
        os: Rc<Cell<[f64; 2]>>,
        live: [f64; 2],
    }

    impl Capture for Moving {
        fn refresh(&mut self) {
            self.live = self.os.get();
        }
        fn displays(&self) -> Vec<DisplayInfo> {
            vec![DisplayInfo {
                origin: self.live,
                ..self.inner.display.clone()
            }]
        }
        fn display_bounds(&self, _display: u32) -> Option<[f64; 4]> {
            let d = &self.inner.display;
            Some([self.live[0], self.live[1], d.width_pt, d.height_pt])
        }
        fn windows(&self) -> Vec<WindowInfo> {
            // Windows are always read live, as on Windows.
            let o = self.os.get();
            vec![WindowInfo {
                owner: APP,
                rect: [o[0] + 10.0, o[1] + 10.0, 400.0, 300.0],
                on_screen: true,
            }]
        }
        fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
            self.inner.grab(display, plan)
        }
    }

    let os = Rc::new(Cell::new([0.0, 0.0]));
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    let (mut backends, _h) = fakes::backends(Some(APP));
    backends.capture = Box::new(Moving {
        inner: fakes::FakeCapture {
            owner: Some(APP),
            ..Default::default()
        },
        os: os.clone(),
        live: [0.0, 0.0],
    });
    let mut cfg = ClientConfig::new("freefall-windows/0.1");
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert_eq!(
        brain.expect("media.frame.meta")["region"],
        json!([2.0, 2.0, 416.0, 316.0])
    );
    brain.expect("ax.elements");

    // The user moves the monitor 1280 points right and 200 down. The
    // window keeps its place on it; the region (8 points of padding)
    // follows.
    os.set([1280.0, 200.0]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert_eq!(
        brain.expect("media.frame.meta")["region"],
        json!([1282.0, 202.0, 416.0, 316.0])
    );
}

#[test]
fn session_create_carries_the_platform() {
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(
        ClientConfig::new("freefall-windows/0.1"),
        client_end,
        fakes::backends(None).0,
    );
    c.start(Duration::from_secs(1)).unwrap();
    assert_eq!(brain.expect("session.create")["platform"], json!("windows"));
    let (_, mut brain2) = {
        let (client_end, brain_end) = mem_pair();
        let mut b = Brain(brain_end);
        b.say("session.created", json!({"session": "s_2", "brain": "freefall/0.2"}));
        let mut c = Client::new(
            ClientConfig::new("freefall-test/0.1"),
            client_end,
            fakes::backends(None).0,
        );
        c.start(Duration::from_secs(1)).unwrap();
        (c, b)
    };
    assert_eq!(
        brain2.expect("session.create").get("platform"),
        None,
        "absent means macos"
    );
}

fn drive_session() -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (backends, handles) = fakes::backends(None);
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    (c, brain, handles)
}

fn cmd(id: &str, line: &str) -> Value {
    json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "drive"})
}

/// A monitor that hands out one batch of user events per poll, in order.
fn monitor(polls: Vec<Vec<UserEvent>>) -> Box<dyn FnMut() -> Vec<UserEvent>> {
    let mut polls = polls.into_iter();
    Box::new(move || polls.next().unwrap_or_default())
}

const CLICK: UserEvent = UserEvent {
    kind: UserEventKind::MouseDown,
    tag: 0,
    t: 1.0,
};

fn esc(t: f64) -> UserEvent {
    UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    }
}

#[test]
fn escape_twice_releases_what_the_agent_holds() {
    let (mut c, mut brain, h) = drive_session();
    let r = command(
        &mut brain,
        &mut c,
        json!([cmd("c1", "hold control"), cmd("c2", "hold mouse")]),
    );
    assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
    assert_eq!(h.held.borrow().names(), ["control", "mouse_left"]);
    c.on_user_event(esc(1.0)).unwrap();
    // The first Esc while the agent holds keys is already a takeover: it lets go.
    let first = brain.expect("computer.input.nack");
    assert_eq!(first["scope"], json!("user-input"));
    assert_eq!(first["released"], json!(["control", "mouse_left"]));
    assert_eq!(c.on_user_event(esc(1.3)).unwrap(), Decision::KillAll);
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    assert!(h.held.borrow().is_empty());
    let posted = h.posted.borrow();
    let tail: Vec<String> = posted.iter().rev().take(2).map(|(_, e)| e.to_string()).collect();
    assert_eq!(
        tail,
        ["key_up control", "mouse_up left"],
        "button up, then the key, actually posted"
    );
}

#[test]
fn a_stop_mid_drag_lets_go_where_the_button_went_down() {
    // Esc twice, a takeover or exit while the agent drags: letting go over
    // whatever the pointer was dragged onto would fire it.
    let lines = ["move 10 72", "hold mouse", "move 640 360"];
    for stop in ["esc", "exit"] {
        let (mut c, mut brain, h) = drive_session();
        let batch: Vec<Value> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| cmd(&format!("c{i}"), l))
            .collect();
        let r = command(&mut brain, &mut c, json!(batch));
        assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
        let down = h.posted.borrow()[0].1.to_string(); // the move before the button went down
        if stop == "esc" {
            c.on_user_event(esc(1.0)).unwrap();
        } else {
            drop(c);
        }
        let posted = h.posted.borrow();
        let tail: Vec<String> = posted.iter().rev().take(2).rev().map(|(_, e)| e.to_string()).collect();
        assert_eq!(tail, [down.as_str(), "mouse_up left"], "{stop}");
        assert!(h.held.borrow().is_empty());
    }
    // The brain's own `release all` ends the drag where the pointer is.
    let (mut c, mut brain, h) = drive_session();
    let mut batch: Vec<Value> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| cmd(&format!("c{i}"), l))
        .collect();
    batch.push(cmd("c9", "release all"));
    command(&mut brain, &mut c, json!(batch));
    let posted: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(posted.len(), 4, "{posted:?}"); // no move back
    assert_eq!(posted[3], "mouse_up left");
}

#[test]
fn takeover_fires_while_a_batch_runs_and_the_rest_never_runs() {
    let (mut c, mut brain, h) = drive_session();
    // Nothing before c1; the user clicks before c2.
    c.set_user_monitor(monitor(vec![vec![], vec![CLICK]]));
    brain.say(
        "computer.commands",
        json!({"cmds": [cmd("c1", "hold shift"), cmd("c2", "press a"), cmd("c3", "press b")]}),
    );
    c.pump(T).unwrap();
    let nack = brain.expect("computer.input.nack");
    assert_eq!(
        nack,
        json!({"scope": "user-input", "cmd_ids": ["c2", "c3"], "released": ["shift"]})
    );
    let results = brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(results[0]["ok"], json!(true));
    for r in &results[1..] {
        assert_eq!(r["error"], json!("bad_command: interrupted by the user"));
    }
    let keys: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(
        keys,
        ["key_down shift", "key_up shift"],
        "c2 and c3 never posted, shift let go"
    );
}

#[test]
fn escape_twice_mid_batch_stops_before_the_next_command_in_any_mode() {
    // Background: takeover is off, Esc twice still stops the batch at once.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    c.set_user_monitor(monitor(vec![vec![], vec![esc(1.0), esc(1.2)]]));
    let bg = |id: &str, n: u32| json!({"cmd_id": id, "line": format!("click {n} {n}"), "frame_seq": 1, "mode": "background"});
    brain.say(
        "computer.commands",
        json!({"cmds": [bg("c1", 10), bg("c2", 20), bg("c3", 30)]}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "escape", "cmd_ids": ["c2", "c3"], "released": []})
    );
    let results = brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        results.iter().map(|r| r["ok"].as_bool().unwrap()).collect::<Vec<_>>(),
        [true, false, false]
    );
    assert!(c.stopped());
    assert_eq!(h.posted.borrow().len(), 3, "only c1's move, down and up");
    // Every later batch is refused.
    let r = command(&mut brain, &mut c, json!([bg("c4", 40)]));
    assert_eq!(r[0]["error"], json!("bad_command: stopped by the user"));
    assert_eq!(h.posted.borrow().len(), 3);
}

#[test]
fn the_runner_loop_sees_takeover_while_the_agent_holds_a_key() {
    // Between brain messages nothing is in flight; a held key still makes the agent busy.
    let (mut c, mut brain, h) = drive_session();
    command(&mut brain, &mut c, json!([cmd("c1", "hold control")]));
    c.set_user_monitor(monitor(vec![vec![CLICK]]));
    assert_eq!(c.poll_user().unwrap(), Decision::Interrupt);
    assert_eq!(brain.expect("computer.input.nack")["released"], json!(["control"]));
    assert!(h.held.borrow().is_empty());
    // Nothing held, nothing in flight: a click is the user's own business.
    c.set_user_monitor(monitor(vec![vec![CLICK]]));
    assert_eq!(c.poll_user().unwrap(), Decision::Ignore);
}

#[test]
fn background_mode_never_takes_over_but_esc_twice_still_stops() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    c.set_user_monitor(monitor(vec![vec![], vec![CLICK], vec![CLICK]]));
    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c1", "click 10 10"), bg("c2", "click 20 20")]),
    );
    assert!(
        r.iter().all(|r| r["ok"] == json!(true)),
        "the user keeps working elsewhere: {r:?}"
    );
    assert_eq!(h.posted.borrow().len(), 6);
    c.set_user_monitor(monitor(vec![vec![esc(2.0), esc(2.2)]]));
    assert_eq!(c.poll_user().unwrap(), Decision::KillAll);
    assert!(c.stopped());
}

#[test]
fn a_failed_post_releases_and_so_do_release_all_and_exit() {
    let (mut c, mut brain, h) = drive_session();
    // Windows cuts the post short after the first event of `press control+c`.
    *h.fail_after.borrow_mut() = Some(1);
    let r = command(&mut brain, &mut c, json!([cmd("c1", "press control+c")]));
    assert_eq!(r[0]["ok"], json!(false));
    assert!(h.held.borrow().is_empty(), "control was let go");
    assert!(
        h.released.borrow().contains(&vec!["control".to_string()]),
        "{:?}",
        h.released.borrow()
    );
    assert_eq!(h.posted.borrow().last().unwrap().1.to_string(), "key_up control");
    // `release all` lets go of everything.
    command(&mut brain, &mut c, json!([cmd("c2", "hold shift")]));
    let r = command(&mut brain, &mut c, json!([cmd("c3", "release all")]));
    assert_eq!(r[0]["observed"]["released"], json!(["shift"]));
    // Exit (or an error unwinding the client) lets go too.
    command(&mut brain, &mut c, json!([cmd("c4", "hold option")]));
    drop(c);
    assert_eq!(h.released.borrow().last().unwrap(), &vec!["option".to_string()]);
    assert!(h.held.borrow().is_empty());
}

#[test]
fn open_is_planned_in_dry_run_and_never_leaves_the_target() {
    let open = |name: &str, mode: &str| json!([{"cmd_id": "c1", "line": format!("open \"{name}\""), "frame_seq": 1, "mode": mode}]);
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let r = command(&mut brain, &mut c, open("Notepad", "dry-run"));
    assert_eq!(r[0]["observed"], json!({"via": "dry-run", "planned": ["open"]}));
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let r = command(&mut brain, &mut c, open("Notepad", "background"));
    assert_eq!(r[0]["error"], json!("off_target_app"));
    let r = command(&mut brain, &mut c, open("fixtureapp.exe", "background"));
    assert_eq!(r[0]["observed"], json!({"via": "workspace", "open": "app"}));
    assert!(
        h.opened.borrow().is_empty(),
        "the shared app runs already: no second one"
    );
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn a_full_screen_background_session_acts_only_on_the_app_it_opened() {
    let (mut c, mut brain, h) = session(Mode::Background, false);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    let line = |l: &str| json!([{"cmd_id": "c1", "line": l, "frame_seq": 1, "mode": "background"}]);
    let r = command(&mut brain, &mut c, line("type \"hi\""));
    assert_eq!(r[0]["error"], json!("no_target_app"));
    let r = command(&mut brain, &mut c, line("open \"Nothing like it\""));
    assert_eq!(r[0]["error"], json!("open_not_found"));

    *h.open_app.borrow_mut() = Some(APP);
    h.alive.borrow_mut().insert(APP.pid, APP.start_time);
    let r = command(&mut brain, &mut c, line("open \"Notepad\""));
    assert_eq!(r[0]["observed"], json!({"via": "workspace", "open": "app"}));
    let r = command(&mut brain, &mut c, line("type \"hi\""));
    assert_eq!(r[0]["observed"]["via"], json!("pid-events"), "delivered to that app");

    // A folder keeps the app; an app whose window is not known takes it away.
    let r = command(&mut brain, &mut c, line("open \"Downloads\""));
    assert_eq!(r[0]["observed"]["open"], json!("folder"));
    assert_eq!(command(&mut brain, &mut c, line("type \"hi\""))[0]["ok"], json!(true));
    *h.open_app.borrow_mut() = None;
    command(&mut brain, &mut c, line("open \"Notepad\""));
    let r = command(&mut brain, &mut c, line("type \"hi\""));
    assert_eq!(r[0]["error"], json!("no_target_app"));

    // The app exits: its pid may be anyone's next.
    *h.open_app.borrow_mut() = Some(APP);
    command(&mut brain, &mut c, line("open \"Notepad\""));
    h.alive.borrow_mut().clear();
    let r = command(&mut brain, &mut c, line("type \"hi\""));
    assert_eq!(r[0]["error"], json!("no_target_app"));
    assert_eq!(h.opened.borrow().len(), 4);
}

#[test]
fn drive_opens_in_front_and_types_wherever_the_keys_go() {
    let (client_end, brain_end) = mem_pair();
    let (backends, h) = fakes::backends(None);
    let mut cfg = ClientConfig::new("freefall-windows/0.3");
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    let create = brain.expect("session.create");
    assert_eq!(create["drive_consent"], json!(true));
    assert!(create["capabilities"].as_array().unwrap().contains(&json!("open")));
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    *h.open_app.borrow_mut() = Some(APP);
    let r = command(
        &mut brain,
        &mut c,
        json!([cmd("c1", "open \"Notepad\""), cmd("c2", "type \"hi\"")]),
    );
    assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
    assert_eq!(*h.fronted.borrow(), ["Notepad"]);
    // Not bound to the opened app (it is not even alive in the fake probe).
    assert_eq!(r[1]["observed"]["via"], json!("hid-events"));
}

type Shown = std::rc::Rc<std::cell::RefCell<Vec<String>>>;

/// A session whose confirmations go to a parent program: what it was sent,
/// and where its answers go in.
fn asking() -> (Client<MemTransport>, Brain, Shown, std::sync::mpsc::Sender<String>) {
    use freefall_client_core::ask::Parent;
    let (mut c, brain, _) = session(Mode::Background, true);
    let (tx, rx) = std::sync::mpsc::channel();
    let shown = Shown::default();
    let log = shown.clone();
    c.set_confirmer(Box::new(Parent::new(rx, Box::new(move |l| log.borrow_mut().push(l)))));
    (c, brain, shown, tx)
}

fn risky(id: &str, countdown: f64) -> Value {
    json!({"confirm_id": id, "cmd_id": "c1", "summary": "press #2 (button \"Delete\")", "countdown_s": countdown})
}

#[test]
fn the_users_answer_on_screen_is_the_reply_and_nothing_goes_out_before_it() {
    let (mut c, mut brain, shown, tx) = asking();
    for (id, said, approved) in [("k1", "yes", true), ("k2", "no", false)] {
        brain.say("confirm.request", risky(id, 60.0));
        c.pump(T).unwrap();
        assert!(shown.borrow().last().unwrap().contains(id), "{shown:?}");
        c.pump(T).unwrap();
        assert!(brain.idle(), "no answer yet, no reply");
        tx.send("other yes".into()).unwrap();
        c.pump(T).unwrap();
        assert!(brain.idle(), "an answer to another question is not one");
        tx.send(format!("{id} {said}")).unwrap();
        c.pump(T).unwrap();
        assert_eq!(
            brain.expect("confirm.reply"),
            json!({"confirm_id": id, "approved": approved})
        );
        assert_eq!(*shown.borrow().last().unwrap(), format!("ask-closed: {id}"));
    }
}

#[test]
fn silence_esc_twice_and_a_gone_parent_deny() {
    let denied = |brain: &mut Brain, id: &str| {
        assert_eq!(
            brain.expect("confirm.reply"),
            json!({"confirm_id": id, "approved": false})
        );
    };
    // Time is up: a yes that comes too late does not count.
    let (mut c, mut brain, _, tx) = asking();
    brain.say("confirm.request", risky("late", 1.0));
    c.pump(T).unwrap();
    std::thread::sleep(Duration::from_millis(1050));
    tx.send("late yes".into()).unwrap();
    c.pump(T).unwrap();
    denied(&mut brain, "late");

    // Esc twice while the question is open.
    brain.say("confirm.request", risky("esc", 60.0));
    c.pump(T).unwrap();
    let esc = |t| UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    };
    c.on_user_event(esc(1.0)).unwrap();
    assert_eq!(c.on_user_event(esc(1.2)).unwrap(), Decision::KillAll);
    denied(&mut brain, "esc");

    // The window that asks is gone.
    let (mut c, mut brain, _, tx) = asking();
    drop(tx);
    brain.say("confirm.request", risky("gone", 60.0));
    c.pump(T).unwrap();
    c.pump(T).unwrap();
    denied(&mut brain, "gone");

    // The task ended: the question leaves the screen, and no reply is owed.
    let (mut c, mut brain, shown, _tx) = asking();
    brain.say("confirm.request", risky("over", 60.0));
    c.pump(T).unwrap();
    brain.say("computer.label.updated", json!({"label": "Listening"}));
    c.pump(T).unwrap();
    assert_eq!(*shown.borrow().last().unwrap(), "ask-closed: over");
    assert!(brain.idle());
}

#[test]
fn after_a_yes_in_drive_mode_the_action_waits_for_the_users_hand() {
    use freefall_client_core::ask::Parent;
    let mv = |t| UserEvent {
        kind: UserEventKind::MouseMove,
        tag: 0,
        t,
    };
    let (mut c, mut brain, _) = drive_session();
    let (tx, rx) = std::sync::mpsc::channel();
    c.set_confirmer(Box::new(Parent::new(rx, Box::new(|_| {}))));
    brain.say("confirm.request", risky("k1", 60.0));
    c.pump(T).unwrap();
    // The hand that clicked Aprovar still moves: no reply yet.
    c.on_user_event(mv(1.0)).unwrap();
    tx.send("k1 yes".into()).unwrap();
    c.pump(Duration::from_millis(1)).unwrap();
    c.pump(Duration::from_millis(1)).unwrap();
    assert!(brain.idle(), "the hand is still on the mouse");
    std::thread::sleep(Duration::from_millis(520));
    c.pump(Duration::from_millis(1)).unwrap();
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k1", "approved": true})
    );
    // Esc twice in that moment takes the yes back.
    brain.say("confirm.request", risky("k2", 60.0));
    c.pump(T).unwrap();
    c.on_user_event(mv(3.0)).unwrap();
    tx.send("k2 yes".into()).unwrap();
    c.pump(Duration::from_millis(1)).unwrap();
    c.on_user_event(esc(4.0)).unwrap();
    assert_eq!(c.on_user_event(esc(4.2)).unwrap(), Decision::KillAll);
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k2", "approved": false})
    );
}

#[test]
fn client_state_never_names_another_app() {
    let (mut c, mut brain, _) = session(Mode::DryRun, true);
    let other = TargetBinding { pid: 7, start_time: 7 };
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(other)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], Value::Null);
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(APP)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], json!("FixtureApp"));
}

#[test]
fn a_drive_session_names_what_has_the_keyboard_after_the_last_command() {
    let focus = |app| {
        Some(Focus {
            app,
            role: "field".into(),
            title: "Name".into(),
            context: String::new(),
        })
    };
    let other = TargetBinding { pid: 7, start_time: 7 };
    let (mut c, mut brain, h) = session(Mode::Drive, false);
    *h.focus.borrow_mut() = focus(other);
    c.report_focus().unwrap();
    let state = brain.expect("client.state");
    assert_eq!(state["ax_focus"], json!({"role": "field", "title": "Name"}));
    brain.say(
        "computer.commands",
        json!({"cmds": [{"cmd_id": "c1", "line": "say \"a\""}]}),
    );
    c.pump(T).unwrap();
    brain.expect("computer.command.results");
    c.report_focus().unwrap();
    assert_eq!(brain.expect("client.state")["ax_focus"]["after_cmd"], json!("c1"));
    // Unknown is said too, so an older report does not linger.
    *h.focus.borrow_mut() = None;
    c.report_focus().unwrap();
    assert_eq!(brain.expect("client.state")["ax_focus"], Value::Null);

    // A Private session never names another app's element.
    let (mut c, mut brain, h) = session(Mode::Drive, true);
    *h.focus.borrow_mut() = focus(other);
    c.report_focus().unwrap();
    assert_eq!(brain.expect("client.state")["ax_focus"], Value::Null);
    *h.focus.borrow_mut() = focus(APP);
    c.report_focus().unwrap();
    assert_eq!(brain.expect("client.state")["ax_focus"]["title"], json!("Name"));
}

#[test]
fn a_wait_holds_back_later_commands_and_the_session_stays_responsive() {
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let ids = |v: Value| -> Vec<Value> {
        let results = v["results"].as_array().unwrap();
        results.iter().map(|r| r["cmd_id"].clone()).collect()
    };
    let start = Instant::now();
    let line = |id: &str, line: &str| json!({"cmd_id": id, "line": line});
    brain.say(
        "computer.commands",
        json!({"cmds": [line("c1", "say \"a\""), line("c2", "wait 150"), line("c3", "say \"b\"")]}),
    );
    c.pump(T).unwrap();
    assert_eq!(ids(brain.expect("computer.command.results")), ["c1"]);
    // Frames, queries and more commands are handled while it waits.
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    brain.expect("ax.result");
    brain.say("computer.commands", json!({"cmds": [line("c4", "say \"c\"")]}));
    c.pump(T).unwrap();
    assert!(brain.idle(), "c4 keeps its place in the queue");
    while c.results.len() < 4 {
        c.pump(Duration::from_secs(5)).unwrap(); // returns when the wait is over, not after 5 s
    }
    let took = start.elapsed();
    assert!(
        took >= Duration::from_millis(150) && took < Duration::from_secs(3),
        "{took:?}"
    );
    assert_eq!(ids(brain.expect("computer.command.results")), ["c2", "c3", "c4"]);
}

#[test]
fn stop_cuts_a_wait_short_and_drops_what_follows() {
    let batch = json!({"cmds": [cmd("c1", "hold shift"), cmd("c2", "wait 60"), cmd("c3", "press a")]});
    let (mut c, mut brain, h) = drive_session();
    brain.say("computer.commands", batch.clone());
    c.pump(T).unwrap();
    brain.expect("computer.command.results");
    assert_eq!(c.on_user_event(CLICK).unwrap(), Decision::Interrupt);
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "user-input", "cmd_ids": ["c2", "c3"], "released": ["shift"]})
    );
    let refused = brain.expect("computer.command.results")["results"].clone();
    assert_eq!(refused[1]["error"], json!("bad_command: interrupted by the user"));

    // The brain ends the task: nothing is sent back, and Shift comes up.
    brain.say("computer.commands", batch);
    c.pump(T).unwrap();
    brain.expect("computer.command.results");
    brain.say("computer.label.updated", json!({"label": "Paused"}));
    std::thread::sleep(Duration::from_millis(80)); // the wait is over too, but the task ended first
    c.pump(T).unwrap();
    c.pump(Duration::ZERO).unwrap();
    assert!(brain.idle());
    let posted: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    let once = ["key_down shift", "key_up shift"];
    assert_eq!(posted, [once, once].concat(), "never `press a`");
}

/// Accept a move between refusals. Leave input classification to the session.
struct OffTargetInput {
    inner: Box<dyn Input>,
    error: &'static str,
}

impl Input for OffTargetInput {
    fn name(&self) -> &'static str {
        self.inner.name()
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        if matches!(events, [PlannedEvent::MouseMove { .. }]) {
            self.inner.post(events, mode, target)
        } else {
            Err(self.error.into())
        }
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.inner.release_all()
    }
}

fn off_target_session(client: &str, mode: Mode, error: &'static str) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (mut backends, h) = fakes::backends(Some(APP));
    backends.input = Box::new(OffTargetInput {
        inner: backends.input,
        error,
    });
    let mut cfg = ClientConfig::new(client);
    cfg.mode = mode;
    cfg.drive_consent = mode == Mode::Drive;
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    (c, brain, h)
}

#[test]
fn background_off_target_window_refusals_get_distinct_local_hints() {
    let (mut c, mut brain, h) = off_target_session("freefall-windows/0.1", Mode::Background, "off_target_window");
    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            bg("p1", "click 10 20"),
            bg("ok", "move 30 40"),
            bg("k1", r#"type "search words""#),
            bg("k2", "press return"),
            bg("p2", "scroll 20 30 0 1"),
        ]),
    );
    assert_eq!(r.len(), 5);
    for (res, id) in r.iter().zip(["p1", "ok", "k1", "k2", "p2"]) {
        assert_eq!(res["cmd_id"], id);
        assert_eq!(res["ok"], id == "ok");
        if id == "ok" {
            assert_eq!(res["observed"]["via"], "pid-events");
        } else {
            assert_eq!(res["error"], "off_target_window");
            assert!(res.get("observed").is_none());
        }
    }
    let pointer = "Background pointer input refused. Check that the requested point is inside the target window and unobstructed.";
    let keyboard = "Background keyboard/text input refused. Check that the target window is still open and the intended field is selected.";
    assert_eq!(
        c.refusal_hints().collect::<Vec<_>>(),
        [
            format!("p1: {pointer}"),
            format!("k1: {keyboard}"),
            format!("k2: {keyboard}"),
            format!("p2: {pointer}")
        ]
    );
    assert!(c.log.is_empty() && c.said.is_empty());
    assert_eq!(h.posted.borrow().len(), 1);
    assert_eq!(h.released.borrow().len(), 4);
}

#[test]
fn off_target_window_hints_stay_gated_to_exact_windows_background_post_failures() {
    let windows = "freefall-windows/0.1";
    for (client, mode, error) in [
        ("freefall-linux/0.1", Mode::Background, "off_target_window"),
        (windows, Mode::Drive, "off_target_window"),
        (
            windows,
            Mode::Background,
            "off_target_window: the target app is not in front",
        ),
        (windows, Mode::Background, "input: blocked part way (fake)"),
    ] {
        let (mut c, mut brain, _) = off_target_session(client, mode, error);
        let r = command(
            &mut brain,
            &mut c,
            json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1}]),
        );
        assert_eq!(r[0]["error"], error);
        assert!(c.refusal_hints().next().is_none());
    }

    let (mut c, mut brain, _) = off_target_session(windows, Mode::Background, "off_target_window");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 10 10", "frame_seq": 99},
            {"cmd_id": "c2", "line": "press #1", "frame_seq": 1, "element": {"table": "t9", "n": 1}},
        ]),
    );
    assert_eq!(r[0]["error"], "no_frame_mapping");
    assert_eq!(r[1]["error"], "stale_target");
    assert!(c.refusal_hints().next().is_none());

    c.cfg.scope = CaptureScope::FullScreen { display: 1 };
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c3", "line": "press return", "frame_seq": 1}]),
    );
    assert_eq!(r[0]["error"], "no_target_app");
    assert!(c.refusal_hints().next().is_none());
}

/// A session with a drawing layer nobody sees. `under`: what the overlay
/// finds below every drawing.
fn drawing(mode: Mode, private: bool, under: Option<Under>) -> (Client<MemTransport>, Brain, FakeHandles, FakeOverlay) {
    let (client_end, brain_end) = mem_pair();
    let (mut backends, handles) = fakes::backends(private.then_some(APP));
    let overlay = FakeOverlay::default();
    *overlay.under.borrow_mut() = under;
    backends.overlay = Some(Box::new(overlay.clone()));
    let mut cfg = ClientConfig::new("freefall-windows/0.3");
    cfg.mode = mode;
    if private {
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: APP,
            name: "FixtureApp".into(),
        };
    }
    let mut c = Client::new(cfg, client_end, backends);
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    c.start(T).unwrap();
    let create = brain.expect("session.create");
    let caps = create["capabilities"].as_array().unwrap();
    assert!(caps.contains(&json!("draw")));
    assert_eq!(caps.contains(&json!("draw.visible")), !private, "{caps:?}");
    (c, brain, handles, overlay)
}

#[test]
fn draw_lines_show_on_the_overlay_in_every_mode_and_post_nothing() {
    for mode in [Mode::DryRun, Mode::Guide] {
        let (mut c, mut brain, h, o) = drawing(mode, false, Some(Under::default()));
        c.capture_once().unwrap();
        brain.expect("media");
        brain.expect("media.frame.meta");
        let line = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1});
        let r = command(
            &mut brain,
            &mut c,
            json!([
                line("c1", r#"box 100 100 50 40 "Save" @save"#),
                line("c2", "point 300 300 \"here\""),
                line("c3", r##"answer "# Done" "##),
                line("c4", "box 1270 100 50 40"),
                line("c5", "say \"hi\""),
                json!({"cmd_id": "c6", "line": "box 1 1 5 5", "frame_seq": 9}),
                line("c7", "erase @save"),
            ]),
        );
        for i in [0, 1, 2, 6] {
            assert_eq!(r[i]["observed"]["via"], json!("overlay"), "{}", r[i]);
        }
        assert!(r[3]["error"].as_str().unwrap().starts_with("bad_command: box"));
        assert_eq!(r[4]["observed"]["via"], json!("noop"));
        assert_eq!(r[5]["error"], json!("no_frame_mapping"));
        assert_eq!(c.drawings(), 2);
        assert_eq!(o.looks.borrow().as_slice(), [None; 3]);
        assert!(h.posted.borrow().is_empty() && h.ax_reads.borrow().is_empty());
        let r = command(&mut brain, &mut c, json!([line("c8", "clear")]));
        assert_eq!(r[0]["observed"]["via"], json!("overlay"));
        assert_eq!(c.drawings(), 0);
        c.pump(Duration::ZERO).unwrap();
        assert!(brain.idle(), "the model's own clear is not reported back");
    }
}

#[test]
fn nothing_is_drawn_over_a_password_field_or_when_nobody_can_tell() {
    let field = Under {
        window: None,
        secure: vec![[120.0, 120.0, 200.0, 24.0]],
    };
    let (mut c, mut brain, _h, o) = drawing(Mode::Guide, false, Some(field));
    c.capture_once().unwrap();
    brain.expect("media");
    brain.expect("media.frame.meta");
    let lines = json!([
        {"cmd_id": "c1", "line": "box 100 100 50 40", "frame_seq": 1},
        {"cmd_id": "c2", "line": "label 80 125 \"look right\"", "frame_seq": 1},
        {"cmd_id": "c3", "line": "box 100 300 50 40", "frame_seq": 1},
    ]);
    let r = command(&mut brain, &mut c, lines.clone());
    for i in [0, 1] {
        assert!(
            r[i]["error"].as_str().unwrap().starts_with("draw_secure_field"),
            "{}",
            r[i]
        );
    }
    assert_eq!(r[2]["ok"], json!(true));
    *o.under.borrow_mut() = None;
    let r = command(&mut brain, &mut c, lines);
    assert!(r[2]["error"].as_str().unwrap().starts_with("draw_secure_field"));
}

#[test]
fn one_esc_clears_the_drawings_and_the_brain_hears_it() {
    let (mut c, mut brain, _h, _o) = drawing(Mode::Guide, false, Some(Under::default()));
    c.capture_once().unwrap();
    brain.expect("media");
    brain.expect("media.frame.meta");
    let lines = json!([{"cmd_id": "c1", "line": "box 10 10 50 40 @a keep", "frame_seq": 1}]);
    command(&mut brain, &mut c, lines);
    let agents = UserEvent {
        tag: freefall_client_core::safety::EVENT_TAG,
        ..esc(1.0)
    };
    c.on_user_event(agents).unwrap();
    assert_eq!(c.drawings(), 1, "the agent's own Esc clears nothing");
    assert_eq!(c.on_user_event(esc(5.0)).unwrap(), Decision::Ignore);
    assert_eq!(c.drawings(), 0);
    let e = brain.expect("draw.event");
    assert_eq!(e, json!({"kind": "cleared", "ids": ["a"], "by": "user"}));
    assert_eq!(c.on_user_event(esc(5.2)).unwrap(), Decision::KillAll);
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
}

#[test]
fn a_drawing_on_an_element_follows_it_and_goes_with_it() {
    let (mut c, mut brain, h, o) = drawing(Mode::Background, true, Some(Under::default()));
    h.tree.borrow_mut().push(button("Search", [600, 300, 80, 30], true));
    c.capture_once().unwrap();
    for e in ["media", "media.frame.meta", "ax.elements"] {
        brain.expect(e);
    }
    let lines = json!([{"cmd_id": "c1", "line": "box #1 @s keep", "frame_seq": 1, "element": {"table": "t1", "n": 1}}]);
    let r = command(&mut brain, &mut c, lines);
    assert_eq!(r[0]["observed"]["via"], json!("overlay"), "{}", r[0]);
    assert_eq!(
        o.looks.borrow().as_slice(),
        [Some(APP)],
        "Private mode looks at the target only"
    );
    assert!(h.acted.borrow().is_empty());
    let rect = |o: &FakeOverlay| o.store.lock().unwrap().items()[0].place.rect;
    // Frame pixels of the 816x516 region at 92,92 in a 1280x800 frame.
    assert_eq!(rect(&o)[0], 92.0 + 600.0 * 816.0 / 1280.0 - 4.0);
    h.tree.borrow_mut()[0].rect[0] = 200;
    c.capture_once().unwrap();
    assert_eq!(rect(&o)[0], 92.0 + 200.0 * 816.0 / 1280.0 - 4.0);
    h.tree.borrow_mut().clear();
    c.capture_once().unwrap();
    assert_eq!(c.drawings(), 0);
    c.pump(Duration::ZERO).unwrap();
    let e = loop {
        let (kind, data) = brain.next();
        if kind == "draw.event" {
            break data;
        }
    };
    assert_eq!(e, json!({"kind": "dismissed", "ids": ["s"], "by": "client"}));
}

#[test]
fn without_an_overlay_the_client_does_not_say_it_draws() {
    let (client_end, brain_end) = mem_pair();
    let mut c = Client::new(
        ClientConfig::new("freefall-linux/0.3"),
        client_end,
        fakes::backends(None).0,
    );
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    c.start(T).unwrap();
    assert_eq!(brain.expect("session.create")["capabilities"], json!(["ax.query"]));
}

fn talking() -> (Client<MemTransport>, Brain, FakeAudio) {
    let (client_end, brain_end) = mem_pair();
    let audio = FakeAudio::default();
    let mut b = fakes::backends(None).0;
    b.audio = Some(Box::new(audio.clone()));
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(ClientConfig::new("freefall-test/0.1"), client_end, b);
    c.start(Duration::from_secs(1)).unwrap();
    let create = brain.expect("session.create");
    assert_eq!(create["capabilities"], json!(["ax.query", "live", "voice.out"]));
    (c, brain, audio)
}

fn live_on(brain: &mut Brain, c: &mut Client<MemTransport>, provider: &str) -> Result<(), String> {
    brain.say(
        "live.state",
        json!({"on": true, "provider": provider, "fps": 2, "audio_rate": 24000}),
    );
    c.pump(T).map(|_| ())
}

#[test]
fn the_microphone_opens_once_the_brain_says_live_is_on_and_streams_in_order() {
    let (mut c, mut brain, audio) = talking();
    audio.mic.borrow_mut().push(vec![9; CHUNK]);
    c.pump(Duration::ZERO).unwrap();
    assert!(brain.idle(), "nothing is heard without Live");
    c.start_live("gemini-live", false).unwrap();
    assert_eq!(
        brain.expect("live.start"),
        json!({"provider": "gemini-live", "speak": false})
    );
    assert!(!*audio.open.borrow(), "asked is not on");
    // A fallback model of the same company is what the user accepted.
    live_on(&mut brain, &mut c, "gemini-live:gemini-4-live").unwrap();
    assert!(*audio.open.borrow());
    assert_eq!(c.live(), &Live::On { fps: 2.0, speak: false });
    audio.mic.borrow_mut().push(vec![7; CHUNK]);
    c.pump(Duration::ZERO).unwrap();
    for (seq, sample) in [(1, 9), (2, 7)] {
        let Some(Incoming::Binary(b)) = brain.0.recv(T).unwrap() else {
            panic!("no sound")
        };
        let (kind, _, n, pcm) = media::decode(&b).unwrap();
        assert_eq!((kind as u8, n, pcm), (2, seq, &[sample; CHUNK][..]));
    }
}

#[test]
fn another_company_never_gets_the_microphone() {
    let (mut c, mut brain, audio) = talking();
    c.start_live("gemini-live", false).unwrap();
    brain.expect("live.start");
    let e = live_on(&mut brain, &mut c, "openai-realtime:gpt-realtime").unwrap_err();
    assert!(e.contains("instead of"), "{e}");
    assert!(!*audio.open.borrow());
    brain.expect("live.stop");
    // A Live nobody asked for is turned off again.
    live_on(&mut brain, &mut c, "gemini-live:x").unwrap();
    assert!(!*audio.open.borrow());
    brain.expect("live.stop");
}

#[test]
fn the_agent_speaks_only_when_asked_and_stops_when_the_user_talks() {
    for speak in [false, true] {
        let (mut c, mut brain, audio) = talking();
        let voice = media::encode(media::MediaKind::VoiceOut, 1.0, 1, &[1, 0, 2, 0]);
        brain.0.send_binary(voice.clone()).unwrap();
        c.pump(T).unwrap();
        c.start_live("fake:fixture", speak).unwrap();
        live_on(&mut brain, &mut c, "fake:fixture").unwrap();
        brain.0.send_binary(voice).unwrap();
        c.pump(T).unwrap();
        assert_eq!(audio.played.borrow().len(), speak as usize);
        brain.say(
            "live.activity",
            json!({"who": "agent", "active": false, "interrupted": true}),
        );
        c.pump(T).unwrap();
        assert_eq!(*audio.flushed.borrow(), 1);
    }
}

#[test]
fn esc_twice_a_lost_microphone_and_the_brain_all_close_it() {
    let (mut c, mut brain, audio) = talking();
    let start = |c: &mut Client<MemTransport>, brain: &mut Brain| {
        c.start_live("fake:fixture", false).unwrap();
        brain.expect("live.start");
        live_on(brain, c, "fake:fixture").unwrap();
        assert!(*audio.open.borrow());
    };
    start(&mut c, &mut brain);
    brain.say("live.state", json!({"on": false, "error": "live session closed"}));
    c.pump(T).unwrap();
    assert!(!*audio.open.borrow());

    start(&mut c, &mut brain);
    *audio.fail.borrow_mut() = Some("microphone: unplugged".into());
    assert_eq!(c.pump(T).unwrap_err(), "microphone: unplugged");
    assert!(!*audio.open.borrow());
    brain.expect("live.stop");
    *audio.fail.borrow_mut() = None;

    start(&mut c, &mut brain);
    let esc = |t| UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    };
    c.on_user_event(esc(1.0)).unwrap();
    assert!(*audio.open.borrow(), "one Esc is not a stop");
    assert_eq!(c.on_user_event(esc(1.2)).unwrap(), Decision::KillAll);
    assert!(!*audio.open.borrow());
    brain.expect("live.stop");
    assert_eq!(brain.expect("computer.input.nack")["scope"], "escape");
    assert!(c.start_live("fake:fixture", false).is_err());

    // Leaving in any other way closes it too.
    let (mut c, mut brain, audio) = talking();
    c.start_live("fake:fixture", false).unwrap();
    live_on(&mut brain, &mut c, "fake:fixture").unwrap();
    drop(c);
    assert!(!*audio.open.borrow());
}

#[test]
fn no_drawing_covers_an_open_confirmation() {
    use freefall_client_core::ask::Parent;
    let (mut c, mut brain, _h, _o) = drawing(Mode::Guide, false, Some(Under::default()));
    let (tx, rx) = std::sync::mpsc::channel();
    c.set_confirmer(Box::new(Parent::new(rx, Box::new(|_| {}))));
    c.capture_once().unwrap();
    brain.expect("media");
    brain.expect("media.frame.meta");
    let draw = |id: &str| json!([{"cmd_id": id, "line": "box 100 100 50 40 \"Safe\"", "frame_seq": 1}]);
    assert_eq!(command(&mut brain, &mut c, draw("c1"))[0]["ok"], json!(true));
    brain.say("confirm.request", risky("k1", 60.0));
    c.pump(T).unwrap();
    assert_eq!(c.drawings(), 0, "gone when the question opens");
    let r = command(&mut brain, &mut c, draw("c2"));
    assert!(r[0]["error"].as_str().unwrap().starts_with("draw_paused"), "{}", r[0]);
    tx.send("k1 no".into()).unwrap();
    c.pump(T).unwrap();
    brain.expect("confirm.reply");
    assert_eq!(command(&mut brain, &mut c, draw("c3"))[0]["ok"], json!(true));
}

#[test]
fn a_full_screen_background_client_announces_open_drawing_and_live_together() {
    let (client_end, brain_end) = mem_pair();
    let mut b = fakes::backends(None).0;
    b.overlay = Some(Box::new(FakeOverlay::default()));
    b.audio = Some(Box::new(FakeAudio::default()));
    let mut cfg = ClientConfig::new("freefall-windows/0.3");
    cfg.mode = Mode::Background;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    Client::new(cfg, client_end, b).start(T).unwrap();
    assert_eq!(
        brain.expect("session.create")["capabilities"],
        json!(["ax.query", "open", "draw", "draw.visible", "live", "voice.out"])
    );
}
