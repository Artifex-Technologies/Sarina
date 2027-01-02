//! The installed apps, from the desktop's own entries (freedesktop.org's Desktop Entry, Base Directory and MIME Apps
//! specifications), read as Yggdrasil's start menu reads them, so Sarina knows an app by the name the menu shows.

use std::collections::HashSet;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::words::normal;
use super::Getenv;

/// A desktop file or a mimeapps.list larger than this is not read.
const MAX_FILE: u64 = 1 << 20;

/// An app the start menu would list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct App {
    /// the entry's id, without `.desktop`
    pub id: String,
    /// its name in the session's language
    pub name: String,
    /// what it is called when another app has the same name ("Files from Flatpak"), else `name`
    pub label: String,
    /// its names as [`normal`] makes them: the session's language, then the plain one
    pub names: Vec<String>,
    /// its generic names, the same way
    pub generic: Vec<String>,
    pub categories: Vec<String>,
    pub icon: String,
    pub wm_class: String,
    /// the program and its arguments, the field codes gone
    pub command: Vec<String>,
    /// the folder it starts in ("" = none)
    pub path: String,
    pub terminal: bool,
}

/// What a desktop file says.
#[allow(clippy::large_enum_variant)] // held for a moment, one at a time
enum Entry {
    App(App),
    /// an entry of its own that is not for this menu, or `Hidden=true`: it covers the same id in the folders after it
    Covers,
    /// broken, not an app, or its program (`TryExec`) is missing: it covers nothing
    Nothing,
}

struct Session {
    desktops: Vec<String>,
    languages: Vec<String>,
    path: String,
}

/// The folder `k` names, or `below` the home folder; None without an absolute one (the specification ignores those).
fn base_dir(getenv: Getenv, k: &str, below: &str) -> Option<PathBuf> {
    let d = crate::testguard::checked_dir(k, getenv(k));
    if d.starts_with('/') {
        return Some(d.into());
    }
    let home = crate::testguard::checked_home(getenv("HOME"));
    home.starts_with('/').then(|| Path::new(&home).join(below))
}

fn base_dirs(getenv: Getenv, k: &str, default: &str) -> Vec<PathBuf> {
    let v = getenv(k);
    let v = if v.is_empty() { default } else { &v };
    v.split(':').filter(|d| d.starts_with('/')).map(PathBuf::from).collect()
}

/// The data folders, the most important first. Flatpak's two are there also when the session began before Flatpak was
/// installed and XDG_DATA_DIRS doesn't name them.
fn data_dirs(getenv: Getenv) -> Vec<PathBuf> {
    let home = base_dir(getenv, "XDG_DATA_HOME", ".local/share");
    let system = base_dirs(getenv, "XDG_DATA_DIRS", "/usr/local/share:/usr/share");
    let mut dirs: Vec<PathBuf> = home.iter().cloned().collect();
    let mut flatpak: Vec<PathBuf> = home.iter().map(|h| h.join("flatpak/exports/share")).collect();
    // (a build for tests reads no app of the computer it runs on)
    if !cfg!(any(test, feature = "testhook")) {
        flatpak.push("/var/lib/flatpak/exports/share".into());
    }
    dirs.extend(flatpak.into_iter().filter(|f| !system.contains(f)));
    dirs.extend(system);
    dirs
}

/// The session's languages, the best first, as gettext reads them: each as the keys an entry may have for it
/// ("de_AT.UTF-8@euro": de_AT@euro, de_AT, de@euro, de). None for the locale "C".
fn languages(getenv: Getenv) -> Vec<String> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].map(getenv).into_iter().find(|v| !v.is_empty()).unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    if matches!(locale.split(['.', '@']).next(), None | Some("" | "C" | "POSIX")) {
        return out;
    }
    for l in getenv("LANGUAGE").split(':').chain([locale.as_str()]).filter(|l| !l.is_empty()) {
        let (l, modifier) = l.split_once('@').unwrap_or((l, ""));
        let l = l.split('.').next().unwrap_or(l);
        for l in [l, l.split('_').next().unwrap_or(l)] {
            for key in [format!("{l}@{modifier}"), l.to_owned()] {
                if !key.ends_with('@') && !out.contains(&key) {
                    out.push(key);
                }
            }
        }
    }
    out
}

