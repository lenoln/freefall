//! `open "name"`: which app, plain folder or link a name means, and which
//! process an opened app is. The macOS client's rules (`OpenTarget.swift`):
//! a path resolves only to an existing plain folder, never to a file or a
//! program; a name to a well-known folder of the user, else to an app of the
//! Start menu; a link only to http, https or a mail draft. Pure: the file
//! system and the Start menu are passed in, and nothing here opens anything.

use freefall_client_core::backend::{AppMatch, OpenKind, OpenTarget};

use crate::winlist;

const NOT_FOUND: &str = "open_not_found";
const SCHEME_REFUSED: &str = "open_scheme_refused";
const INVALID_URL: &str = "open_invalid_url";

/// One entry of the Start menu's app list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StartApp {
    /// The name the user sees, in the language of this Windows.
    pub name: String,
    /// Its AppUserModelID: `shell:AppsFolder\ID` starts it.
    pub id: String,
    /// The executable its shortcut starts; None for a Store app.
    pub exe: Option<String>,
}

/// This computer, as far as a name needs it.
pub struct Places<'a> {
    /// The path of a known folder ([`FOLDERS`]), where Windows has it now.
    pub folder: &'a dyn Fn(Folder) -> Option<String>,
    /// `C:\Windows`.
    pub windows: String,
    pub is_dir: &'a dyn Fn(&str) -> bool,
    pub is_file: &'a dyn Fn(&str) -> bool,
    pub apps: &'a dyn Fn() -> Vec<StartApp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Folder {
    Home,
    Desktop,
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
}

/// Spoken folder names, in English, Portuguese and Spanish.
const FOLDERS: [(Folder, &[&str]); 7] = [
    (Folder::Home, &["home", "home folder", "pasta pessoal"]),
    (
        Folder::Desktop,
        &["desktop", "área de trabalho", "area de trabalho", "escritorio"],
    ),
    (Folder::Documents, &["documents", "documentos"]),
    (Folder::Downloads, &["downloads", "descargas"]),
    (Folder::Pictures, &["pictures", "imagens", "imágenes"]),
    (Folder::Music, &["music", "músicas", "musicas", "música", "musica"]),
    (Folder::Videos, &["videos", "vídeos"]),
];

/// Apps every Windows has, by their English and Portuguese names: a model
/// writes "Notepad" where this Start menu says "Bloco de Notas". The path is
/// under the Windows folder; the stems are the processes that may show it.
const BUILT_IN: [(&[&str], &str, &[&str]); 4] = [
    (&["notepad", "bloco de notas"], r"System32\notepad.exe", &["notepad"]),
    (
        &["calculator", "calculadora", "calc"],
        r"System32\calc.exe",
        &["CalculatorApp", "Calculator", "win32calc", "calc"],
    ),
    (&["paint", "mspaint"], r"System32\mspaint.exe", &["mspaint"]),
    (
        &["file explorer", "explorer", "explorador de arquivos"],
        "explorer.exe",
        &["explorer"],
    ),
];

/// What `name` means on this computer.
pub fn resolve(name: &str, places: &Places) -> Result<OpenTarget, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(|c| c.is_control() || c == '"') {
        return Err(NOT_FOUND.into());
    }
    let target = |kind, what: String, apps| Ok(OpenTarget { kind, what, apps });
    if is_path(name) {
        return match folder_path(name, places) {
            Some(path) => target(OpenKind::Folder, path, Vec::new()),
            None => Err(NOT_FOUND.into()),
        };
    }
    // A refused scheme never falls through to an app lookup.
    if let Some(kind) = link(name)? {
        return target(kind, name.to_string(), Vec::new());
    }
    let low = name.to_lowercase();
    if let Some(path) = FOLDERS
        .iter()
        .find(|(_, names)| names.contains(&low.as_str()))
        .and_then(|(folder, _)| (places.folder)(*folder))
        .filter(|path| (places.is_dir)(path))
    {
        return target(OpenKind::Folder, path, Vec::new());
    }
    let low = low.strip_suffix(".exe").unwrap_or(&low);
    // Removing an app is never "opening" it.
    if low.contains(['\\', '/']) || low.starts_with("uninstall") || low.starts_with("desinstalar") {
        return Err(NOT_FOUND.into());
    }
    if let Some((path, stems)) = BUILT_IN
        .iter()
        .find(|(names, _, _)| names.contains(&low))
        .map(|(_, file, stems)| (format!(r"{}\{file}", places.windows), stems))
        .filter(|(path, _)| (places.is_file)(path))
    {
        let apps = stems.iter().map(|s| AppMatch::Exe(s.to_string())).collect();
        return target(OpenKind::App, path, apps);
    }
    let app = (places.apps)()
        .into_iter()
        .find(|a| a.name.to_lowercase() == low)
        .ok_or(NOT_FOUND)?;
    let apps = app_matches(&app);
    target(OpenKind::App, format!(r"shell:AppsFolder\{}", app.id), apps)
}

