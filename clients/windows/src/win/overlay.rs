//! Drawing on the screen: one see-through, always-on-top window per drawing,
//! painted with Direct2D and DirectWrite on a thread of its own. What to
//! paint, where, and what a click means is decided in
//! `freefall_client_core::draw`; this only calls Windows.
//!
//! The windows never take the focus, and clicks go through them except on a
//! drawing's own ink, badge, label or card (and always, in Drive mode).
//! Before anything is drawn, the frames of password fields under it are read
//! with UI Automation: only their rectangles, never their names or values.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use freefall_client_core::draw::geometry::{Pt, Rect};
use freefall_client_core::draw::scene::{self, Prim};
use freefall_client_core::draw::{Font, HitPart, Item, Measure, Overlay, Rgba, SharedStore, Store, Under};
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::DrawBy;
use windows::Win32::Foundation::{COLORREF, GlobalFree, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_CUSTOM,
    D2D1_DASH_STYLE_SOLID, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_LINE_JOIN_ROUND, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DCRenderTarget,
    ID2D1Factory, ID2D1PathGeometry, ID2D1SolidColorBrush, ID2D1StrokeStyle,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_METRICS,
    DWriteCreateFactory, IDWriteFactory, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, HBITMAP, HDC, HMONITOR,
    SelectObject,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationCondition,
    TreeScope_Element, TreeScope_Subtree, UIA_BoundingRectanglePropertyId, UIA_IsPasswordPropertyId,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, DispatchMessageW,
    GWL_EXSTYLE, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, HWND_TOPMOST, IDC_ARROW, IsWindow, LoadCursorW,
    MA_NOACTIVATE, MF_SEPARATOR, MF_STRING, MSG, MsgWaitForMultipleObjects, PM_NOREMOVE, PM_REMOVE, PeekMessageW,
    PostThreadMessageW, QS_ALLINPUT, RegisterClassW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, TPM_NONOTIFY, TPM_RETURNCMD, TrackPopupMenu, ULW_ALPHA,
    UpdateLayeredWindow, WM_LBUTTONDOWN, WM_MOUSEACTIVATE, WM_MOUSEWHEEL, WM_NULL, WM_QUIT, WM_RBUTTONUP, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, Interface, PCWSTR, w};
use windows_numerics::Vector2;

use super::probe;
use crate::winlist;

/// While something moves, and while a drawing only waits for the pointer.
const FRAME: Duration = Duration::from_millis(16);
const IDLE: Duration = Duration::from_millis(40);
/// How often followed windows and the display layout are looked at.
const FOLLOW: Duration = Duration::from_millis(125);
/// An app that does not answer cannot hold up the session for long.
const UIA_TIMEOUT_MS: u32 = 1500;
/// One wheel notch in a card, at 96 DPI.
const WHEEL: f64 = 48.0;
const CF_UNICODETEXT: u32 = 13;

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("overlay: {what}: {e}")
}

fn lock(s: &SharedStore) -> std::sync::MutexGuard<'_, Store> {
    s.lock().unwrap_or_else(|p| p.into_inner())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

// --- text -----------------------------------------------------------------

struct Text(IDWriteFactory);

impl Text {
    fn new() -> Result<Text, String> {
        // SAFETY: creates a shared factory, usable from any thread.
        unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
            .map(Text)
            .map_err(err("DirectWrite"))
    }

    fn layout(&self, text: &str, font: Font, w: f64, h: f64) -> windows::core::Result<IDWriteTextLayout> {
        let family = if font.mono { w!("Consolas") } else { w!("Segoe UI") };
        let weight = if font.bold {
            DWRITE_FONT_WEIGHT_SEMI_BOLD
        } else {
            DWRITE_FONT_WEIGHT_NORMAL
        };
        // SAFETY: the strings outlive the calls.
        unsafe {
            let format = self.0.CreateTextFormat(
                family,
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font.size.max(1.0) as f32,
                w!(""),
            )?;
            self.0.CreateTextLayout(&wide(text), &format, w as f32, h as f32)
        }
    }
}

