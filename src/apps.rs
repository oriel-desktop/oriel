//! The applications there are, as their desktop entries say, as far as
//! their icons go: the task switcher shows whose each window is.
//!
//! The entries are read once, when the first application is asked for.
//! Which entry a window belongs to is told from the name its program
//! gives itself.

use std::collections::HashSet;
use std::path::Path;

use crate::icons::{Icons, data_dirs, find_icon_sized};
use crate::state::State;
use crate::wm::WindowId;

/// The size icons are looked for in, in pixels: twice what the task
/// switcher shows them at and then some, for outputs of twice the
/// density.
pub const ICON_SIZE: i32 = 128;

/// How deep below `applications` entries are looked for: deep enough for
/// the directories some packages put theirs in, and no deeper, so that a
/// link back up is not followed for ever.
const DEPTH: u32 = 3;

/// An application as far as it is known here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    /// The name of its desktop entry, without the ending.
    pub id: String,
    /// The number of its picture among the [`Icons`], or 0 for none.
    pub icon: u64,
}

/// What a desktop entry says that matters here; a key it leaves out is
/// empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Entry {
    /// Its name among the entries: where it is below `applications`, with
    /// `-` between directories and without the ending.
    id: String,
    icon: String,
    /// The name its windows are said to give themselves.
    wm_class: String,
    /// The name it is shown by, untranslated.
    name: String,
    /// The command it is started with.
    exec: String,
}

/// The desktop entries of the system, and what was made of those that
/// were asked for. Left as it starts out, it knows of none.
#[derive(Default)]
pub struct Apps {
    /// The entries are yet to be read, which is done when the first
    /// application is asked for: it takes a while.
    unread: bool,
    entries: Vec<Entry>,
    /// Every application looked up so far, by what it was looked up as.
    known: Vec<(String, Option<App>)>,
}

impl Apps {
    /// The applications of the system, read when first asked for.
    pub fn of_system() -> Self {
        Self {
            unread: true,
            ..Self::default()
        }
    }

    /// Reads the desktop entries there are. An entry of the user's own
    /// stands in for one of the system by the same name, even to hide it.
    fn load() -> Self {
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for dir in data_dirs() {
            read_dir(
                &dir.join("applications"),
                "",
                DEPTH,
                &mut seen,
                &mut entries,
            );
        }
        Self {
            unread: false,
            entries,
            known: Vec::new(),
        }
    }

    /// The application that goes by a name: that of its desktop entry,
    /// or the one a window says its program has. `None` when no entry
    /// fits. Its icon is found the first time it is asked for.
    pub fn find(&mut self, name: &str, icons: &mut Icons) -> Option<App> {
        if self.unread {
            *self = Self::load();
        }
        if let Some((_, app)) = self.known.iter().find(|(known, _)| known == name) {
            return app.clone();
        }
        let app = find_entry(&self.entries, name).map(|entry| {
            // The same application may be known by another name already.
            let known = self.known.iter().filter_map(|(_, app)| app.as_ref());
            if let Some(app) = known.into_iter().find(|app| app.id == entry.id) {
                return app.clone();
            }
            let icon = find_icon_sized(&entry.icon, "", ICON_SIZE);
            App {
                icon: icon.map_or(0, |icon| icons.put(icon)),
                id: entry.id.clone(),
            }
        });
        self.known.push((name.to_string(), app.clone()));
        app
    }
}

/// Reads the entries in a directory and below it, their names starting
/// with `prefix`. One whose name is `seen` already is passed over: an
/// earlier directory has one of its own by that name.
fn read_dir(
    dir: &Path,
    prefix: &str,
    depth: u32,
    seen: &mut HashSet<String>,
    entries: &mut Vec<Entry>,
) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = read.filter_map(|item| Some(item.ok()?.path())).collect();
    paths.sort();
    for path in paths {
        let Some(file) = path.file_name().and_then(|file| file.to_str()) else {
            continue;
        };
        if path.is_dir() {
            if depth > 0 {
                read_dir(&path, &format!("{prefix}{file}-"), depth - 1, seen, entries);
            }
            continue;
        }
        let Some(stem) = file.strip_suffix(".desktop") else {
            continue;
        };
        let id = format!("{prefix}{stem}");
        if !seen.insert(id.clone()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        entries.extend(parse(id, &text));
    }
}

/// What an entry says, or `None` when it is no application to start:
/// hidden, kept out of menus, or of another type, such as a link.
fn parse(id: String, text: &str) -> Option<Entry> {
    let mut entry = Entry {
        id,
        ..Entry::default()
    };
    let mut group = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            group = Some(line == "[Desktop Entry]");
            continue;
        }
        // Translations are other keys, `Name[zh_CN]` and the like.
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if group != Some(true) || line.starts_with('#') {
            continue;
        }
        let value = unescape(value.trim());
        match key.trim() {
            "Type" if value != "Application" => return None,
            "NoDisplay" | "Hidden" if value == "true" => return None,
            "Icon" => entry.icon = value,
            "StartupWMClass" => entry.wm_class = value,
            "Name" => entry.name = value,
            "Exec" => entry.exec = value,
            _ => {}
        }
    }
    group.is_some().then_some(entry)
}

