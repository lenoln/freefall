//! Fake OS backends: a fixture frame, a scripted accessibility tree, an input
//! recorder. They run on any OS and never touch the real screen, pointer or
//! keyboard, so the whole client is testable on a Mac.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::backend::{
    Accessibility, Audio, AxAction, Backends, Capture, Focus, Frame, Input, OpenKind, OpenTarget, Opener,
};
use crate::draw::{Font, Measure, Overlay, Pt, Rect, SharedStore, Under};
use crate::plan::{Held, PlannedEvent};
use crate::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use crate::protocol::{AxElement, DisplayInfo, Mode};

/// 1280x800 JPEG: white, a blue button-sized block in the middle.
pub const FIXTURE_JPEG: &[u8] = include_bytes!("../fixtures/frame.jpg");
pub const FIXTURE_SIZE: [u32; 2] = [1280, 800];

pub struct FakeCapture {
    pub display: DisplayInfo,
    pub windows: Vec<WindowInfo>,
    /// The owner the next frames report (Private mode). None = full screen.
    pub owner: Option<TargetBinding>,
    pub grabs: Rc<RefCell<u32>>,
}

impl FakeCapture {
    pub fn new() -> Self {
        FakeCapture {
            display: DisplayInfo {
                id: 1,
                width_pt: 1280.0,
                height_pt: 800.0,
                scale: 1.0,
                origin: [0.0, 0.0],
            },
            windows: Vec::new(),
            owner: None,
            grabs: Rc::new(RefCell::new(0)),
        }
    }
}

impl Default for FakeCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl Capture for FakeCapture {
    fn displays(&self) -> Vec<DisplayInfo> {
        vec![self.display.clone()]
    }
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
        (display == self.display.id).then_some([
            self.display.origin[0],
            self.display.origin[1],
            self.display.width_pt,
            self.display.height_pt,
        ])
    }
    fn windows(&self) -> Vec<WindowInfo> {
        self.windows.clone()
    }
    fn grab(&mut self, _display: u32, plan: &CapturePlan) -> Result<Frame, String> {
        *self.grabs.borrow_mut() += 1;
        // The fixture stands in for whatever the plan allows; Private-mode
        // frames report the owner the test set.
        let owner = if plan.keep.is_some() { self.owner } else { None };
        Ok(Frame {
            jpeg: FIXTURE_JPEG.to_vec(),
            width: FIXTURE_SIZE[0],
            height: FIXTURE_SIZE[1],
            owner,
        })
    }
}

#[derive(Default)]
pub struct FakeAccessibility {
    pub tree: Rc<RefCell<Vec<AxNode>>>,
    pub acted: Rc<RefCell<Vec<(String, AxAction)>>>,
    pub reads: Rc<RefCell<Vec<TargetBinding>>>,
    pub focus: Rc<RefCell<Option<Focus>>>,
}

impl Accessibility for FakeAccessibility {
    fn tree(&mut self, target: TargetBinding, _region: [f64; 4], _frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.reads.borrow_mut().push(target);
        Ok(self.tree.borrow().clone())
    }
    fn act(&mut self, _target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        let name = element.title.clone().or(element.label.clone()).unwrap_or_default();
        self.acted.borrow_mut().push((name, action.clone()));
        Ok(match action {
            AxAction::Press => "ax-press",
            AxAction::Focus => "ax-focus",
            AxAction::Insert(_) => "ax-insert",
        })
    }
    fn focus(&mut self) -> Option<Focus> {
        self.focus.borrow().clone()
    }
}

/// Records what would be posted and what the agent would hold. `fail_after`
/// makes the next post stop after that many events, like a SendInput call
/// that Windows cuts short; the fake then releases, as a real backend must.
#[derive(Default)]
pub struct FakeInput {
    pub posted: Rc<RefCell<Vec<(Mode, PlannedEvent)>>>,
    pub held: Rc<RefCell<Held>>,
    /// Every release, with what it let go of.
    pub released: Rc<RefCell<Vec<Vec<String>>>>,
    pub fail_after: Rc<RefCell<Option<usize>>>,
}