impl Measure for Text {
    fn text(&self, text: &str, font: Font, max_width: f64) -> [f64; 2] {
        let mut m = DWRITE_TEXT_METRICS::default();
        // SAFETY: a valid out pointer.
        let read = self
            .layout(text, font, max_width, 100_000.0)
            .and_then(|l| unsafe { l.GetMetrics(&mut m) });
        match read {
            Ok(()) => [
                (m.widthIncludingTrailingWhitespace as f64).ceil(),
                (m.height as f64).ceil(),
            ],
            // A size to place it by; painting it will fail the same way.
            Err(_) => [max_width.min(font.size * text.chars().count() as f64), font.size * 1.4],
        }
    }
}

// --- displays -------------------------------------------------------------

unsafe extern "system" fn collect(m: HMONITOR, _: HDC, r: *mut RECT, out: LPARAM) -> BOOL {
    let (mut x, mut y) = (96u32, 96u32);
    // SAFETY: `out` is the vector displays() passes, alive for the call; `r` is
    // the monitor's rectangle for the length of the callback.
    unsafe {
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        let (r, out) = (&*r, &mut *(out.0 as *mut Vec<(Rect, f64)>));
        out.push((rect_of(r), x as f64 / 96.0));
    }
    BOOL(1)
}

fn rect_of(r: &RECT) -> Rect {
    [
        r.left as f64,
        r.top as f64,
        (r.right - r.left) as f64,
        (r.bottom - r.top) as f64,
    ]
}

fn displays() -> Vec<(Rect, f64)> {
    let mut found: Vec<(Rect, f64)> = Vec::new();
    // SAFETY: the callback only pushes into `found`, which outlives the call.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(collect), LPARAM(&mut found as *mut _ as isize)) };
    found
}

fn pointer() -> Pt {
    let mut p = POINT::default();
    // SAFETY: a valid out pointer.
    let _ = unsafe { GetCursorPos(&mut p) };
    [p.x as f64, p.y as f64]
}

// --- the session's side ---------------------------------------------------

pub struct WinOverlay {
    store: SharedStore,
    text: Text,
    uia: IUIAutomation,
    password: IUIAutomationCondition,
    frame_only: IUIAutomationCacheRequest,
    thread: u32,
    done: Receiver<()>,
}

impl WinOverlay {
    /// Start the painting thread. COM is initialized by `win::init`.
    pub fn new() -> Result<WinOverlay, String> {
        // SAFETY: plain COM calls on this thread's apartment.
        let (uia, password, frame_only) = unsafe {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation8"))?;
            if let Ok(timed) = uia.cast::<IUIAutomation2>() {
                // Without it a stuck app costs the default wait, nothing else.
                let _ = timed.SetConnectionTimeout(UIA_TIMEOUT_MS);
                let _ = timed.SetTransactionTimeout(UIA_TIMEOUT_MS);
            }
            let password = uia
                .CreatePropertyCondition(UIA_IsPasswordPropertyId, &VARIANT::from(true))
                .map_err(err("condition"))?;
            let only = uia.CreateCacheRequest().map_err(err("cache request"))?;
            only.AddProperty(UIA_BoundingRectanglePropertyId)
                .and_then(|()| only.SetTreeScope(TreeScope_Element))
                .map_err(err("cache request"))?;
            (uia, password, only)
        };
        let store = SharedStore::default();
        let (thread, done) = spawn(store.clone())?;
        Ok(WinOverlay {
            store,
            text: Text::new()?,
            uia,
            password,
            frame_only,
            thread,
            done,
        })
    }

    /// The frames of the password fields in one window.
    fn secure_in(&self, window: isize, out: &mut Vec<Rect>) -> windows::core::Result<()> {
        let (_, root) = probe::owner_of(probe::hwnd(window));
        // SAFETY: reads on a window handle; a closed window is an error.
        unsafe {
            let root = self.uia.ElementFromHandle(probe::hwnd(root))?;
            let found = root.FindAllBuildCache(TreeScope_Subtree, &self.password, &self.frame_only)?;
            for i in 0..found.Length()? {
                out.push(rect_of(&found.GetElement(i)?.CachedBoundingRectangle()?));
            }
        }
        Ok(())
    }
}