/// `C:\...`, `~`, `~\...`, `\\server\...` or `/...`: a path, not a name.
fn is_path(name: &str) -> bool {
    let mut c = name.chars();
    let (first, second) = (c.next(), c.next());
    let drive = first.is_some_and(|c| c.is_ascii_alphabetic()) && second == Some(':');
    drive || matches!(first, Some('\\' | '/' | '~'))
}

/// An existing plain folder on a drive of this computer. A network path
/// (`\\server\share`) is refused: only naming one sends the user's Windows
/// sign-in to that server.
fn folder_path(name: &str, places: &Places) -> Option<String> {
    let path = name.replace('/', r"\");
    let path = match path.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('\\') => format!("{}{rest}", (places.folder)(Folder::Home)?),
        _ => path,
    };
    let rooted = path.as_bytes().get(1..3) == Some(br":\") && path.as_bytes()[0].is_ascii_alphabetic();
    // `name.{class id}` is a shell object posing as a folder.
    if !rooted || path.contains(".{") || !(places.is_dir)(&path) {
        return None;
    }
    let short = path.trim_end_matches('\\');
    Some(if short.len() == 2 {
        format!(r"{short}\")
    } else {
        short.into()
    })
}

/// The kind of a link; None when `name` has no scheme.
fn link(name: &str) -> Result<Option<OpenKind>, String> {
    let Some((scheme, rest)) = name.split_once(':') else {
        return Ok(None);
    };
    let word = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    if !word {
        return Ok(None);
    }
    let kind = match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => OpenKind::Url,
        "mailto" => OpenKind::Draft,
        _ => return Err(SCHEME_REFUSED.into()),
    };
    let plain = name.len() <= 200
        && name
            .chars()
            .all(|c| c.is_ascii_graphic() && !matches!(c, '\\' | '"' | '<' | '>' | '`' | '^' | '{' | '|' | '}'))
        && decodes(name);
    let valid = plain
        && if kind == OpenKind::Url {
            rest.strip_prefix("//").is_some_and(valid_host)
        } else {
            valid_draft(rest)
        };
    if valid { Ok(Some(kind)) } else { Err(INVALID_URL.into()) }
}

/// Every `%XX` is one, and the text it stands for has no control characters.
fn decodes(url: &str) -> bool {
    let mut out = Vec::new();
    let mut bytes = url.bytes();
    while let Some(b) = bytes.next() {
        if b != b'%' {
            out.push(b);
            continue;
        }
        let digit = |b: Option<u8>| b.and_then(|b| (b as char).to_digit(16));
        let (Some(hi), Some(lo)) = (digit(bytes.next()), digit(bytes.next())) else {
            return false;
        };
        out.push((hi * 16 + lo) as u8);
    }
    String::from_utf8(out).is_ok_and(|s| !s.chars().any(char::is_control))
}

/// The host of `host[:port]/...`: named, and no user name or password.
fn valid_host(rest: &str) -> bool {
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains(['@', '%']) {
        return false;
    }
    let (host, port) = match authority.rfind(']') {
        Some(end) => authority.split_at(end + 1),
        None => authority.split_at(authority.find(':').unwrap_or(authority.len())),
    };
    let port_ok = port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|p| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|p| p != 0));
    !host.is_empty() && port_ok
}

/// One address, with a subject and body at most.
fn valid_draft(rest: &str) -> bool {
    let (address, query) = rest.split_once('?').unwrap_or((rest, ""));
    let address_ok = address.split_once('@').is_some_and(|(user, host)| {
        !user.is_empty()
            && !user.contains(['/', ':', ',', ';', '&', '%'])
            && !host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    });
    let fields_ok = query.is_empty()
        || query.split('&').all(|field| {
            field
                .split_once('=')
                .is_some_and(|(name, _)| matches!(name.to_ascii_lowercase().as_str(), "subject" | "body"))
        });
    address_ok && fields_ok && !rest.contains('#')
}

