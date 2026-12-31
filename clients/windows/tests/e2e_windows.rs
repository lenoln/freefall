//! End to end on a real Windows desktop (the windows-latest runner): the real
//! backends against the Win32 fixture app and the real brain with a scripted
//! fake model. Private mode, background mode: the client reads the fixture's
//! UI Automation tree, the scripted planner types into the Name field and
//! presses the button by element number, and the fixture reports the press.
//! Also: a full-screen frame, the hooks seeing Esc twice, and the client run
//! as Freefall PT runs it: a risky press approved, the same press denied, and
//! an app opened.
//!
//! These inject input and capture the screen, so they only run when
//! FREEFALL_WINDOWS_E2E=1 (CI sets it); elsewhere they return at once. With
//! it set, the Private-mode test needs FREEFALL_PYTHON pointing at a Python
//! with the brain installed, and fails without it rather than skipping.
#![cfg(windows)]

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use freefall_client_core::backend::{Accessibility, AxAction, Capture, Frame};
use freefall_client_core::privacy::{self, AxNode, CapturePlan, CaptureScope, TargetBinding, WindowInfo};
use freefall_client_core::protocol::{AxElement, BrainEvent, DisplayInfo, Mode};
use freefall_client_core::safety::{Decision, InputArbiter};
use freefall_client_core::transport::WsTransport;
use freefall_client_core::{Client, ClientConfig};
use freefall_windows::{CLIENT_NAME, win};

/// What the client gets from the launcher that started the brain.
const OWNER: &str = "e2e0e2e0e2e0e2e0e2e0e2e0e2e0e2e0e2e0e2e0e2e0e2e0e2e0e2e0e2e0e2e0";
const SECRET: &str = "fixture-secret-7f3a";