impl Overlay for WinOverlay {
    fn store(&self) -> SharedStore {
        self.store.clone()
    }
    fn displays(&self) -> Vec<(Rect, f64)> {
        displays()
    }
    fn pointer(&self) -> Pt {
        pointer()
    }
    fn measure(&self) -> &dyn Measure {
        &self.text
    }

    fn under(&mut self, area: Rect, at: Pt, target: Option<TargetBinding>) -> Result<Under, String> {
        let raws = probe::raw_windows();
        // SAFETY: no preconditions.
        let own = unsafe { GetCurrentProcessId() };
        let (window, read) = winlist::under(&raws, area, at, own, target, &probe::memo_start_time());
        let mut secure = Vec::new();
        for w in read {
            if let Err(e) = self.secure_in(w, &mut secure)
                // Closed since the list was made: nothing of it is left there.
                && unsafe { IsWindow(Some(probe::hwnd(w))) }.as_bool()
            {
                return Err(e.to_string());
            }
        }
        let corner = |h: isize| raws.iter().find(|w| w.hwnd == h).map(|w| (h, corner(w)));
        Ok(Under {
            window: window.and_then(corner),
            secure,
        })
    }

    fn wake(&self) {
        // SAFETY: a thread message with no pointers; a thread that ended refuses it.
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_NULL, WPARAM(0), LPARAM(0));
        }
    }
}

impl Drop for WinOverlay {
    /// The drawings go with the client.
    fn drop(&mut self) {
        // SAFETY: ends the painting thread's loop; it destroys its own windows.
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        let _ = self.done.recv_timeout(Duration::from_secs(1));
    }
}

fn corner(w: &winlist::RawWindow) -> Pt {
    [w.bounds[0] as f64, w.bounds[1] as f64]
}

// --- the painting thread --------------------------------------------------

/// What the user did on a drawing's window, handled between two frames.
enum Did {
    Click,
    Menu,
    Wheel(f64),
}

thread_local! {
    /// Only the painting thread has windows of this class.
    static DID: RefCell<Vec<(isize, Did)>> = const { RefCell::new(Vec::new()) };
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let did = match msg {
        // A click on a drawing leaves the user's app in front.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => Did::Click,
        WM_RBUTTONUP => Did::Menu,
        WM_MOUSEWHEEL => Did::Wheel(((wparam.0 >> 16) & 0xFFFF) as u16 as i16 as f64 / 120.0),
        // SAFETY: default handling for everything else.
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    };
    DID.with_borrow_mut(|d| d.push((hwnd.0 as isize, did)));
    LRESULT(0)
}

/// Its thread id, and a channel that closes when it has cleaned up.
fn spawn(store: SharedStore) -> Result<(u32, Receiver<()>), String> {
    let (ready_tx, ready_rx) = channel::<Result<u32, String>>();
    let (done_tx, done_rx) = channel::<()>();
    std::thread::Builder::new()
        .name("freefall-overlay".into())
        .spawn(move || {
            let _done = done_tx;
            let mut painter = match Painter::new(store) {
                Ok(p) => p,
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            // SAFETY: gives this thread its message queue before anyone posts to it.
            let thread = unsafe {
                let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
                GetCurrentThreadId()
            };
            let _ = ready_tx.send(Ok(thread));
            painter.run();
        })
        .map_err(|e| format!("overlay: {e}"))?;
    let thread = ready_rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "overlay: the painting thread did not start")??;
    Ok((thread, done_rx))
}

/// One drawing's window and what it shows now.
struct Pane {
    hwnd: HWND,
    /// Revision and hover of the last picture, None: paint again.
    shown: Option<(u32, bool)>,
    takes_clicks: bool,
}