/// The desktop's names (XDG_CURRENT_DESKTOP), lowercase.
fn desktops(getenv: Getenv) -> Vec<String> {
    getenv("XDG_CURRENT_DESKTOP").to_lowercase().split(':').filter(|d| !d.is_empty()).map(str::to_owned).collect()
}

/// An executable file: `name` when it is a path, else the first of that name in a folder of `path`.
pub fn program(name: &str, path: &str) -> Option<String> {
    let runs = |p: &Path| p.is_absolute() && std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if name.contains('/') {
        return runs(Path::new(name)).then(|| name.to_owned());
    }
    let p = path.split(':').map(|d| Path::new(d).join(name)).find(|p| runs(p))?;
    p.into_os_string().into_string().ok()
}

fn read(p: &Path) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    let b = crate::session::readfile::read_regular(p.as_os_str().as_bytes(), MAX_FILE).ok()?;
    String::from_utf8(b).ok()
}

/// A value with the file's escapes undone (`\s`, `\n`, `\t`, `\r`, `\\`); a backslash before anything else stays.
fn unescaped(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars().peekable();
    while let Some(c) = chars.next() {
        let to = match (c, chars.peek()) {
            ('\\', Some('\\')) => '\\',
            ('\\', Some('s')) => ' ',
            ('\\', Some('n')) => '\n',
            ('\\', Some('t')) => '\t',
            ('\\', Some('r')) => '\r',
            _ => {
                out.push(c);
                continue;
            }
        };
        chars.next();
        out.push(to);
    }
    out
}

/// An `Exec` value as the program and its arguments: the quotes undone, every field code removed (`%u`, `%F`, `%i`, `%c`,
/// `%k`, ...), `%%` a percent sign. None when a quote stays open.
fn exec(v: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    // the argument being read, and whether it was quoted (an empty quoted one is an argument, a removed code is none)
    let (mut cur, mut quoted, mut inside) = (String::new(), false, false);
    let v = unescaped(v);
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                inside = !inside;
                quoted = true;
            }
            '\\' => cur.extend(chars.next()),
            '%' => {
                if chars.next() == Some('%') {
                    cur.push('%');
                }
            }
            c if c.is_whitespace() && !inside => {
                if !cur.is_empty() || quoted {
                    out.push(std::mem::take(&mut cur));
                }
                quoted = false;
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() || quoted {
        out.push(cur);
    }
    (!inside).then_some(out)
}

fn parse(id: &str, text: &str, s: &Session) -> Entry {
    let mut a = App { id: id.to_owned(), ..App::default() };
    let (mut inside, mut is_app, mut listed) = (false, false, true);
    // each name in the best language so far, and how good that is
    let mut local: [Option<(usize, String)>; 2] = [None, None];
    let (mut plain, mut only_in, mut not_in, mut try_exec, mut run) = (String::new(), None, String::new(), String::new(), String::new());
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
            continue;
        }
        let Some((k, v)) = line.split_once('=').filter(|_| inside && !line.starts_with('#')) else { continue };
        let (k, v) = (k.trim_end(), v.trim_start());
        if let Some((k, lang)) = k.strip_suffix(']').and_then(|k| k.split_once('[')) {
            let slot = match k {
                "Name" => &mut local[0],
                "GenericName" => &mut local[1],
                _ => continue,
            };
            let Some(rank) = s.languages.iter().position(|l| l == lang) else { continue };
            if !v.is_empty() && slot.as_ref().is_none_or(|(r, _)| rank < *r) {
                *slot = Some((rank, unescaped(v)));
            }
            continue;
        }
        match k {
            "Type" => is_app = v == "Application",
            "Name" => plain = unescaped(v),
            "GenericName" => a.generic.push(normal(&unescaped(v))),
            "Exec" => run = v.to_owned(),
            "TryExec" => try_exec = unescaped(v),
            "Path" => a.path = unescaped(v),
            "Icon" => a.icon = unescaped(v),
            "StartupWMClass" => a.wm_class = unescaped(v),
            "Terminal" => a.terminal = v == "true",
            "Categories" => a.categories = v.split(';').filter(|c| !c.is_empty()).map(str::to_owned).collect(),
            "NoDisplay" => listed &= v != "true",
            "Hidden" if v == "true" => return Entry::Covers,
            "OnlyShowIn" => only_in = Some(v.to_lowercase()),
            "NotShowIn" => not_in = v.to_lowercase(),
            _ => {}
        }
    }
    let Some(command) = exec(&run).filter(|c| is_app && !plain.is_empty() && c.first().is_some_and(|p| !p.is_empty())) else {
        return Entry::Nothing;
    };
    if !try_exec.is_empty() && program(&try_exec, &s.path).is_none() {
        return Entry::Nothing;
    }
    let here = |list: &str| list.split(';').any(|d| s.desktops.iter().any(|x| x == d));
    if !listed || only_in.is_some_and(|l| !here(&l)) || here(&not_in) {
        return Entry::Covers;
    }
    let [name, generic] = local.map(|l| l.map(|(_, v)| v));
    a.generic.extend(generic.map(|g| normal(&g)));
    a.name = name.unwrap_or_else(|| plain.clone());
    a.label = a.name.clone();
    a.names = vec![normal(&a.name), normal(&plain)];
    a.names.dedup();
    a.command = command;
    Entry::App(a)
}