impl Input for FakeInput {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        assert!(
            !mode.posts_nothing(),
            "dry-run and guide must never reach an input backend"
        );
        let cut = self.fail_after.borrow_mut().take();
        for e in events.iter().take(cut.unwrap_or(usize::MAX)) {
            self.posted.borrow_mut().push((mode, e.clone()));
            self.held.borrow_mut().apply(e);
        }
        if cut.is_some_and(|n| n < events.len()) {
            self.release_all()?;
            return Err("input: blocked part way (fake)".into());
        }
        Ok(if mode == Mode::Background && target.is_some() {
            "pid-events"
        } else {
            "hid-events"
        })
    }
    fn held(&self) -> Vec<String> {
        self.held.borrow().names()
    }
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        let ups = self.held.borrow().release_events();
        self.release_with(ups)
    }
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        let ups = self.held.borrow().let_go_events();
        self.release_with(ups)
    }
}

impl FakeInput {
    fn release_with(&mut self, ups: Vec<PlannedEvent>) -> Result<Vec<String>, String> {
        let names = self.held.borrow().names();
        let mode = self.posted.borrow().last().map(|(m, _)| *m).unwrap_or(Mode::Drive);
        self.posted.borrow_mut().extend(ups.into_iter().map(|e| (mode, e)));
        self.held.borrow_mut().clear();
        self.released.borrow_mut().push(names.clone());
        Ok(names)
    }
}

#[derive(Default, Clone)]
pub struct FakeProbe {
    pub alive: Rc<RefCell<HashMap<u32, u64>>>,
}

impl ProcessProbe for FakeProbe {
    fn start_time(&self, pid: u32) -> Option<u64> {
        self.alive.borrow().get(&pid).copied()
    }
}

/// Every character half as wide as it is high.
pub struct FakeMeasure;

impl Measure for FakeMeasure {
    fn text(&self, text: &str, font: Font, max_width: f64) -> [f64; 2] {
        let mut size: [f64; 2] = [0.0; 2];
        for line in text.split('\n') {
            let w = line.chars().count() as f64 * font.size / 2.0;
            size[0] = size[0].max(w.min(max_width));
            size[1] += (w / max_width).ceil().max(1.0) * font.size * 1.25;
        }
        size
    }
}

/// A drawing layer nobody sees: the store, one 1280x800 display and what the
/// test says is under a drawing.
#[derive(Default, Clone)]
pub struct FakeOverlay {
    pub store: SharedStore,
    pub under: Rc<RefCell<Option<Under>>>,
    /// The app each look was limited to.
    pub looks: Rc<RefCell<Vec<Option<TargetBinding>>>>,
}

impl Overlay for FakeOverlay {
    fn store(&self) -> SharedStore {
        self.store.clone()
    }
    fn displays(&self) -> Vec<(Rect, f64)> {
        vec![([0.0, 0.0, 1280.0, 800.0], 1.0)]
    }
    fn pointer(&self) -> Pt {
        [640.0, 400.0]
    }
    fn measure(&self) -> &dyn Measure {
        &FakeMeasure
    }
    fn under(&mut self, _area: Rect, _at: Pt, target: Option<TargetBinding>) -> Result<Under, String> {
        self.looks.borrow_mut().push(target);
        self.under.borrow().clone().ok_or("no answer (fake)".into())
    }
    fn wake(&self) {}
}

/// Knows one app and one folder, and records what was opened.
#[derive(Default)]
pub struct FakeOpener {
    pub opened: Rc<RefCell<Vec<String>>>,
    /// The instance an opened app gets.
    pub app: Rc<RefCell<Option<TargetBinding>>>,
    /// What was asked to come to the front: a name, or a running app's pid.
    pub fronted: Rc<RefCell<Vec<String>>>,
}

impl Opener for FakeOpener {
    fn resolve(&self, name: &str) -> Result<OpenTarget, String> {
        let kind = match name.to_lowercase().as_str() {
            "notepad" => OpenKind::App,
            "downloads" => OpenKind::Folder,
            _ => return Err("open_not_found".into()),
        };
        Ok(OpenTarget {
            kind,
            what: name.into(),
            apps: Vec::new(),
        })
    }
    fn bring_to_front(&mut self, app: TargetBinding) -> Result<(), String> {
        self.fronted.borrow_mut().push(app.pid.to_string());
        Ok(())
    }
    fn open(&mut self, target: &OpenTarget, front: bool) -> Result<Option<TargetBinding>, String> {
        self.opened.borrow_mut().push(target.what.clone());
        if front {
            self.fronted.borrow_mut().push(target.what.clone());
        }
        Ok(self.app.borrow().filter(|_| target.kind == OpenKind::App))
    }
}