impl Drop for Pane {
    fn drop(&mut self) {
        // SAFETY: made by the painting thread, which also drops it.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

struct Painter {
    store: SharedStore,
    text: Text,
    d2d: ID2D1Factory,
    round: ID2D1StrokeStyle,
    dashed: ID2D1StrokeStyle,
    target: Option<ID2D1DCRenderTarget>,
    canvas: Canvas,
    panes: HashMap<u64, Pane>,
    followed: Instant,
}

impl Painter {
    fn new(store: SharedStore) -> Result<Painter, String> {
        // SAFETY: plain factory and window class calls on this thread.
        unsafe {
            let d2d: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).map_err(err("Direct2D"))?;
            let round = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_FLAT,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 10.0,
                dashStyle: D2D1_DASH_STYLE_SOLID,
                dashOffset: 0.0,
            };
            let dashed = D2D1_STROKE_STYLE_PROPERTIES {
                dashStyle: D2D1_DASH_STYLE_CUSTOM,
                ..round
            };
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: GetModuleHandleW(None).map_err(err("module"))?.into(),
                lpszClassName: CLASS,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            // 0 also means that it is registered already: then windows still open.
            RegisterClassW(&wc);
            Ok(Painter {
                store,
                text: Text::new()?,
                round: d2d.CreateStrokeStyle(&round, None).map_err(err("stroke"))?,
                dashed: d2d
                    .CreateStrokeStyle(&dashed, Some(&[4.0, 3.0]))
                    .map_err(err("stroke"))?,
                d2d,
                target: None,
                canvas: Canvas::default(),
                panes: HashMap::new(),
                followed: Instant::now(),
            })
        }
    }