fn enabled() -> bool {
    if std::env::var("FREEFALL_WINDOWS_E2E").as_deref() != Ok("1") {
        eprintln!("skipped: set FREEFALL_WINDOWS_E2E=1 on a Windows desktop you can give to the test");
        return false;
    }
    true
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

struct Proc(Child);

impl Drop for Proc {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn lines(child: &mut Child) -> Receiver<String> {
    let (tx, rx) = channel();
    let out = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// The real brain with the scripted fake model, reading its replies from `script`.
/// Only called once `enabled()`: with FREEFALL_WINDOWS_E2E=1 a missing
/// FREEFALL_PYTHON fails the test, so a CI step without it cannot pass by
/// skipping.
fn brain(script: &PathBuf) -> (Proc, String) {
    let python = std::env::var("FREEFALL_PYTHON")
        .expect("FREEFALL_WINDOWS_E2E=1 needs FREEFALL_PYTHON: a Python with the brain installed");
    let root = repo();
    let data = root.join(".scratch").join("fake-brain-windows");
    std::fs::create_dir_all(&data).unwrap();
    let mut child = Command::new(python)
        .arg(root.join("clients").join("scripts").join("fake_brain.py"))
        .args(["--provider", "fake:scripted", "--data-dir"])
        .arg(&data)
        .current_dir(&root)
        .env("FREEFALL_FAKE_SCRIPT_FILE", script)
        .env("FREEFALL_OWNER_TOKEN", OWNER)
        .env_remove("OPENAI_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start the fake brain");
    let rx = lines(&mut child);
    let line = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("fake brain printed no port");
    let port = line
        .trim()
        .strip_prefix("PORT ")
        .unwrap_or_else(|| panic!("fake brain said {line:?}"))
        .to_string();
    (Proc(child), format!("ws://127.0.0.1:{port}/v1/session"))
}

struct Fixture {
    _proc: Proc,
    pid: u32,
    out: Receiver<String>,
}

fn fixture() -> Fixture {
    let mut child = Command::new(env!("CARGO_BIN_EXE_freefall-fixture"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the fixture");
    let out = lines(&mut child);
    let ready = out.recv_timeout(Duration::from_secs(10)).expect("fixture not ready");
    let pid = ready
        .strip_prefix("ready pid=")
        .and_then(|p| p.parse().ok())
        .unwrap_or_else(|| panic!("{ready:?}"));
    Fixture {
        _proc: Proc(child),
        pid,
        out,
    }
}

/// Records every tree the real backend returns.
struct RecordingAx {
    inner: Box<dyn Accessibility>,
    trees: Rc<RefCell<Vec<Vec<AxNode>>>>,
    reads: Rc<RefCell<Vec<TargetBinding>>>,
}

impl Accessibility for RecordingAx {
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.reads.borrow_mut().push(target);
        let t = self.inner.tree(target, region, frame)?;
        self.trees.borrow_mut().push(t.clone());
        Ok(t)
    }
    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        self.inner.act(target, element, action)
    }
}

/// Owner, width and height of one captured frame.
type FrameRecord = (Option<TargetBinding>, u32, u32);

/// Records the owner and size of every frame.
struct RecordingCapture {
    inner: Box<dyn Capture>,
    frames: Rc<RefCell<Vec<FrameRecord>>>,
}

impl Capture for RecordingCapture {
    fn displays(&self) -> Vec<DisplayInfo> {
        self.inner.displays()
    }
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        self.inner.display_bounds(display)
    }
    fn windows(&self) -> Vec<WindowInfo> {
        self.inner.windows()
    }
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        let f = self.inner.grab(display, plan)?;
        assert_eq!(&f.jpeg[..2], &[0xFF, 0xD8], "a JPEG");
        self.frames.borrow_mut().push((f.owner, f.width, f.height));
        Ok(f)
    }
}

fn values(nodes: &[AxNode], out: &mut Vec<String>) {
    for n in nodes {
        out.extend(n.value.clone());
        out.extend(n.title.clone());
        out.extend(n.label.clone());
        values(&n.children, out);
    }
}

#[test]
fn private_background_session_types_and_presses_through_ui_automation() {
    if !enabled() {
        return;
    }
    let script = repo().join(".scratch").join("windows-e2e-script.txt");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(&script, "done \"nothing yet\"\n").unwrap();
    let (_brain, url) = brain(&script);
    win::init().unwrap();
    let fx = fixture();

    let deadline = Instant::now() + Duration::from_secs(10);
    let target = loop {
        match win::find_target("freefall-fixture") {
            Ok(t) => break t,
            Err(e) if Instant::now() > deadline => panic!("{e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    assert_eq!(target.pid, fx.pid);

    // A Background session: focus-stealing UIA actions are refused (#747);
    // typing (SetValue) and pressing (Invoke) still run.
    let mut b = win::backends(Some(target), true).unwrap();
    let trees = Rc::new(RefCell::new(Vec::new()));
    let reads = Rc::new(RefCell::new(Vec::new()));
    let frames = Rc::new(RefCell::new(Vec::new()));
    b.ax = Box::new(RecordingAx {
        inner: b.ax,
        trees: trees.clone(),
        reads: reads.clone(),
    });
    b.capture = Box::new(RecordingCapture {
        inner: b.capture,
        frames: frames.clone(),
    });

    let mut cfg = ClientConfig::new(CLIENT_NAME);
    cfg.mode = Mode::Background;
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: target,
        name: "freefall-fixture".into(),
    };
    assert_eq!(cfg.platform.as_deref(), Some("windows"));
    cfg.owner_token = Some(OWNER.into());
    let t = WsTransport::connect(&url, Duration::from_secs(5)).unwrap();
    let mut c = Client::new(cfg, t, b);
    c.start(Duration::from_secs(10)).unwrap();
    assert!(c.capture_once().unwrap(), "first Private-mode frame: {:?}", c.log);

    // Number the elements exactly as the client did, then script the planner.
    let (owner, w, h) = *frames.borrow().last().unwrap();
    assert_eq!(owner, Some(target), "Private-mode frames come from the target only");
    let tree = trees.borrow().last().unwrap().clone();
    let (table, _) = privacy::element_table(&tree, target, [w, h]);
    let field = table
        .iter()
        .find(|e| e.role == "field")
        .unwrap_or_else(|| panic!("no field in {table:?}"));
    let button = table
        .iter()
        .find(|e| e.title.as_deref() == Some("Press me"))
        .unwrap_or_else(|| panic!("no button in {table:?}"));
    assert_eq!(
        table.iter().filter(|e| e.role == "field").count(),
        1,
        "the password field is never listed: {table:?}"
    );
    std::fs::write(
        &script,
        format!(
            "type #{} \"hello from freefall\"\npress #{}\ndone \"typed and pressed\"\n",
            field.n.unwrap(),
            button.n.unwrap()
        ),
    )
    .unwrap();

    c.send_text("fill in the name and press the button").unwrap();
    let deadline = Instant::now() + Duration::from_secs(40);
    let mut last = Instant::now();
    loop {
        assert!(
            Instant::now() < deadline,
            "task did not finish: {:?} {:?}",
            c.results,
            c.log
        );
        if let Some(BrainEvent::TaskUpdated(t)) = c.pump(Duration::from_millis(100)).unwrap()
            && t.state == "done"
        {
            break;
        }
        if last.elapsed() > Duration::from_millis(500) {
            c.capture_once().unwrap();
            last = Instant::now();
        }
    }
    let via: Vec<String> = c
        .results
        .iter()
        .map(|r| r.observed.as_ref().map(|o| o["via"].to_string()).unwrap_or_default())
        .collect();
    assert!(c.results.iter().all(|r| r.ok), "{:?}", c.results);
    assert!(via.iter().any(|v| v.contains("ax-value")), "{via:?}");
    assert!(via.iter().any(|v| v.contains("ax-press")), "{via:?}");
    let pressed = fx
        .out
        .recv_timeout(Duration::from_secs(5))
        .expect("the fixture saw no press");
    assert_eq!(pressed, "pressed name=hello from freefall");

    // Privacy: the secret never left the client, nothing else was read.
    let mut seen = Vec::new();
    for t in trees.borrow().iter() {
        values(t, &mut seen);
    }
    assert!(
        !seen.iter().any(|v| v.contains(SECRET)),
        "the password field was read: {seen:?}"
    );
    assert!(reads.borrow().iter().all(|r| *r == target));
    assert!(frames.borrow().iter().all(|(o, _, _)| *o == Some(target)));
}

/// The element number the client gives the fixture's control `title`.
fn element_number(target: TargetBinding, title: &str) -> u32 {
    let mut b = win::backends(Some(target), true).unwrap();
    let scope = CaptureScope::Private {
        display: 1,
        binding: target,
        name: "freefall-fixture".into(),
    };
    let bounds = b.capture.display_bounds(1).unwrap();
    let plan = privacy::plan_capture(&scope, bounds, &b.capture.windows()).unwrap();
    let f = b.capture.grab(1, &plan).unwrap();
    let size = [f.width, f.height];
    let tree = b.ax.tree(target, plan.region, size).unwrap();
    let (table, _) = privacy::element_table(&tree, target, size);
    table
        .iter()
        .find(|e| e.title.as_deref() == Some(title))
        .and_then(|e| e.n)
        .unwrap_or_else(|| panic!("no {title:?} in {table:?}"))
}

/// Run the client binary the way Freefall PT does (`--ask-parent`): accept
/// the recipients, answer every confirmation with `answer`. Returns whether
/// it exited with 0, and its lines.
fn run_like_the_gui(brain: &str, args: &[&str], answer: &str) -> (bool, Vec<String>) {
    // No consent from an earlier run, and none left behind.
    let home = repo().join(".scratch").join(format!("gui-home-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let mode = if args.contains(&"--mode") {
        &[][..]
    } else {
        &["--mode", "background"]
    };
    let mut child = Command::new(env!("CARGO_BIN_EXE_freefall-windows"))
        .args(["--ask-parent", "--seconds", "40", "--brain", brain])
        .args(mode)
        .args(args)
        .env("USERPROFILE", &home)
        .env("FREEFALL_OWNER_TOKEN", OWNER)
        .env("FREEFALL_OWNER_BRAIN", brain)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start the client");
    let out = lines(&mut child);
    let mut stdin = child.stdin.take().unwrap();
    let mut client = Proc(child);
    let mut seen: Vec<String> = Vec::new();
    // Ends when the client closes its stdout.
    loop {
        let line = match out.recv_timeout(Duration::from_secs(60)) {
            Ok(line) => line,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            Err(e) => panic!("the client went quiet ({e}): {seen:?}"),
        };
        if line.starts_with("ask: ") {
            let id = line
                .split("\"id\":\"")
                .nth(1)
                .and_then(|r| r.split('"').next())
                .unwrap();
            let say = if !line.contains("\"kind\":\"confirm\"") {
                "yes"
            } else {
                answer
            };
            writeln!(stdin, "{id} {say}").unwrap();
        }
        seen.push(line);
    }
    let ok = client.0.wait().unwrap().success();
    let _ = std::fs::remove_dir_all(&home);
    (ok, seen)
}

/// The scripted planner presses the fixture's "Delete notes" button and the
/// user gives `answer`. Returns the run and what the fixture printed.
fn risky_press(answer: &str) -> (bool, Vec<String>, Option<String>) {
    win::init().unwrap();
    let fx = fixture();
    let deadline = Instant::now() + Duration::from_secs(10);
    let target = loop {
        match win::find_target("freefall-fixture") {
            Ok(t) => break t,
            Err(e) if Instant::now() > deadline => panic!("{e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    let script = repo().join(".scratch").join("windows-e2e-risky.txt");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    let n = element_number(target, "Delete notes");
    std::fs::write(&script, format!("press #{n}\n---\ndone \"deleted\"\n")).unwrap();
    let (_brain, url) = brain(&script);
    let (ok, out) = run_like_the_gui(
        &url,
        &["--private", "freefall-fixture", "--text", "delete my notes"],
        answer,
    );
    let consent = out.iter().position(|l| l.contains("\"kind\":\"consent\""));
    let confirm = out.iter().position(|l| l.contains("\"kind\":\"confirm\""));
    assert!(consent.is_some() && consent < confirm, "both were asked: {out:?}");
    assert!(out[confirm.unwrap()].contains("Delete notes"), "{out:?}");
    (ok, out, fx.out.recv_timeout(Duration::from_secs(2)).ok())
}

#[test]
fn a_risky_press_the_user_approves_reaches_the_app() {
    if !enabled() {
        return;
    }
    let (ok, out, fixture) = risky_press("yes");
    assert_eq!(fixture.as_deref(), Some("deleted"), "{out:?}");
    assert!(ok, "{out:?}");
}

#[test]
fn a_risky_press_the_user_denies_never_reaches_the_app() {
    if !enabled() {
        return;
    }
    let (ok, out, fixture) = risky_press("no");
    assert_eq!(fixture, None, "{out:?}");
    assert!(!ok, "a denied task did not finish: {out:?}");
}

#[test]
fn a_request_to_open_an_app_opens_it() {
    if !enabled() {
        return;
    }
    use freefall_client_core::backend::{OpenKind, Opener};
    win::init().unwrap();
    assert!(win::find_target("notepad").is_err(), "Notepad is not open yet");
    let script = repo().join(".scratch").join("windows-e2e-open.txt");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(&script, "done \"unused\"\n").unwrap();
    let (_brain, url) = brain(&script);
    // An instant command: the brain writes the `open` line without a model.
    let (ok, out) = run_like_the_gui(&url, &["--any-app", "--text", "open Notepad"], "no");
    let opened = win::find_target("notepad");
    if let Ok(t) = &opened {
        let _ = Command::new("taskkill")
            .args(["/F", "/PID", &t.pid.to_string()])
            .status();
    }
    assert!(ok, "{out:?}");
    opened.unwrap_or_else(|e| panic!("{e}\n{out:?}"));

    // This computer's own folders and Start menu; nothing is opened here.
    let resolve = |name: &str| win::open::WinOpener.resolve(name);
    assert_eq!(resolve("Desktop").unwrap().kind, OpenKind::Folder);
    assert_eq!(resolve(r"C:\Windows").unwrap().kind, OpenKind::Folder);
    assert!(
        resolve(r"C:\Windows\System32\notepad.exe").is_err(),
        "a file never opens"
    );
    assert!(!win::open::start_apps().is_empty(), "the Start menu has apps");
}

#[test]
fn full_screen_capture_sends_the_primary_display() {
    if !enabled() {
        return;
    }
    // Each step is logged first, so a crash in native code names its call.
    eprintln!("capture e2e: backends");
    win::init().unwrap();
    let mut b = win::backends(None, false).unwrap();
    let bounds = b.capture.display_bounds(1).unwrap();
    eprintln!("capture e2e: display 1 is {bounds:?}, grabbing");
    let plan = privacy::plan_capture(&CaptureScope::FullScreen { display: 1 }, bounds, &[]).unwrap();
    let f = b.capture.grab(1, &plan).unwrap();
    eprintln!("capture e2e: frame {}x{}", f.width, f.height);
    assert_eq!(&f.jpeg[..2], &[0xFF, 0xD8]);
    assert_eq!(f.owner, None);
    assert!(f.width as f64 <= bounds[2] && f.width <= 1920 && f.height > 0);
}

#[test]
fn the_hooks_see_the_users_escape_twice_and_ignore_the_agents() {
    if !enabled() {
        return;
    }
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_ESCAPE,
    };
    let monitor = win::monitor::Monitor::start().unwrap();
    let esc = |extra: usize| {
        let key = |flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_ESCAPE,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: extra,
                },
            },
        };
        let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
        // SAFETY: two initialized keyboard records.
        unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
        std::thread::sleep(Duration::from_millis(50));
    };
    // The agent's own Esc (tagged) twice: ignored.
    esc(freefall_windows::keys::EXTRA_INFO);
    esc(freefall_windows::keys::EXTRA_INFO);
    std::thread::sleep(Duration::from_millis(200));
    let mut a = InputArbiter::new();
    let decisions: Vec<Decision> = monitor.drain().into_iter().map(|e| a.observe(e, true)).collect();
    assert!(!decisions.is_empty(), "the hooks saw nothing");
    assert!(decisions.iter().all(|d| *d == Decision::Ignore), "{decisions:?}");
    // The same keys untagged (as if the user pressed them): Esc twice stops everything.
    esc(0);
    esc(0);
    std::thread::sleep(Duration::from_millis(200));
    let decisions: Vec<Decision> = monitor.drain().into_iter().map(|e| a.observe(e, true)).collect();
    assert!(decisions.contains(&Decision::KillAll), "{decisions:?}");
}

/// The app in front, by process.
fn front_pid() -> u32 {
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: a plain read.
    win::probe::owner_of(unsafe { GetForegroundWindow() }).0
}

/// The client as Freefall PT starts it for "Mouse e teclado": the app the
/// task names comes to the front, where the real keyboard types.
#[test]
fn drive_opens_an_app_in_front_of_the_others() {
    if !enabled() {
        return;
    }
    win::init().unwrap();
    assert!(win::find_target("notepad").is_err(), "Notepad is not open yet");
    let _fx = fixture();
    let script = repo().join(".scratch").join("windows-e2e-drive.txt");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(&script, "done \"unused\"\n").unwrap();
    let (_brain, url) = brain(&script);
    let run = |text: &str| run_like_the_gui(&url, &["--mode", "drive", "--text", text], "no");
    let (ok, out) = run("open Notepad");
    let opened = win::find_target("notepad");
    let front = front_pid();
    if let Ok(t) = &opened {
        let _ = Command::new("taskkill")
            .args(["/F", "/PID", &t.pid.to_string()])
            .status();
    }
    assert!(ok, "{out:?}");
    assert!(out.iter().any(|l| l.contains("\"kind\":\"drive\"")), "{out:?}");
    assert_eq!(opened.map(|t| t.pid), Ok(front), "{out:?}");
}

/// A whole drive task on the real desktop, full screen, with this test in
/// the brain's place: the real pointer clicks the Name field, the real
/// keyboard types Portuguese text, and a click presses the button.
#[test]
fn drive_clicks_and_types_with_the_real_pointer_and_keyboard() {
    if !enabled() {
        return;
    }
    use freefall_client_core::protocol::{encode, ev};
    use freefall_client_core::transport::{Incoming, Transport, mem_pair};
    use serde_json::{Value, json};
    win::init().unwrap();
    let fx = fixture();
    let monitor = win::monitor::Monitor::start().unwrap();
    let mut cfg = ClientConfig::new(CLIENT_NAME);
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    let (client_end, mut brain) = mem_pair();
    let created = json!({"session": "s_1", "brain": "test"});
    brain
        .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
        .unwrap();
    let mut c = Client::new(cfg, client_end, win::backends(None, false).unwrap());
    c.set_user_monitor(Box::new(move || monitor.drain()));
    c.start(Duration::from_secs(5)).unwrap();
    assert!(c.capture_once().unwrap(), "{:?}", c.log);
    let mut scale = None;
    while let Ok(Some(m)) = brain.recv(Duration::from_millis(100)) {
        if let Incoming::Text(t) = m {
            let v: Value = serde_json::from_str(&t).unwrap();
            scale = scale.or(v["data"]["scale"].as_f64());
        }
    }
    let scale = scale.expect("the frame's scale");
    // Points in the fixture's window, which sits at 120,120, in frame pixels.
    let at = |x: f64, y: f64| format!("{} {}", ((120.0 + x) * scale) as i64, ((120.0 + y) * scale) as i64);
    let lines = [
        format!("click {}", at(250.0, 26.0)),
        "type \"olá, São João\"".into(),
        format!("click {}", at(170.0, 128.0)),
    ];
    let cmds: Vec<Value> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| json!({"cmd_id": format!("c{i}"), "line": l, "frame_seq": 1, "mode": "drive"}))
        .collect();
    brain
        .send_text(encode(ev::COMMANDS, Some("s_1"), 1.0, 2, &json!({"cmds": cmds[..2]})))
        .unwrap();
    c.pump(Duration::from_secs(5)).unwrap();
    // What has the keyboard, for the brain's safety gate: named, no value.
    let mut focus = Value::Null;
    wait_for("the focused field", || {
        c.report_focus().unwrap();
        while let Ok(Some(m)) = brain.recv(Duration::from_millis(50)) {
            if let Incoming::Text(t) = m {
                let v: Value = serde_json::from_str(&t).unwrap();
                if v["type"] == json!(ev::CLIENT_STATE) {
                    focus = v["data"]["ax_focus"].clone();
                }
            }
        }
        focus["role"] == json!("field")
    });
    assert_eq!(focus["after_cmd"], json!("c1"));
    assert!(!focus.to_string().contains("João"), "{focus}");
    brain
        .send_text(encode(ev::COMMANDS, Some("s_1"), 2.0, 3, &json!({"cmds": cmds[2..]})))
        .unwrap();
    c.pump(Duration::from_secs(5)).unwrap();
    assert!(
        c.results.len() == 3 && c.results.iter().all(|r| r.ok),
        "{:?}",
        c.results
    );
    assert!(!c.taken_over, "its own input is no takeover");
    let pressed = fx.out.recv_timeout(Duration::from_secs(5)).expect("no press");
    assert_eq!(pressed, "pressed name=olá, São João");
    assert_eq!(front_pid(), fx.pid, "the click brought it to the front");
}

/// Holds, releases and Private mode, straight on the input backend.
#[test]
fn drive_holds_are_tracked_released_and_kept_on_the_target() {
    if !enabled() {
        return;
    }
    use freefall_client_core::plan::PlannedEvent;
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    win::init().unwrap();
    let fx = fixture();
    let deadline = Instant::now() + Duration::from_secs(10);
    let target = loop {
        match win::find_target("freefall-fixture") {
            Ok(t) => break t,
            Err(e) if Instant::now() > deadline => panic!("{e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    assert_eq!(target.pid, fx.pid);
    let mut b = win::backends(Some(target), false).unwrap();
    // SAFETY: reads key state only.
    let lshift_down = || unsafe { GetAsyncKeyState(0xA0) } < 0;

    // Full screen drive: hold shift, then a second post is not blocked by
    // the agent's own shift (the modifier guard leaves it out).
    let hold = [PlannedEvent::KeyDown { key: "shift".into() }];
    assert_eq!(b.input.post(&hold, Mode::Drive, None).unwrap(), "hid-events");
    assert!(lshift_down());
    assert_eq!(b.input.held(), ["shift"]);
    assert!(
        b.input
            .post(&[PlannedEvent::Sleep { ms: 1 }], Mode::Drive, None)
            .is_ok(),
        "own hold is not the user's"
    );
    // Esc twice, takeover and exit all go through release_all.
    assert_eq!(b.input.release_all().unwrap(), ["shift"]);
    assert!(!lshift_down(), "shift is up again");
    assert!(b.input.held().is_empty());

    // Private mode drive: a point far outside the fixture's window is refused
    // before anything is sent (the fixture sits at 120,120, 440x200).
    let away = [
        PlannedEvent::MouseMove { x: 5.0, y: 5.0 },
        PlannedEvent::MouseDown {
            button: freefall_client_core::lines::Button::Left,
        },
    ];
    assert!(
        b.input
            .post(&away, Mode::Drive, Some(target))
            .unwrap_err()
            .contains("off_target_window")
    );
    assert!(b.input.held().is_empty(), "nothing went down");
}

/// The colour of one screen pixel, as the user sees it.
fn screen_pixel(x: i32, y: i32) -> [i32; 3] {
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    // SAFETY: the screen DC is released before returning.
    let c = unsafe {
        let dc = GetDC(None);
        let c = GetPixel(dc, x, y).0;
        ReleaseDC(None, dc);
        c
    };
    [(c & 0xFF) as i32, (c >> 8 & 0xFF) as i32, (c >> 16 & 0xFF) as i32]
}

fn wait_for(what: &str, mut is: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !is() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// A green box around the fixture: painted, see-through, and gone when cleared.
#[test]
fn a_drawing_shows_on_the_screen_takes_no_clicks_inside_and_goes_when_cleared() {
    if !enabled() {
        return;
    }
    use freefall_client_core::draw::{Item, Overlay, Placement, Shape, Spec};
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, WindowFromPoint};
    win::init().unwrap();
    let _fx = fixture();
    let o = win::overlay::WinOverlay::new().unwrap();
    let display = o.displays()[0];
    let spec = Spec {
        color: Some("#00FF00".into()),
        keep: true,
        ..Spec::new(Shape::Box)
    };
    // The box's left edge crosses the fixture's empty lower half.
    let place = Placement {
        rect: [140.0, 280.0, 200.0, 25.0],
        points: vec![[140.0, 280.0], [340.0, 305.0]],
        anchor: [240.0, 292.0],
    };
    let (edge, inside) = ((240, 280), POINT { x: 240, y: 292 });
    // SAFETY: reads which window is where.
    let (front, under) = unsafe { (GetForegroundWindow(), WindowFromPoint(inside)) };
    let before = screen_pixel(edge.0, edge.1);
    let item = Item::new(spec, place, display, o.measure());
    {
        let store = o.store();
        let mut store = store.lock().unwrap();
        let t = store.now();
        store.add(item, t).unwrap();
    }
    o.wake();
    let green = |[r, g, b]: [i32; 3]| g > 200 && r < 90 && b < 90;
    wait_for("the box on the screen", || green(screen_pixel(edge.0, edge.1)));
    // SAFETY: as above.
    let (front_now, under_now) = unsafe { (GetForegroundWindow(), WindowFromPoint(inside)) };
    assert_eq!(front_now, front, "the focus stays where it was");
    assert_eq!(under_now, under, "the inside of a box is still the app's");
    o.store().lock().unwrap().clear(true);
    o.wake();
    wait_for("the screen as before", || screen_pixel(edge.0, edge.1) == before);
}

/// The password field's frame is found before drawing, and only in the app
/// Private mode is bound to.
#[test]
fn the_overlay_finds_the_password_field_under_a_drawing() {
    if !enabled() {
        return;
    }
    use freefall_client_core::draw::Overlay;
    win::init().unwrap();
    let fx = fixture();
    let target = win::find_target("freefall-fixture").unwrap();
    assert_eq!(target.pid, fx.pid);
    let mut o = win::overlay::WinOverlay::new().unwrap();
    // The fixture sits at 120,120; its password field at 100,52 in it.
    let (area, at) = ([200.0, 160.0, 300.0, 60.0], [350.0, 190.0]);
    let found = o.under(area, at, Some(target)).unwrap();
    assert_eq!(found.window.map(|(_, corner)| corner), Some([120.0, 120.0]));
    assert_eq!(found.secure.len(), 1, "{:?}", found.secure);
    let [x, y, w, h] = found.secure[0];
    assert!(
        (x - 221.0).abs() < 4.0 && (y - 173.0).abs() < 4.0 && w > 280.0 && h > 20.0,
        "{:?}",
        found.secure
    );
    let other = TargetBinding {
        start_time: target.start_time + 1,
        ..target
    };
    let none = o.under(area, at, Some(other)).unwrap();
    assert!(none.window.is_none() && none.secure.is_empty());
}

/// The real microphone and speaker. The CI runner may have neither: then the
/// error must say so. What it hears is only counted, never kept.
#[test]
fn live_audio_opens_records_plays_and_closes() {
    if !enabled() {
        return;
    }
    use freefall_client_core::backend::Audio;
    use freefall_client_core::live::CHUNK;
    win::init().unwrap();
    let mut a = win::audio::WinAudio::default();
    assert!(a.heard().unwrap().is_empty(), "nothing is open yet");
    match a.listen() {
        Err(e) => {
            assert!(e.starts_with("microphone: "), "{e}");
            eprintln!("{e}");
        }
        Ok(()) => {
            // A quiet tone, for a desktop whose speaker feeds its microphone.
            let tone: Vec<u8> = (0..CHUNK / 2)
                .flat_map(|n| if n / 30 % 2 == 0 { 2000i16 } else { -2000 }.to_le_bytes())
                .collect();
            let (mut chunks, mut loud) = (0, 0);
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut speaker = Ok(());
            while Instant::now() < deadline {
                if speaker.is_ok() {
                    speaker = a.play(&tone);
                }
                for c in a.heard().unwrap() {
                    assert_eq!(c.len(), CHUNK);
                    chunks += 1;
                    loud += c
                        .chunks_exact(2)
                        .any(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs() > 1000)
                        as u32;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            eprintln!("speaker {speaker:?}, {chunks} chunks heard, {loud} with the tone");
            assert!((25..=60).contains(&chunks), "40 ms each for 2 s, got {chunks}");
            a.flush();
        }
    }
    let t = Instant::now();
    a.close();
    assert!(t.elapsed() < Duration::from_secs(1));
    assert!(a.heard().unwrap().is_empty());
}