/// Handles to inspect the fakes after they are boxed into `Backends`.
pub struct FakeHandles {
    pub grabs: Rc<RefCell<u32>>,
    pub tree: Rc<RefCell<Vec<AxNode>>>,
    pub acted: Rc<RefCell<Vec<(String, AxAction)>>>,
    pub ax_reads: Rc<RefCell<Vec<TargetBinding>>>,
    /// What has the keyboard, for `client.state`.
    pub focus: Rc<RefCell<Option<Focus>>>,
    pub posted: Rc<RefCell<Vec<(Mode, PlannedEvent)>>>,
    pub held: Rc<RefCell<Held>>,
    pub released: Rc<RefCell<Vec<Vec<String>>>>,
    pub fail_after: Rc<RefCell<Option<usize>>>,
    pub alive: Rc<RefCell<HashMap<u32, u64>>>,
    pub opened: Rc<RefCell<Vec<String>>>,
    pub open_app: Rc<RefCell<Option<TargetBinding>>>,
    pub fronted: Rc<RefCell<Vec<String>>>,
}

/// Never opens a device: tests queue what it hears and read what it played.
#[derive(Clone, Default)]
pub struct FakeAudio {
    pub open: Rc<RefCell<bool>>,
    /// What `listen` and `heard` answer instead, when set.
    pub fail: Rc<RefCell<Option<String>>>,
    pub mic: Rc<RefCell<Vec<Vec<u8>>>>,
    pub played: Rc<RefCell<Vec<Vec<u8>>>>,
    pub flushed: Rc<RefCell<u32>>,
}

impl FakeAudio {
    fn check(&self) -> Result<(), String> {
        self.fail.borrow().clone().map_or(Ok(()), Err)
    }
}

impl Audio for FakeAudio {
    fn listen(&mut self) -> Result<(), String> {
        self.check()?;
        *self.open.borrow_mut() = true;
        Ok(())
    }
    fn heard(&mut self) -> Result<Vec<Vec<u8>>, String> {
        self.check()?;
        Ok(if *self.open.borrow() {
            self.mic.take()
        } else {
            Vec::new()
        })
    }
    fn play(&mut self, pcm: &[u8]) -> Result<(), String> {
        self.played.borrow_mut().push(pcm.to_vec());
        Ok(())
    }
    fn flush(&mut self) {
        *self.flushed.borrow_mut() += 1;
    }
    fn close(&mut self) {
        *self.open.borrow_mut() = false;
    }
}

/// Fake backends. `target` makes the fake capture report frames from that
/// app instance and lists one window for it; it is also alive in the probe.
pub fn backends(target: Option<TargetBinding>) -> (Backends, FakeHandles) {
    let mut capture = FakeCapture::new();
    let probe = FakeProbe::default();
    if let Some(t) = target {
        capture.owner = Some(t);
        capture.windows.push(WindowInfo {
            owner: t,
            rect: [100.0, 100.0, 800.0, 500.0],
            on_screen: true,
        });
        probe.alive.borrow_mut().insert(t.pid, t.start_time);
    }
    let ax = FakeAccessibility::default();
    let input = FakeInput::default();
    let open = FakeOpener::default();
    let handles = FakeHandles {
        grabs: capture.grabs.clone(),
        tree: ax.tree.clone(),
        acted: ax.acted.clone(),
        ax_reads: ax.reads.clone(),
        focus: ax.focus.clone(),
        posted: input.posted.clone(),
        held: input.held.clone(),
        released: input.released.clone(),
        fail_after: input.fail_after.clone(),
        alive: probe.alive.clone(),
        opened: open.opened.clone(),
        open_app: open.app.clone(),
        fronted: open.fronted.clone(),
    };
    (
        Backends {
            capture: Box::new(capture),
            ax: Box::new(ax),
            input: Box::new(input),
            probe: Box::new(probe),
            overlay: None,
            audio: None,
            open: Box::new(open),
        },
        handles,
    )
}