    fn run(&mut self) {
        loop {
            // SAFETY: this thread's own message loop.
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        return;
                    }
                    DispatchMessageW(&msg);
                }
            }
            for (hwnd, did) in DID.take() {
                self.did(hwnd, did);
            }
            let wait = match self.frame() {
                None => u32::MAX, // nothing on screen: sleep until woken
                Some(d) => d.as_millis() as u32,
            };
            // SAFETY: waits for a message or the time.
            unsafe { MsgWaitForMultipleObjects(None, false, wait, QS_ALLINPUT) };
        }
    }

    /// Bring the windows up to date. How long until the next look; None: there
    /// is nothing on screen.
    fn frame(&mut self) -> Option<Duration> {
        let shared = self.store.clone();
        if self.followed.elapsed() >= FOLLOW {
            self.followed = Instant::now();
            // Window queries stay outside the lock: the session needs it too.
            let windows = lock(&shared).windows();
            let now: Vec<(isize, Option<Pt>)> = windows.into_iter().map(|h| (h, origin(h))).collect();
            let screens = displays();
            let mut store = lock(&shared);
            let t = store.now();
            for (h, at) in now {
                store.track(h, at, t);
            }
            if !screens.is_empty() {
                store.set_displays(&screens);
            }
        }
        let (t, items, hit) = {
            let mut store = lock(&shared);
            let t = store.now();
            store.tick(t);
            let hit = store.hit(pointer(), t);
            store.hover = hit.map(|h| h.id);
            (t, store.items().to_vec(), hit)
        };
        let ids: HashSet<u64> = items.iter().map(|it| it.id).collect();
        self.panes.retain(|id, _| ids.contains(id));
        for it in &items {
            let over = hit.is_some_and(|h| h.id == it.id);
            if self.show(it, t, over).is_err() {
                // Tried again on the next frame, with a new target.
                self.target = None;
                if let Some(p) = self.panes.get_mut(&it.id) {
                    p.shown = None;
                }
            }
        }
        if items.is_empty() {
            self.canvas = Canvas::default(); // give the memory back
            return None;
        }
        Some(if items.iter().any(|it| it.animating(t)) {
            FRAME
        } else {
            IDLE
        })
    }

    fn show(&mut self, it: &Item, t: f64, over: bool) -> windows::core::Result<()> {
        if let std::collections::hash_map::Entry::Vacant(slot) = self.panes.entry(it.id) {
            slot.insert(Pane {
                hwnd: open()?,
                shown: None,
                takes_clicks: false,
            });
        }
        let Some(pane) = self.panes.get_mut(&it.id) else {
            return Ok(());
        };
        if pane.takes_clicks != over {
            // SAFETY: our own window.
            unsafe {
                let ex = GetWindowLongPtrW(pane.hwnd, GWL_EXSTYLE);
                let through = WS_EX_TRANSPARENT.0 as isize;
                let ex = if over { ex & !through } else { ex | through };
                SetWindowLongPtrW(pane.hwnd, GWL_EXSTYLE, ex);
            }
            pane.takes_clicks = over;
        }
        let hover = over && it.card.is_none();
        if pane.shown == Some((it.rev, hover)) && !it.animating(t) {
            return Ok(());
        }
        let hwnd = pane.hwnd;
        let prims = scene::scene(it, t, hover);
        self.paint(hwnd, &prims, it.bounds)?;
        if let Some(pane) = self.panes.get_mut(&it.id) {
            // The last frame of an animation is still to come.
            pane.shown = (!it.animating(t)).then_some((it.rev, hover));
        }
        Ok(())
    }

    /// Paint `prims` (global points) on the window, which moves to them.
    fn paint(&mut self, hwnd: HWND, prims: &[Prim], screen: Rect) -> windows::core::Result<()> {
        // Nothing to see yet: one clear pixel.
        let r = scene::extent(prims)
            .and_then(|r| cut(r, screen))
            .unwrap_or([screen[0], screen[1], 1.0, 1.0]);
        let (w, h) = (r[2] as i32, r[3] as i32);
        let dc = self.canvas.fit(w, h)?;
        // SAFETY: Direct2D on this thread; the DC and its bitmap live in `canvas`.
        unsafe {
            let target = match &self.target {
                Some(t) => t.clone(),
                None => {
                    let t = self.d2d.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                        // Its pixels go back to GDI on every frame.
                        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                        ..Default::default()
                    })?;
                    t.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                    self.target.insert(t).clone()
                }
            };
            let part = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            target.BindDC(dc, &part)?;
            target.BeginDraw();
            target.Clear(Some(&D2D1_COLOR_F::default()));
            let pen = Pen {
                target: &target,
                painter: self,
                origin: [r[0], r[1]],
            };
            let drawn = prims.iter().try_for_each(|p| pen.draw(p));
            // Always, or the target stays in a drawing.
            target.EndDraw(None, None)?;
            drawn?;
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&POINT {
                    x: r[0] as i32,
                    y: r[1] as i32,
                }),
                Some(&SIZE { cx: w, cy: h }),
                Some(dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }

    fn did(&mut self, hwnd: isize, did: Did) {
        let Some(id) = self
            .panes
            .iter()
            .find(|(_, p)| p.hwnd.0 as isize == hwnd)
            .map(|(id, _)| *id)
        else {
            return;
        };
        let shared = self.store.clone();
        match did {
            Did::Wheel(notches) => {
                let mut store = lock(&shared);
                let s = store.items().iter().find(|it| it.id == id).map_or(1.0, |it| it.scale);
                store.scroll(id, -notches * WHEEL * s);
            }
            Did::Click => {
                let mut store = lock(&shared);
                let t = store.now();
                let Some(hit) = store.hit(pointer(), t).filter(|h| h.id == id) else {
                    return;
                };
                if hit.part != HitPart::Copy {
                    store.dismiss(id, DrawBy::User);
                    return;
                }
                let Some(text) = store
                    .items()
                    .iter()
                    .find(|it| it.id == id)
                    .map(|it| it.spec.text.clone())
                else {
                    return;
                };
                drop(store);
                if copy(probe::hwnd(hwnd), &text).is_ok() {
                    lock(&shared).mark_copied(id);
                }
            }
            Did::Menu => {
                let window = lock(&shared)
                    .items()
                    .iter()
                    .find(|it| it.id == id)
                    .and_then(|it| it.window);
                let choice = menu(probe::hwnd(hwnd), window.is_some());
                let mut store = lock(&shared);
                match (choice, window) {
                    (ERASE, _) => store.dismiss(id, DrawBy::User),
                    (ERASE_WINDOW, Some(w)) => store.dismiss_window(w, DrawBy::User),
                    (ERASE_ALL, _) => store.clear(true),
                    (PAUSE, _) => store.set_paused(true),
                    _ => {}
                }
            }
        }
    }
}

const CLASS: PCWSTR = w!("FreefallDrawing");

fn open() -> windows::core::Result<HWND> {
    // SAFETY: a window of our own class on this thread.
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS,
            w!("Freefall drawing"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )?;
        // Shown without its picture, a layered window has nothing to see.
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        )
        .inspect_err(|_| {
            let _ = DestroyWindow(hwnd);
        })?;
        Ok(hwnd)
    }
}

