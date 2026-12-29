//! Opens what [`crate::open`] resolved: ShellExecuteEx, shown without taking
//! the focus. The Start menu's apps come from the shell's AppsFolder, which
//! lists Store and desktop apps alike.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use freefall_client_core::backend::{AppMatch, OpenKind, OpenTarget, Opener};
use freefall_client_core::privacy::TargetBinding;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
    FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_Videos, FOLDERID_Windows, IEnumShellItems, IShellItem, IShellItem2,
    KF_FLAG_DEFAULT, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHGetKnownFolderItem,
    SHGetKnownFolderPath, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE;
use windows::core::{GUID, Interface, PCWSTR, PWSTR};

use super::probe;
use crate::open::{self, Folder, Places, StartApp};

/// How long the shell may take to start something.
const SHELL_WAIT: Duration = Duration::from_secs(10);
/// How long an opened app may take to show its window. The brain waits 30 s
/// for the whole command.
const WINDOW_WAIT: Duration = Duration::from_secs(8);
const WINDOW_POLL: Duration = Duration::from_millis(100);

/// System.Link.TargetParsingPath: the file a Start menu shortcut starts.
const LINK_TARGET: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25),
    pid: 2,
};

pub struct WinOpener;

/// Run `f` in a single-threaded apartment, which the shell needs (the
/// session's own thread is multithreaded).
fn on_shell_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        // SAFETY: this thread's own apartment, left before the thread ends.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let _ = tx.send(f());
        if hr.is_ok() {
            // SAFETY: pairs with the successful call above.
            unsafe { CoUninitialize() };
        }
    });
    rx.recv_timeout(SHELL_WAIT).ok()
}

/// Take a string the shell allocated.
fn owned(s: windows::core::Result<PWSTR>) -> Option<String> {
    let s = s.ok()?;
    // SAFETY: a NUL-terminated string from the shell, freed once after the copy.
    unsafe {
        let text = s.to_string().ok();
        CoTaskMemFree(Some(s.0 as *const _));
        text
    }
}

fn known(id: &GUID) -> Option<String> {
    // SAFETY: a valid folder id; `owned` frees the result.
    owned(unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) })
}

fn known_folder(folder: Folder) -> Option<String> {
    known(&match folder {
        Folder::Home => FOLDERID_Profile,
        Folder::Desktop => FOLDERID_Desktop,
        Folder::Documents => FOLDERID_Documents,
        Folder::Downloads => FOLDERID_Downloads,
        Folder::Pictures => FOLDERID_Pictures,
        Folder::Music => FOLDERID_Music,
        Folder::Videos => FOLDERID_Videos,
    })
}

/// Every app of the Start menu; empty when the shell cannot say.
pub fn start_apps() -> Vec<StartApp> {
    let read = || -> windows::core::Result<Vec<StartApp>> {
        let mut apps = Vec::new();
        // SAFETY: shell objects used on the thread that made them.
        unsafe {
            let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
            let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
            loop {
                let mut one = [None];
                let mut got = 0;
                items.Next(&mut one, Some(&mut got))?;
                let Some(item) = one[0].take().filter(|_| got == 1) else {
                    return Ok(apps);
                };
                let (Some(name), Some(id)) = (
                    owned(item.GetDisplayName(SIGDN_NORMALDISPLAY)),
                    owned(item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING)),
                ) else {
                    continue;
                };
                let exe = item
                    .cast::<IShellItem2>()
                    .ok()
                    .and_then(|i| owned(i.GetString(&LINK_TARGET)));
                apps.push(StartApp { name, id, exe });
            }
        }
    };
    read().unwrap_or_default()
}

fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

/// ShellExecuteEx with no error dialog and no focus change.
fn launch(file: &str, parameters: &str) -> windows::core::Result<()> {
    let (file, parameters) = (wide(file), wide(parameters));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: SW_SHOWNOACTIVATE.0,
        ..Default::default()
    };
    // SAFETY: a filled record whose strings outlive the call.
    unsafe { ShellExecuteExW(&mut info) }
}

/// The topmost visible window of the app, as its instance.
fn running(apps: &[AppMatch]) -> Option<TargetBinding> {
    probe::windows()
        .into_iter()
        .filter(|(_, w)| w.on_screen)
        .find(|(_, w)| probe::image_path(w.owner.pid).is_some_and(|p| open::is_app(&p, apps)))
        .map(|(_, w)| w.owner)
}

impl Opener for WinOpener {
    fn resolve(&self, name: &str) -> Result<OpenTarget, String> {
        let name = name.to_string();
        on_shell_thread(move || {
            open::resolve(
                &name,
                &Places {
                    folder: &known_folder,
                    windows: known(&FOLDERID_Windows).unwrap_or_else(|| r"C:\Windows".into()),
                    is_dir: &|p| Path::new(p).is_dir(),
                    is_file: &|p| Path::new(p).is_file(),
                    apps: &start_apps,
                },
            )
        })
        .ok_or("open_timeout")?
    }

    fn open(&mut self, target: &OpenTarget) -> Result<Option<TargetBinding>, String> {
        // An app that already shows a window is used as it is, as on macOS.
        // File Explorer always has the desktop, so it opens a window of its own.
        let explorer = target.apps.iter().any(|a| *a == AppMatch::Exe("explorer".into()));
        if target.kind == OpenKind::App
            && !explorer
            && let Some(app) = running(&target.apps)
        {
            return Ok(Some(app));
        }
        // A folder only ever shows in File Explorer, whatever handles folders.
        let (file, parameters) = match target.kind {
            OpenKind::Folder => {
                let windows = known(&FOLDERID_Windows).ok_or("open_failed")?;
                let path = &target.what;
                // `"C:\"` would escape its closing quote.
                let quoted = if path.ends_with('\\') {
                    path.clone()
                } else {
                    format!("\"{path}\"")
                };
                (format!(r"{windows}\explorer.exe"), quoted)
            }
            _ => (target.what.clone(), String::new()),
        };
        on_shell_thread(move || launch(&file, &parameters))
            .ok_or("open_timeout")?
            .map_err(|_| "open_failed")?;
        if target.kind != OpenKind::App || target.apps.is_empty() {
            return Ok(None);
        }
        let deadline = Instant::now() + WINDOW_WAIT;
        loop {
            if let Some(app) = running(&target.apps) {
                return Ok(Some(app));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(WINDOW_POLL);
        }
    }
}