/// The desktop files in `dir` and the folders below it, each with its id: a folder on the way is a dash in it
/// ("wine-Programs-Notes"). A folder is read once, however links lead to it.
fn files(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut next = vec![(dir.to_path_buf(), String::new())];
    while let Some((d, way)) = next.pop() {
        if !std::fs::metadata(&d).is_ok_and(|m| m.is_dir() && seen.insert((m.dev(), m.ino()))) {
            continue;
        }
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let Ok(name) = e.file_name().into_string() else { continue };
            if let Some(stem) = name.strip_suffix(".desktop") {
                out.push((format!("{way}{stem}"), e.path()));
            } else if e.file_type().is_ok_and(|t| t.is_dir() || t.is_symlink()) {
                next.push((e.path(), format!("{way}{name}-")));
            }
        }
    }
    out.sort();
    out
}

/// Where an app comes from, in words that follow its name.
fn source(dir: &Path, id: &str, a: &App, home: &str) -> &'static str {
    if dir.ends_with("flatpak/exports/share") {
        "from Flatpak"
    } else if dir.starts_with("/var/lib/snapd") {
        "from Snap"
    } else if id.starts_with("wine-") {
        "from Wine"
    } else if a.command.iter().any(|w| w.starts_with("steam://rungameid/")) {
        "from Steam"
    } else if !home.is_empty() && dir.starts_with(home) {
        "from your account"
    } else {
        "from the system"
    }
}

/// The apps the start menu of this session lists, the most important folder's first.
pub fn load(getenv: Getenv) -> Vec<App> {
    let s = Session { desktops: desktops(getenv), languages: languages(getenv), path: getenv("PATH") };
    let home = crate::testguard::checked_home(getenv("HOME"));
    let mut taken = HashSet::new();
    let mut apps: Vec<(App, &str)> = Vec::new();
    for dir in data_dirs(getenv) {
        for (id, p) in files(&dir.join("applications")) {
            // (an id is an argument of the program that starts it: never one that reads as an option)
            if id.starts_with('-') || id.chars().any(char::is_control) || taken.contains(&id) {
                continue;
            }
            match read(&p).map_or(Entry::Nothing, |t| parse(&id, &t, &s)) {
                Entry::App(a) => {
                    // the same name and the same command: one app, told twice
                    if !apps.iter().any(|(b, _)| b.names[0] == a.names[0] && b.command == a.command) {
                        let from = source(&dir, &id, &a, &home);
                        apps.push((a, from));
                    }
                }
                Entry::Covers => {}
                Entry::Nothing => continue,
            }
            taken.insert(id);
        }
    }
    // two different apps of one name: each says where it comes from, or its id when that is the same too
    for i in 0..apps.len() {
        let same: Vec<&str> = apps.iter().filter(|(b, _)| b.names[0] == apps[i].0.names[0]).map(|(_, from)| *from).collect();
        if same.len() > 1 {
            let (a, from) = &apps[i];
            let alone = same.iter().filter(|f| *f == from).count() == 1;
            let label = if alone { format!("{} {from}", a.name) } else { format!("{} ({})", a.name, a.id) };
            apps[i].0.label = label;
        }
    }
    apps.into_iter().map(|(a, _)| a).collect()
}