/// `r` on whole pixels inside `screen`; None when nothing of it is there.
fn cut(r: Rect, screen: Rect) -> Option<Rect> {
    let (x, y) = (r[0].max(screen[0]).floor(), r[1].max(screen[1]).floor());
    let right = (r[0] + r[2]).min(screen[0] + screen[2]).ceil();
    let bottom = (r[1] + r[3]).min(screen[1] + screen[3]).ceil();
    (right > x && bottom > y).then_some([x, y, right - x, bottom - y])
}

/// The corner of a window drawings follow; None when it is gone or hidden.
fn origin(h: isize) -> Option<Pt> {
    let w = probe::raw_window(probe::hwnd(h));
    w.on_screen().then(|| corner(&w))
}

// --- the picture ----------------------------------------------------------

/// A 32-bit bitmap in a memory DC, kept while drawings are up.
#[derive(Default)]
struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    size: [i32; 2],
}

impl Canvas {
    fn fit(&mut self, w: i32, h: i32) -> windows::core::Result<HDC> {
        if self.size[0] >= w && self.size[1] >= h {
            return Ok(self.dc);
        }
        let size = [self.size[0].max(w), self.size[1].max(h)];
        // SAFETY: the old objects are freed first; the new bitmap is freed on
        // every path (by Drop once it is stored).
        unsafe {
            *self = Canvas::default();
            self.dc = CreateCompatibleDC(None);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size[0],
                    biHeight: -size[1], // top row first
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            self.bitmap = CreateDIBSection(Some(self.dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            SelectObject(self.dc, self.bitmap.into());
        }
        self.size = size;
        Ok(self.dc)
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: only what fit() made; the DC goes first, which lets go of the bitmap.
        unsafe {
            if !self.dc.is_invalid() {
                let _ = DeleteDC(self.dc);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap.into());
            }
        }
    }
}

struct Pen<'a> {
    target: &'a ID2D1DCRenderTarget,
    painter: &'a Painter,
    origin: Pt,
}

