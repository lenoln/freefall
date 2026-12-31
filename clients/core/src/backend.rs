//! The OS seams. Each client implements these for its platform; `fakes`
//! implements them for tests on any OS.

use crate::draw::Overlay;
use crate::plan::PlannedEvent;
use crate::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use crate::protocol::{AxElement, DisplayInfo, Mode};

/// One encoded frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The process the pixels came from: Some(binding) for a Private-mode
    /// frame built only from that process's windows, None for full screen.
    pub owner: Option<TargetBinding>,
}

pub trait Capture {
    /// Re-read the display layout before bounds are used for a frame
    /// (#748). Default: no-op for backends that already read live
    /// coordinates (X11) or cannot change (portal snapshots). The session
    /// calls this at the top of every capture cycle.
    fn refresh(&mut self) {}
    fn displays(&self) -> Vec<DisplayInfo>;
    /// `[x, y, w, h]` of a display in global points.
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]>;
    /// Top-level windows with their owning process (for Private mode).
    fn windows(&self) -> Vec<WindowInfo>;
    /// Capture what `plan` allows: its region, masked to `plan.keep` when set.
    /// Windows: Windows.Graphics.Capture (per window in Private mode).
    /// Linux: X11 per-window capture, or the ScreenCast portal on Wayland.
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum AxAction {
    Press,
    Focus,
    Insert(String),
}

/// The element that has the keyboard in the app in front.
#[derive(Debug, Clone, PartialEq)]
pub struct Focus {
    pub app: TargetBinding,
    pub role: String,
    /// Its name, else its nearest named ancestor's; may be empty.
    pub title: String,
    /// The title and text of the dialog it sits in; may be empty.
    pub context: String,
}

pub trait Accessibility {
    /// The bound target's accessibility tree, rects in pixels of the frame
    /// that shows `region` at `frame` size. Reads only that process.
    /// Windows: UI Automation. Linux: AT-SPI.
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String>;
    /// Act on an element without the pointer (invoke, focus, set value).
    /// Returns the `observed.via` value: ax-press, ax-focus, ax-insert, ax-value.
    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String>;
    /// What has the keyboard now, whatever app is in front. None: unknown, a
    /// password field, or the window that shows the user the agent's
    /// questions. Never a value.
    fn focus(&mut self) -> Option<Focus> {
        None
    }
}

pub trait Input {
    /// `input_backend` in session.create.
    fn name(&self) -> &'static str;
    /// Post events. Background mode delivers to `target` only (no pointer
    /// takeover); drive mode posts system input. Returns `observed.via`.
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String>;
    /// Keys and buttons the agent holds down now (`plan::Held::names`). A
    /// backend that posts system input tracks them, leaves them out of its
    /// "user holds a modifier" check, and lets go of them in `release_all`.
    fn held(&self) -> Vec<String> {
        Vec::new()
    }
    /// Where the pointer is, in global points. None: unknown.
    fn pointer(&self) -> Option<(f64, f64)> {
        None
    }
    /// Let go of everything the agent holds; returns what was released. The
    /// session calls it on Esc twice, user takeover, a failed post, `release
    /// all` and exit. A backend whose post fails part way through also
    /// releases before returning the error.
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Let go as a stop does (Esc twice, takeover, a failed post, exit): a
    /// held mouse button first goes back to where it went down
    /// (`Held::let_go_events`), so the control it was dragged onto does not
    /// fire. Backends that hold a button override it.
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_all()
    }
}

/// The microphone and the speaker of Live mode, both 24 kHz mono PCM16 (little
/// endian). Nothing is opened before `listen`, and `close` ends both.
/// Windows: WASAPI.
pub trait Audio {
    /// Open the default microphone.
    fn listen(&mut self) -> Result<(), String>;
    /// What the microphone heard since the last call, in 40 ms chunks. An
    /// error: it went away.
    fn heard(&mut self) -> Result<Vec<Vec<u8>>, String>;
    /// Play after what is already queued. An error: there is no speaker.
    fn play(&mut self, pcm: &[u8]) -> Result<(), String>;
    /// The user spoke over the agent: drop what is still queued.
    fn flush(&mut self);
    fn close(&mut self);
}

/// What `open "name"` resolved to.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenTarget {
    pub kind: OpenKind,
    /// What the OS is asked to open: a path, an app id or a link.
    pub what: String,
    /// How the opened app's process is recognised, so input can go to it.
    pub apps: Vec<AppMatch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenKind {
    App,
    Folder,
    Url,
    Draft,
}

impl OpenKind {
    /// `observed.open` on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            OpenKind::App => "app",
            OpenKind::Folder => "folder",
            OpenKind::Url => "url",
            OpenKind::Draft => "draft",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum AppMatch {
    /// The executable's file stem, case-insensitive.
    Exe(String),
    /// A packaged (Store) app: package name and publisher id.
    Package { name: String, publisher: String },
}

pub trait Opener {
    /// Name to app, plain folder or link. Opens nothing. Errors are the
    /// macOS client's: open_not_found, open_scheme_refused, open_invalid_url.
    fn resolve(&self, name: &str) -> Result<OpenTarget, String>;
    /// Open it. `front` false: without taking the user's focus. True (drive
    /// mode, where keys go to the window in front): in front of the others;
    /// an app whose window does not get there is an error. For an app, the
    /// instance that shows it now; None when its window could not be told.
    fn open(&mut self, target: &OpenTarget, front: bool) -> Result<Option<TargetBinding>, String>;
    /// Bring a running app's window in front of the others (drive mode).
    fn bring_to_front(&mut self, _app: TargetBinding) -> Result<(), String> {
        Err("open_failed: this client cannot bring a window to the front".into())
    }
}

/// A client that cannot open anything yet.
pub struct NoOpener;

impl Opener for NoOpener {
    fn resolve(&self, _: &str) -> Result<OpenTarget, String> {
        Err("bad_command: this client cannot open apps or folders yet".into())
    }
    fn open(&mut self, _: &OpenTarget, _: bool) -> Result<Option<TargetBinding>, String> {
        Err("bad_command: this client cannot open apps or folders yet".into())
    }
}

/// Every OS seam a client needs, boxed so the session is OS-neutral.
pub struct Backends {
    pub capture: Box<dyn Capture>,
    pub ax: Box<dyn Accessibility>,
    pub input: Box<dyn Input>,
    pub probe: Box<dyn ProcessProbe>,
    /// Drawing on screen; None: the client does not send the `draw` capability.
    pub overlay: Option<Box<dyn Overlay>>,
    /// Live voice; None: the client does not send the `live` capability.
    pub audio: Option<Box<dyn Audio>>,
    pub open: Box<dyn Opener>,
}