/// How the process of a Start menu app is told from any other.
fn app_matches(app: &StartApp) -> Vec<AppMatch> {
    if let Some(exe) = &app.exe {
        return vec![AppMatch::Exe(stem(exe).to_string())];
    }
    // `Name_publisher!App`: a packaged app.
    app.id
        .split_once('!')
        .and_then(|(family, _)| family.rsplit_once('_'))
        .map(|(name, publisher)| AppMatch::Package {
            name: name.into(),
            publisher: publisher.into(),
        })
        .into_iter()
        .collect()
}

fn stem(path: &str) -> &str {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    match file.len().checked_sub(4).and_then(|at| file.split_at_checked(at)) {
        Some((stem, ext)) if ext.eq_ignore_ascii_case(".exe") => stem,
        _ => file,
    }
}

/// The process image is the opened app's, and one the agent may act in.
pub fn is_app(image: &str, apps: &[AppMatch]) -> bool {
    !winlist::never_bound(stem(image))
        && apps.iter().any(|a| match a {
            AppMatch::Exe(want) => stem(image).eq_ignore_ascii_case(want),
            AppMatch::Package { name, publisher } => in_package(image, name, publisher),
        })
}

/// `...\WindowsApps\Name_1.2_x64__publisher\App.exe` (Store) or
/// `...\SystemApps\Name_publisher\App.exe` (part of Windows).
fn in_package(image: &str, name: &str, publisher: &str) -> bool {
    let low = image.to_lowercase();
    let (start, end) = (
        format!("{}_", name.to_lowercase()),
        format!("_{}", publisher.to_lowercase()),
    );
    let parts: Vec<&str> = low.split('\\').collect();
    parts
        .windows(2)
        .any(|p| matches!(p[0], "windowsapps" | "systemapps") && p[1].starts_with(&start) && p[1].ends_with(&end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn try_open(name: &str) -> Result<OpenTarget, String> {
        let dirs = [
            r"D:\Perfil\ana",
            r"D:\Perfil\ana\Downloads",
            r"D:\OneDrive\Área de Trabalho",
            r"C:\Projetos",
            r"C:\Projetos\",
            r"C:\",
            r"\\server\share",
            r"C:\x.{ED7BA470-8E54-465E-825C-99712043E01C}",
        ];
        let app = |name: &str, id: &str, exe: Option<&str>| StartApp {
            name: name.into(),
            id: id.into(),
            exe: exe.map(str::to_string),
        };
        resolve(
            name,
            &Places {
                folder: &|f| match f {
                    Folder::Home => Some(r"D:\Perfil\ana".into()),
                    Folder::Downloads => Some(r"D:\Perfil\ana\Downloads".into()),
                    Folder::Desktop => Some(r"D:\OneDrive\Área de Trabalho".into()),
                    _ => None,
                },
                windows: r"C:\Windows".into(),
                is_dir: &|p| dirs.contains(&p),
                is_file: &|p| p == r"C:\Windows\System32\notepad.exe" || p == r"C:\Projetos\run.exe",
                apps: &|| {
                    vec![
                        app("Google Chrome", "Chrome", Some(r"C:\Program Files\Google\chrome.exe")),
                        app("Paint", "Microsoft.Paint_8wekyb3d8bbwe!App", None),
                        app("Uninstall Foo", "foo", Some(r"C:\foo\unins000.exe")),
                    ]
                },
            },
        )
    }

    fn opened(name: &str) -> (&'static str, String) {
        let t = try_open(name).unwrap_or_else(|e| panic!("{name}: {e}"));
        (t.kind.as_str(), t.what)
    }

    #[test]
    fn names_mean_folders_built_in_apps_and_the_start_menu() {
        let folder = |p: &str| ("folder", p.to_string());
        let app = |p: &str| ("app", p.to_string());
        assert_eq!(opened("Downloads"), folder(r"D:\Perfil\ana\Downloads"));
        assert_eq!(opened(" área de trabalho "), folder(r"D:\OneDrive\Área de Trabalho"));
        assert_eq!(opened("ÁREA DE TRABALHO"), folder(r"D:\OneDrive\Área de Trabalho"));
        assert_eq!(opened("Notepad"), app(r"C:\Windows\System32\notepad.exe"));
        assert_eq!(opened("Bloco de Notas"), app(r"C:\Windows\System32\notepad.exe"));
        assert_eq!(opened("notepad.exe"), app(r"C:\Windows\System32\notepad.exe"));
        assert_eq!(opened("google chrome"), app(r"shell:AppsFolder\Chrome"));
        // No System32\mspaint.exe on Windows 11: the Start menu has it.
        assert_eq!(
            opened("paint"),
            app(r"shell:AppsFolder\Microsoft.Paint_8wekyb3d8bbwe!App")
        );
        for missing in ["Photoshop", "Chrome\nx", "", "Uninstall Foo", "Google", "a/b", "Music"] {
            assert_eq!(try_open(missing), Err("open_not_found".into()), "{missing:?}");
        }
    }

    #[test]
    fn paths_open_only_existing_folders_of_this_computer() {
        let folder = |p: &str| ("folder", p.to_string());
        assert_eq!(opened(r"C:\Projetos"), folder(r"C:\Projetos"));
        assert_eq!(opened("C:/Projetos/"), folder(r"C:\Projetos"));
        assert_eq!(opened(r"C:\"), folder(r"C:\"));
        assert_eq!(opened("~"), folder(r"D:\Perfil\ana"));
        assert_eq!(opened(r"~\Downloads"), folder(r"D:\Perfil\ana\Downloads"));
        for refused in [
            r"C:\Projetos\run.exe",
            r"C:\Windows\System32\notepad.exe",
            r"C:\Nada",
            "C:Projetos",
            "C:",
            r"\\server\share",
            "//server/share",
            r"\Projetos",
            "~ana",
            r"C:\x.{ED7BA470-8E54-465E-825C-99712043E01C}",
        ] {
            assert_eq!(try_open(refused), Err("open_not_found".into()), "{refused}");
        }
    }

    #[test]
    fn links_are_web_pages_and_mail_drafts_only() {
        for url in [
            "https://example.com",
            "HTTP://example.com:8080/a%20b?q=1#x",
            "http://[::1]:80/",
        ] {
            assert_eq!(opened(url), ("url", url.to_string()));
        }
        for draft in ["mailto:ana@example.com", "mailto:ana@example.com?subject=Oi&body=a%20b"] {
            assert_eq!(opened(draft), ("draft", draft.to_string()));
        }
        for scheme in [
            "file:///C:/x.exe",
            "ms-settings:privacy",
            "javascript:1",
            "shell:startup",
        ] {
            assert_eq!(try_open(scheme), Err("open_scheme_refused".into()), "{scheme}");
        }
        for bad in [
            "https://",
            "https:example.com",
            "https://user:pw@example.com",
            "https://example.com:0",
            "https://example.com:99999",
            "https://example.com:",
            "https://example.com/%0a",
            "https://example.com/%zz",
            "https://example.com/a b",
            r"https://example.com\x",
            "https://exa%6dple.com",
            "mailto:ana@example.com?cc=bia@example.com",
            "mailto:ana@example.com,bia@example.com",
            "mailto:ana@example.com?attach=C:/x",
            "mailto:",
        ] {
            assert_eq!(try_open(bad), Err("open_invalid_url".into()), "{bad}");
        }
        assert!(try_open(&format!("https://example.com/{}", "a".repeat(200))).is_err());
    }

    #[test]
    fn only_the_opened_app_gets_the_input() {
        let chrome = try_open("Google Chrome").unwrap().apps;
        assert!(is_app(r"C:\Program Files\Google\Chrome.EXE", &chrome));
        assert!(!is_app(r"C:\Program Files\Other\chromium.exe", &chrome));
        let paint = try_open("Paint").unwrap().apps;
        assert!(is_app(
            r"C:\Program Files\WindowsApps\Microsoft.Paint_11.2_x64__8wekyb3d8bbwe\PaintApp\mspaint.exe",
            &paint
        ));
        for other in [
            r"C:\Program Files\WindowsApps\Microsoft.Paint3D_1_x64__8wekyb3d8bbwe\x.exe",
            r"C:\Program Files\WindowsApps\Microsoft.Paint_1_x64__other\x.exe",
            r"D:\Perfil\ana\Microsoft.Paint_1__8wekyb3d8bbwe\x.exe",
        ] {
            assert!(!is_app(other, &paint), "{other}");
        }
        // The window that approves actions, and hosts of other programs.
        for never in ["Freefall-PT", "WindowsTerminal", "ApplicationFrameHost"] {
            assert!(!is_app(&format!(r"C:\x\{never}.exe"), &[AppMatch::Exe(never.into())]));
        }
        assert!(!is_app(r"C:\x\any.exe", &[]));
    }
}