impl Pen<'_> {
    fn at(&self, p: Pt) -> Vector2 {
        Vector2 {
            X: (p[0] - self.origin[0]) as f32,
            Y: (p[1] - self.origin[1]) as f32,
        }
    }

    fn rect(&self, r: Rect) -> D2D_RECT_F {
        let (a, b) = (self.at([r[0], r[1]]), self.at([r[0] + r[2], r[1] + r[3]]));
        D2D_RECT_F {
            left: a.X,
            top: a.Y,
            right: b.X,
            bottom: b.Y,
        }
    }

    fn brush(&self, c: Rgba) -> windows::core::Result<ID2D1SolidColorBrush> {
        let c = D2D1_COLOR_F {
            r: c.0,
            g: c.1,
            b: c.2,
            a: c.3,
        };
        // SAFETY: a valid color for the length of the call.
        unsafe { self.target.CreateSolidColorBrush(&c, None) }
    }

    fn shape(&self, pts: &[Pt], filled: bool, closed: bool) -> windows::core::Result<ID2D1PathGeometry> {
        let begin = if filled {
            D2D1_FIGURE_BEGIN_FILLED
        } else {
            D2D1_FIGURE_BEGIN_HOLLOW
        };
        let end = if closed {
            D2D1_FIGURE_END_CLOSED
        } else {
            D2D1_FIGURE_END_OPEN
        };
        let pts: Vec<Vector2> = pts.iter().map(|p| self.at(*p)).collect();
        // SAFETY: one figure, begun, ended and closed here; never empty (see draw).
        unsafe {
            let path = self.painter.d2d.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.BeginFigure(pts[0], begin);
            sink.AddLines(&pts[1..]);
            sink.EndFigure(end);
            sink.Close()?;
            Ok(path)
        }
    }

    fn draw(&self, p: &Prim) -> windows::core::Result<()> {
        let t = self.target;
        // SAFETY: called between BeginDraw and EndDraw; every pointer is to a
        // local that outlives its call.
        unsafe {
            match p {
                Prim::Line { pts, .. } | Prim::Polygon { pts, .. } if pts.len() < 2 => {}
                Prim::Line {
                    pts,
                    closed,
                    width,
                    color,
                    dash,
                } => {
                    let style = if *dash {
                        &self.painter.dashed
                    } else {
                        &self.painter.round
                    };
                    let path = self.shape(pts, false, *closed)?;
                    t.DrawGeometry(&path, &self.brush(*color)?, *width as f32, style);
                }
                Prim::Polygon { pts, color } => {
                    t.FillGeometry(&self.shape(pts, true, true)?, &self.brush(*color)?, None);
                }
                Prim::Fill { r, radius, color } => {
                    let r = D2D1_ROUNDED_RECT {
                        rect: self.rect(*r),
                        radiusX: *radius as f32,
                        radiusY: *radius as f32,
                    };
                    t.FillRoundedRectangle(&r, &self.brush(*color)?);
                }
                Prim::Oval { r, color } => {
                    let e = D2D1_ELLIPSE {
                        point: self.at([r[0] + r[2] / 2.0, r[1] + r[3] / 2.0]),
                        radiusX: (r[2] / 2.0) as f32,
                        radiusY: (r[3] / 2.0) as f32,
                    };
                    t.FillEllipse(&e, &self.brush(*color)?);
                }
                Prim::Text {
                    r,
                    text,
                    font,
                    color,
                    centred,
                } => {
                    // A pixel of slack, so a line measured at this width never wraps.
                    let layout = self.painter.text.layout(text, *font, r[2] + 1.0, r[3])?;
                    if *centred {
                        layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                        layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                    }
                    t.DrawTextLayout(
                        self.at([r[0], r[1]]),
                        &layout,
                        &self.brush(*color)?,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
                Prim::Clip(r) => t.PushAxisAlignedClip(&self.rect(*r), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE),
                Prim::Unclip => t.PopAxisAlignedClip(),
            }
        }
        Ok(())
    }
}

// --- the menu and the clipboard ---------------------------------------------

const ERASE: i32 = 1;
const ERASE_WINDOW: i32 = 2;
const ERASE_ALL: i32 = 3;
const PAUSE: i32 = 4;

/// The right-click menu; 0 when nothing was picked.
fn menu(owner: HWND, on_window: bool) -> i32 {
    let at = pointer();
    // SAFETY: the menu is made and destroyed here.
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return 0 };
        let _ = AppendMenuW(m, MF_STRING, ERASE as usize, w!("Erase this drawing"));
        if on_window {
            let _ = AppendMenuW(m, MF_STRING, ERASE_WINDOW as usize, w!("Erase drawings in this window"));
        }
        let _ = AppendMenuW(m, MF_STRING, ERASE_ALL as usize, w!("Erase all drawings"));
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(m, MF_STRING, PAUSE as usize, w!("Stop drawing for this run"));
        // Without the foreground a click elsewhere would not close the menu;
        // the user's app gets it back.
        let front = GetForegroundWindow();
        let _ = SetForegroundWindow(owner);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY;
        let choice = TrackPopupMenu(m, flags, at[0] as i32, at[1] as i32, None, owner, None).0;
        if GetForegroundWindow() == owner {
            let _ = SetForegroundWindow(front);
        }
        let _ = DestroyMenu(m);
        choice
    }
}

fn copy(owner: HWND, text: &str) -> windows::core::Result<()> {
    let text: Vec<u16> = text.replace('\n', "\r\n").encode_utf16().chain([0]).collect();
    // SAFETY: the block is sized for `text`; the clipboard owns it once set.
    unsafe {
        OpenClipboard(Some(owner))?;
        let put = || -> windows::core::Result<()> {
            EmptyClipboard()?;
            let block = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2)?;
            let to = GlobalLock(block) as *mut u16;
            if to.is_null() {
                let _ = GlobalFree(Some(block));
                return Err(windows::core::Error::from_thread());
            }
            std::ptr::copy_nonoverlapping(text.as_ptr(), to, text.len());
            let _ = GlobalUnlock(block);
            SetClipboardData(CF_UNICODETEXT, Some(HANDLE(block.0)))
                .map(|_| ())
                .inspect_err(|_| {
                    let _ = GlobalFree(Some(block));
                })
        };
        let done = put();
        let _ = CloseClipboard();
        done
    }
}