/// The id of the app that opens `mime` by default: the first one the mimeapps.list files name that is in `apps`.
pub fn default_for(getenv: Getenv, mime: &str, apps: &[App]) -> Option<String> {
    let mut dirs: Vec<PathBuf> = base_dir(getenv, "XDG_CONFIG_HOME", ".config").into_iter().collect();
    dirs.extend(base_dirs(getenv, "XDG_CONFIG_DIRS", "/etc/xdg"));
    dirs.extend(data_dirs(getenv).into_iter().map(|d| d.join("applications")));
    let names: Vec<String> = desktops(getenv).iter().map(|d| format!("{d}-mimeapps.list")).chain(["mimeapps.list".to_owned()]).collect();
    for p in dirs.iter().flat_map(|d| names.iter().map(move |n| d.join(n))) {
        let mut inside = false;
        for line in read(&p).unwrap_or_default().lines().map(str::trim) {
            if line.starts_with('[') {
                inside = line == "[Default Applications]";
            } else if let Some((_, v)) = line.split_once('=').filter(|(k, _)| inside && k.trim_end() == mime) {
                let ids = v.split(';').filter_map(|d| d.trim().strip_suffix(".desktop"));
                if let Some(id) = ids.into_iter().find(|id| apps.iter().any(|a| a.id == *id)) {
                    return Some(id.to_owned());
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session { desktops: vec!["yggdrasil".into()], languages: vec!["de_AT".into(), "de".into()], path: String::new() }
    }

    #[test]
    fn field_codes_go_and_quotes_are_undone() {
        let of = |v: &str| exec(v).unwrap();
        assert_eq!(of("steam %U"), ["steam"]);
        assert_eq!(of("app --name %c %i --file=%f %k %%d"), ["app", "--name", "--file=", "%d"]);
        assert_eq!(of(r#"env A=1 "/opt/My App/run" "" %F"#), ["env", "A=1", "/opt/My App/run", ""]);
        // a shell's signs are an argument's letters
        assert_eq!(of(r#"run "a;b" \\$HOME $(id)"#), ["run", "a;b", "$HOME", "$(id)"]);
        // Wine escapes for the file and for the line
        assert_eq!(of(r"wine C:\\\\Start\\ Menu\\\\x.lnk"), ["wine", r"C:\Start Menu\x.lnk"]);
        assert_eq!(exec(r#"run "open"#), None);
    }

    #[test]
    fn an_entry_is_read_by_the_specification() {
        let listed = |more: &str| {
            let t =
                format!("[Desktop Entry]\nType=Application\nName=Files\nExec=files %U\n{more}\n[Desktop Action new]\nName=New\nExec=x\n");
            match parse("files", &t, &session()) {
                Entry::App(a) => Some(a),
                _ => None,
            }
        };
        let a = listed("Name[de]=Dateien\nName[de_AT]=Ordner\nName[fr]=Fichiers\nGenericName=File Manager").unwrap();
        assert_eq!((a.name.as_str(), a.names, a.generic), ("Ordner", vec!["ordner".into(), "files".into()], vec!["file manager".into()]));
        assert_eq!(a.command, ["files"]);
        for gone in
            ["NoDisplay=true", "Hidden=true", "OnlyShowIn=GNOME;", "NotShowIn=KDE;Yggdrasil;", "TryExec=/nowhere/files", "Type=Link"]
        {
            assert!(listed(gone).is_none(), "{gone}");
        }
        assert!(listed("OnlyShowIn=GNOME;YGGDRASIL;\nNotShowIn=KDE;").is_some());
    }

    #[test]
    fn languages_are_the_sessions() {
        let of = |v: &[(&str, &str)]| languages(&|k| v.iter().find(|(n, _)| *n == k).map(|(_, v)| (*v).to_owned()).unwrap_or_default());
        assert_eq!(of(&[("LANG", "de_AT.UTF-8@euro")]), ["de_AT@euro", "de_AT", "de@euro", "de"]);
        assert_eq!(of(&[("LANG", "en_US.UTF-8"), ("LANGUAGE", "pt_BR:en")]), ["pt_BR", "pt", "en", "en_US"]);
        assert!(of(&[("LANG", "C.UTF-8"), ("LANGUAGE", "de")]).is_empty());
    }
}