/// A value as it is meant, its escapes undone.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// The entry a name is of, case aside. What the entry says its windows
/// are called is trusted first, then its own name (or only the last part
/// of a name like `org.gnome.Nautilus`), then the name it is shown by,
/// then the command it starts.
fn find_entry<'a>(entries: &'a [Entry], name: &str) -> Option<&'a Entry> {
    let is = |value: &str, name: &str| !value.is_empty() && value.eq_ignore_ascii_case(name);
    let last = name.rsplit('.').next().unwrap_or(name);
    let tests: [&dyn Fn(&Entry) -> bool; 4] = [
        &|entry| is(&entry.wm_class, name),
        &|entry| is(&entry.id, name) || is(&entry.id, last),
        &|entry| is(&entry.name, name),
        &|entry| {
            let command = entry.exec.split_ascii_whitespace().next();
            is(&entry.exec, name) || command.is_some_and(|command| is(command, name))
        },
    ];
    tests
        .iter()
        .find_map(|test| entries.iter().find(|entry| test(entry)))
}

impl State {
    /// The picture of a window, by its number among the icons: the one it
    /// gave itself, or else that of the application it belongs to; 0 when
    /// there is no telling whose it is.
    pub fn window_icon(&mut self, window: WindowId) -> u64 {
        let Some(toplevel) = self.windows.get(&window) else {
            return 0;
        };
        let data = &self.toplevels[toplevel];
        if data.icon != 0 {
            return data.icon;
        }
        let name = &data.app_id;
        let app = self.apps.find(name, &mut self.icons);
        app.map_or(0, |app| app.icon)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, text: &str) -> Entry {
        parse(id.to_string(), &format!("[Desktop Entry]\n{text}")).unwrap()
    }

    #[test]
    fn only_the_entry_group_counts() {
        let text = "# A comment\n[Desktop Entry]\nName=Files\nName[zh_CN]=文件\n\
                    Icon = org.gnome.Nautilus\nExec=nautilus --new-window %U\n\
                    [Desktop Action new]\nName=New Window\nIcon=other\n";
        let entry = parse("org.gnome.Nautilus".into(), text).unwrap();
        assert_eq!(entry.name, "Files");
        assert_eq!(entry.icon, "org.gnome.Nautilus");
        assert_eq!(entry.exec, "nautilus --new-window %U");
        assert_eq!(parse("x".into(), "Name=No group\n"), None);
    }

    #[test]
    fn what_is_no_application_is_left_out() {
        for text in ["Type=Link", "NoDisplay=true", "Hidden=true"] {
            assert_eq!(
                parse("x".into(), &format!("[Desktop Entry]\n{text}\n")),
                None
            );
        }
        assert!(parse("x".into(), "[Desktop Entry]\nNoDisplay=false\n").is_some());
    }

    #[test]
    fn escapes_are_undone() {
        assert_eq!(unescape(r"a\sb\\c\;d"), r"a b\c;d");
    }

    #[test]
    fn the_class_of_windows_comes_before_the_name() {
        let entries = [
            entry("firefox", "Name=Firefox"),
            entry("firefox-nightly", "StartupWMClass=Firefox"),
        ];
        assert_eq!(
            find_entry(&entries, "firefox").unwrap().id,
            "firefox-nightly"
        );
    }

    #[test]
    fn names_are_matched_in_turn() {
        let entries = [
            entry("nautilus", "Name=Files"),
            entry("org.kde.dolphin", "Name=Dolphin"),
            entry("alacritty", "Exec=/usr/bin/alacritty -e fish"),
        ];
        let id = |name| find_entry(&entries, name).map(|entry| entry.id.as_str());
        assert_eq!(id("org.gnome.Nautilus"), Some("nautilus"));
        assert_eq!(id("ORG.KDE.DOLPHIN"), Some("org.kde.dolphin"));
        assert_eq!(id("files"), Some("nautilus"));
        assert_eq!(id("/usr/bin/alacritty"), Some("alacritty"));
        assert_eq!(id(""), None);
        assert_eq!(id("unknown"), None);
    }

    #[test]
    fn the_users_entry_stands_in_for_the_systems() {
        let root = std::env::temp_dir().join(format!("oriel-apps-{}", std::process::id()));
        let own = root.join("own");
        let system = root.join("system");
        std::fs::create_dir_all(own.join("kde")).unwrap();
        std::fs::create_dir_all(&system).unwrap();
        std::fs::write(own.join("hidden.desktop"), "[Desktop Entry]\nHidden=true\n").unwrap();
        std::fs::write(own.join("kde/tool.desktop"), "[Desktop Entry]\nIcon=a\n").unwrap();
        std::fs::write(system.join("hidden.desktop"), "[Desktop Entry]\nIcon=b\n").unwrap();
        std::fs::write(system.join("shown.desktop"), "[Desktop Entry]\nIcon=c\n").unwrap();
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for dir in [&own, &system] {
            read_dir(dir, "", DEPTH, &mut seen, &mut entries);
        }
        let ids: Vec<_> = entries.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, ["kde-tool", "shown"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
