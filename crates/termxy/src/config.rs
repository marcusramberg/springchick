use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};

use crate::hints::Hints;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorStyle {
    Block,
    Bar,
    Underline,
    BlockHollow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyOnSelect {
    Off,
    Selection,
    Clipboard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub logo: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Copy,
    Paste,
    PasteSelection,
    ScrollPageUp,
    ScrollPageDown,
    ScrollToTop,
    ScrollToBottom,
    ScrollLines(i32),
    FontBigger(f32),
    FontSmaller(f32),
    FontReset,
    Hints(Hints),
    Unbind,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Keybind {
    pub mods: Mods,
    pub key: String,
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub font_families: Vec<String>,
    pub font_size: f32,
    pub background: Color,
    pub foreground: Color,
    pub palette: [Option<Color>; 256],
    pub cursor_color: Option<Color>,
    pub cursor_text: Option<Color>,
    pub selection_background: Option<Color>,
    pub selection_foreground: Option<Color>,
    pub cursor_style: CursorStyle,
    pub cursor_blink: Option<bool>,
    pub background_opacity: f32,
    pub padding_x: (f32, f32),
    pub padding_y: (f32, f32),
    pub padding_balance: bool,
    pub copy_on_select: CopyOnSelect,
    pub scrollback_limit: Option<usize>,
    pub keybinds: Vec<Keybind>,
}

fn kb(ctrl: bool, shift: bool, key: &str, action: Action) -> Keybind {
    Keybind {
        mods: Mods {
            ctrl,
            shift,
            alt: false,
            logo: false,
        },
        key: key.to_string(),
        action,
    }
}

fn default_keybinds() -> Vec<Keybind> {
    vec![
        kb(false, false, "copy", Action::Copy),
        kb(false, false, "paste", Action::Paste),
        kb(true, false, "insert", Action::Copy),
        kb(false, true, "insert", Action::PasteSelection),
        kb(true, true, "c", Action::Copy),
        kb(true, true, "v", Action::Paste),
        kb(true, false, "=", Action::FontBigger(1.0)),
        kb(true, false, "+", Action::FontBigger(1.0)),
        kb(true, false, "-", Action::FontSmaller(1.0)),
        kb(true, false, "0", Action::FontReset),
        kb(false, true, "page_up", Action::ScrollPageUp),
        kb(false, true, "page_down", Action::ScrollPageDown),
        kb(false, true, "home", Action::ScrollToTop),
        kb(false, true, "end", Action::ScrollToBottom),
    ]
}

impl Default for Config {
    fn default() -> Self {
        Config {
            font_families: Vec::new(),
            font_size: 12.0,
            background: Color {
                r: 0x28,
                g: 0x2c,
                b: 0x34,
            },
            foreground: Color {
                r: 0xff,
                g: 0xff,
                b: 0xff,
            },
            palette: [None; 256],
            cursor_color: None,
            cursor_text: None,
            selection_background: None,
            selection_foreground: None,
            cursor_style: CursorStyle::Block,
            cursor_blink: None,
            background_opacity: 1.0,
            padding_x: (2.0, 2.0),
            padding_y: (2.0, 2.0),
            padding_balance: false,
            copy_on_select: CopyOnSelect::Selection,
            scrollback_limit: Some(50_000_000),
            keybinds: default_keybinds(),
        }
    }
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.is_empty())
}

fn home_from(xdg_config_home: Option<String>, home: Option<String>) -> PathBuf {
    match (nonempty(xdg_config_home), nonempty(home)) {
        (Some(x), _) => PathBuf::from(x),
        (None, Some(h)) => PathBuf::from(h).join(".config"),
        _ => PathBuf::from(".config"),
    }
}

/// Where programs' settings are.
pub fn home() -> PathBuf {
    let var = |k: &str| std::env::var(k).ok();
    home_from(var("XDG_CONFIG_HOME"), var("HOME"))
}

struct Env {
    config_dir: PathBuf,
    theme_dirs: Vec<PathBuf>,
}

impl Env {
    fn from_vars(
        xdg_config_home: Option<String>,
        home: Option<String>,
        resources_dir: Option<String>,
        xdg_data_dirs: Option<String>,
    ) -> Env {
        let config_dir = home_from(xdg_config_home, home).join("ghostty");
        let mut theme_dirs = vec![config_dir.join("themes")];
        if let Some(r) = nonempty(resources_dir) {
            theme_dirs.push(PathBuf::from(r).join("themes"));
        }
        let data = nonempty(xdg_data_dirs).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        for d in data.split(':').filter(|d| !d.is_empty()) {
            theme_dirs.push(Path::new(d).join("ghostty").join("themes"));
        }
        Env {
            config_dir,
            theme_dirs,
        }
    }

    fn real() -> Env {
        let var = |k: &str| std::env::var(k).ok();
        Env::from_vars(
            var("XDG_CONFIG_HOME"),
            var("HOME"),
            var("GHOSTTY_RESOURCES_DIR"),
            var("XDG_DATA_DIRS"),
        )
    }
}

pub fn load() -> (Config, Vec<PathBuf>) {
    let env = Env::real();
    let roots = [
        env.config_dir.join("config"),
        env.config_dir.join("config.ghostty"),
    ];
    load_roots(&roots, &env)
}

pub fn load_from(path: &Path) -> (Config, Vec<PathBuf>) {
    load_roots(&[path.to_path_buf()], &Env::real())
}

type Lines = Vec<(String, String)>;

fn unquote(v: &str) -> String {
    let v = v.trim();
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        let mut out = String::new();
        let mut chars = v[1..v.len() - 1].chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        }
        out
    } else {
        v.to_string()
    }
}

fn parse_lines(text: &str) -> Lines {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            if !k.is_empty() {
                out.push((k.to_string(), unquote(v)));
            }
        }
    }
    out
}

fn read_lines(path: &Path) -> Option<Lines> {
    let bytes = std::fs::read(path).ok()?;
    Some(parse_lines(&String::from_utf8_lossy(&bytes)))
}

fn load_roots(roots: &[PathBuf], env: &Env) -> (Config, Vec<PathBuf>) {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut lines: Lines = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut queue: VecDeque<PathBuf> = roots.iter().cloned().collect();
    while let Some(path) = queue.pop_front() {
        let id = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen.insert(id) {
            continue;
        }
        let Some(file_lines) = read_lines(&path) else {
            if roots.contains(&path) {
                files.push(path);
            }
            continue;
        };
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        files.push(path);
        for (k, v) in file_lines {
            if k == "config-file" {
                if v.is_empty() {
                    queue.clear();
                } else {
                    let p = v.strip_prefix('?').unwrap_or(&v);
                    queue.push_back(dir.join(p));
                }
            } else {
                lines.push((k, v));
            }
        }
    }

    let mut cfg = Config::default();
    let theme = lines
        .iter()
        .rev()
        .find(|(k, _)| k == "theme")
        .map(|(_, v)| v.clone());
    if let Some(name) = theme.filter(|t| !t.is_empty())
        && let Some((tpath, tlines)) = find_theme(&name, env)
    {
        files.push(tpath);
        for (k, v) in &tlines {
            if is_theme_key(k) {
                apply(&mut cfg, &Config::default(), k, v);
            }
        }
    }
    let base = cfg.clone();
    for (k, v) in &lines {
        apply(&mut cfg, &base, k, v);
    }
    (cfg, files)
}

fn is_theme_key(k: &str) -> bool {
    matches!(
        k,
        "background"
            | "foreground"
            | "palette"
            | "cursor-color"
            | "cursor-text"
            | "selection-background"
            | "selection-foreground"
    )
}

fn find_theme(name: &str, env: &Env) -> Option<(PathBuf, Lines)> {
    let mut chosen = name.trim();
    if chosen.starts_with("light:") || chosen.starts_with("dark:") {
        let mut light = None;
        let mut dark = None;
        for part in chosen.split(',') {
            let part = part.trim();
            if let Some(v) = part.strip_prefix("light:") {
                light = Some(v.trim());
            } else if let Some(v) = part.strip_prefix("dark:") {
                dark = Some(v.trim());
            }
        }
        chosen = dark.or(light)?;
    }
    if chosen.is_empty() {
        return None;
    }
    let p = Path::new(chosen);
    if p.is_absolute() {
        return read_lines(p).map(|l| (p.to_path_buf(), l));
    }
    if chosen.contains('/') || chosen.contains("..") {
        return None;
    }
    env.theme_dirs.iter().find_map(|d| {
        let f = d.join(chosen);
        read_lines(&f).map(|l| (f, l))
    })
}

fn parse_bool(v: &str) -> Option<bool> {
    match v {
        "true" | "t" | "T" | "1" => Some(true),
        "false" | "f" | "F" | "0" => Some(false),
        _ => None,
    }
}

fn parse_int(v: &str) -> Option<i64> {
    let v = v.trim();
    let (neg, v) = match v.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, v.strip_prefix('+').unwrap_or(v)),
    };
    let n = if let Some(h) = v.strip_prefix("0x") {
        i64::from_str_radix(h, 16)
    } else if let Some(b) = v.strip_prefix("0b") {
        i64::from_str_radix(b, 2)
    } else if let Some(o) = v.strip_prefix("0o") {
        i64::from_str_radix(o, 8)
    } else {
        v.parse()
    }
    .ok()?;
    Some(if neg { -n } else { n })
}

fn parse_color(v: &str) -> Option<Color> {
    let v = v.trim();
    let hex = v.strip_prefix('#').unwrap_or(v);
    if hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let d = |i: usize| u8::from_str_radix(&hex[i..i + 1], 16).ok();
        let b = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        return match hex.len() {
            3 => Some(Color {
                r: d(0)? * 17,
                g: d(1)? * 17,
                b: d(2)? * 17,
            }),
            6 => Some(Color {
                r: b(0)?,
                g: b(2)?,
                b: b(4)?,
            }),
            _ => None,
        };
    }
    named_color(v)
}

fn named_color(name: &str) -> Option<Color> {
    let n: String = name
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    for prefix in ["gray", "grey"] {
        if let Some(num) = n.strip_prefix(prefix)
            && let Ok(p) = num.parse::<u32>()
            && p <= 100
        {
            let v = (p as f32 * 2.55).round() as u8;
            return Some(Color { r: v, g: v, b: v });
        }
    }
    let (r, g, b) = match n.as_str() {
        "black" => (0, 0, 0),
        "white" => (255, 255, 255),
        "red" => (255, 0, 0),
        "green" => (0, 255, 0),
        "blue" => (0, 0, 255),
        "yellow" => (255, 255, 0),
        "cyan" | "aqua" => (0, 255, 255),
        "magenta" | "fuchsia" => (255, 0, 255),
        "orange" => (255, 165, 0),
        "purple" => (160, 32, 240),
        "brown" => (165, 42, 42),
        "pink" => (255, 192, 203),
        "gray" | "grey" => (190, 190, 190),
        "darkgray" | "darkgrey" => (169, 169, 169),
        "lightgray" | "lightgrey" => (211, 211, 211),
        "dimgray" | "dimgrey" => (105, 105, 105),
        "slategray" | "slategrey" => (112, 128, 144),
        "whitesmoke" => (245, 245, 245),
        "silver" => (192, 192, 192),
        "navy" | "navyblue" => (0, 0, 128),
        "teal" => (0, 128, 128),
        "maroon" => (176, 48, 96),
        "olive" => (128, 128, 0),
        "lime" => (0, 255, 0),
        "gold" => (255, 215, 0),
        "violet" => (238, 130, 238),
        "indigo" => (75, 0, 130),
        "orchid" => (218, 112, 214),
        "salmon" => (250, 128, 114),
        "tomato" => (255, 99, 71),
        "coral" => (255, 127, 80),
        "khaki" => (240, 230, 140),
        "beige" => (245, 245, 220),
        "ivory" => (255, 255, 240),
        "turquoise" => (64, 224, 208),
        "tan" => (210, 180, 140),
        "crimson" => (220, 20, 60),
        "firebrick" => (178, 34, 34),
        "skyblue" => (135, 206, 235),
        "steelblue" => (70, 130, 180),
        "royalblue" => (65, 105, 225),
        "lightblue" => (173, 216, 230),
        "darkblue" => (0, 0, 139),
        "darkred" => (139, 0, 0),
        "darkgreen" => (0, 100, 0),
        "lightgreen" => (144, 238, 144),
        "forestgreen" => (34, 139, 34),
        "seagreen" => (46, 139, 87),
        _ => return None,
    };
    Some(Color { r, g, b })
}

fn parse_pair(v: &str) -> Option<(f32, f32)> {
    let num = |s: &str| {
        s.trim()
            .parse::<f32>()
            .ok()
            .filter(|f| f.is_finite() && *f >= 0.0)
    };
    match v.split_once(',') {
        Some((a, b)) => Some((num(a)?, num(b)?)),
        None => {
            let a = num(v)?;
            Some((a, a))
        }
    }
}

fn apply(cfg: &mut Config, base: &Config, key: &str, v: &str) {
    let v = v.trim();
    let reset = v.is_empty();
    let opt_color = |cur: &mut Option<Color>, b: Option<Color>| {
        if reset {
            *cur = b;
        } else if let Some(c) = parse_color(v) {
            *cur = Some(c);
        } else if v.starts_with("cell-") {
            *cur = None;
        }
    };
    match key {
        "font-family" => {
            if reset {
                cfg.font_families.clear();
            } else {
                cfg.font_families.push(v.to_string());
            }
        }
        "font-size" => {
            if reset {
                cfg.font_size = base.font_size;
            } else if let Ok(f) = v.parse::<f32>()
                && f.is_finite()
                && f > 0.0
            {
                cfg.font_size = f;
            }
        }
        "background" => {
            if reset {
                cfg.background = base.background;
            } else if let Some(c) = parse_color(v) {
                cfg.background = c;
            }
        }
        "foreground" => {
            if reset {
                cfg.foreground = base.foreground;
            } else if let Some(c) = parse_color(v) {
                cfg.foreground = c;
            }
        }
        "palette" => {
            if reset {
                cfg.palette = base.palette;
            } else if let Some((n, c)) = v.split_once('=')
                && let Some(n) = parse_int(n)
                && (0..256).contains(&n)
                && let Some(c) = parse_color(c)
            {
                cfg.palette[n as usize] = Some(c);
            }
        }
        "cursor-color" => opt_color(&mut cfg.cursor_color, base.cursor_color),
        "cursor-text" => opt_color(&mut cfg.cursor_text, base.cursor_text),
        "selection-background" => {
            opt_color(&mut cfg.selection_background, base.selection_background)
        }
        "selection-foreground" => {
            opt_color(&mut cfg.selection_foreground, base.selection_foreground)
        }
        "cursor-style" => {
            cfg.cursor_style = match v {
                "" => base.cursor_style,
                "block" => CursorStyle::Block,
                "bar" => CursorStyle::Bar,
                "underline" => CursorStyle::Underline,
                "block_hollow" => CursorStyle::BlockHollow,
                _ => cfg.cursor_style,
            }
        }
        "cursor-style-blink" => {
            if reset {
                cfg.cursor_blink = base.cursor_blink;
            } else if let Some(b) = parse_bool(v) {
                cfg.cursor_blink = Some(b);
            }
        }
        "background-opacity" => {
            if reset {
                cfg.background_opacity = base.background_opacity;
            } else if let Ok(f) = v.parse::<f32>()
                && f.is_finite()
            {
                cfg.background_opacity = f.clamp(0.0, 1.0);
            }
        }
        "window-padding-x" => {
            if reset {
                cfg.padding_x = base.padding_x;
            } else if let Some(p) = parse_pair(v) {
                cfg.padding_x = p;
            }
        }
        "window-padding-y" => {
            if reset {
                cfg.padding_y = base.padding_y;
            } else if let Some(p) = parse_pair(v) {
                cfg.padding_y = p;
            }
        }
        "window-padding-balance" => {
            if reset {
                cfg.padding_balance = base.padding_balance;
            } else if let Some(b) = parse_bool(v) {
                cfg.padding_balance = b;
            }
        }
        "copy-on-select" => {
            cfg.copy_on_select = match v {
                "" => base.copy_on_select,
                "clipboard" => CopyOnSelect::Clipboard,
                "true" => CopyOnSelect::Selection,
                "false" => CopyOnSelect::Off,
                _ => cfg.copy_on_select,
            }
        }
        "scrollback-limit" | "scrollback-limit-bytes" => {
            if reset {
                cfg.scrollback_limit = base.scrollback_limit;
            } else if let Ok(n) = v.parse::<usize>() {
                cfg.scrollback_limit = Some(n);
            }
        }
        "keybind" => apply_keybind(cfg, base, v),
        _ => {}
    }
}

fn find_sep(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    (1..b.len()).find(|&i| b[i] == b'=' && b[i - 1] != b'+')
}

fn parse_trigger(t: &str) -> Option<(Mods, String)> {
    let (mod_part, key) = if t == "+" {
        ("", "+")
    } else if let Some(head) = t.strip_suffix("++") {
        (head, "+")
    } else {
        match t.rsplit_once('+') {
            Some((m, k)) => (m, k),
            None => ("", t),
        }
    };
    let mut mods = Mods::default();
    for m in mod_part.split('+').filter(|m| !m.is_empty()) {
        match m.trim().to_lowercase().as_str() {
            "ctrl" | "control" => mods.ctrl = true,
            "shift" => mods.shift = true,
            "alt" | "option" => mods.alt = true,
            "super" | "cmd" | "command" | "logo" | "win" => mods.logo = true,
            _ => return None,
        }
    }
    let key = key.trim().to_lowercase();
    let key = match key.as_str() {
        "plus" => "+".to_string(),
        "equal" => "=".to_string(),
        "minus" => "-".to_string(),
        "comma" => ",".to_string(),
        "" => return None,
        _ => key,
    };
    Some((mods, key))
}

fn parse_action(a: &str) -> Option<Action> {
    let (name, arg) = match a.split_once(':') {
        Some((n, r)) => (n, Some(r)),
        None => (a, None),
    };
    Some(match name {
        "copy_to_clipboard" => Action::Copy,
        "paste_from_clipboard" => Action::Paste,
        "paste_from_selection" => Action::PasteSelection,
        "scroll_page_up" => Action::ScrollPageUp,
        "scroll_page_down" => Action::ScrollPageDown,
        "scroll_to_top" => Action::ScrollToTop,
        "scroll_to_bottom" => Action::ScrollToBottom,
        "scroll_page_lines" => Action::ScrollLines(arg?.trim().parse().ok()?),
        "increase_font_size" => {
            Action::FontBigger(arg.and_then(|s| s.trim().parse().ok()).unwrap_or(1.0))
        }
        "decrease_font_size" => {
            Action::FontSmaller(arg.and_then(|s| s.trim().parse().ok()).unwrap_or(1.0))
        }
        "reset_font_size" => Action::FontReset,
        "unbind" => Action::Unbind,
        _ => return None,
    })
}

fn apply_keybind(cfg: &mut Config, base: &Config, v: &str) {
    if v.is_empty() {
        cfg.keybinds = base.keybinds.clone();
        return;
    }
    if v == "clear" {
        cfg.keybinds.clear();
        return;
    }
    let mut s = v;
    loop {
        let Some(rest) = ["all:", "global:", "unconsumed:", "performable:"]
            .iter()
            .find_map(|p| s.strip_prefix(p))
        else {
            break;
        };
        s = rest;
    }
    let Some(i) = find_sep(s) else { return };
    let (trigger, action) = (s[..i].trim(), s[i + 1..].trim());
    if trigger.contains('>') {
        return;
    }
    if let Some((table, _)) = trigger.split_once('/')
        && !table.is_empty()
        && !table.contains('+')
    {
        return;
    }
    let Some((mods, key)) = parse_trigger(trigger) else {
        return;
    };
    cfg.keybinds.retain(|k| !(k.mods == mods && k.key == key));
    match parse_action(action) {
        Some(Action::Unbind) | None => {}
        Some(action) => cfg.keybinds.push(Keybind { mods, key, action }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static N: AtomicU32 = AtomicU32::new(0);

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "termxy-config-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    fn env(dir: &Path) -> Env {
        Env {
            config_dir: dir.to_path_buf(),
            theme_dirs: vec![dir.join("themes")],
        }
    }

    fn run(text: &str) -> Config {
        let d = tmp();
        let p = write(&d, "config", text);
        load_roots(&[p], &env(&d)).0
    }

    fn c(r: u8, g: u8, b: u8) -> Color {
        Color { r, g, b }
    }

    fn find<'a>(cfg: &'a Config, ctrl: bool, shift: bool, key: &str) -> Option<&'a Action> {
        cfg.keybinds
            .iter()
            .find(|k| k.mods.ctrl == ctrl && k.mods.shift == shift && !k.mods.alt && k.key == key)
            .map(|k| &k.action)
    }

    #[test]
    fn defaults_when_missing() {
        let d = tmp();
        let (cfg, files) = load_roots(&[d.join("nope")], &env(&d));
        assert_eq!(cfg, Config::default());
        assert_eq!(files, vec![d.join("nope")]);
    }

    #[test]
    fn basic_values_and_last_wins() {
        let cfg = run(
            "font-size = 9.75\nfont-size = 11\nbackground-opacity = 0.9\nwindow-padding-x = 4,6\nwindow-padding-y = 8\nwindow-padding-balance = true\ncopy-on-select = clipboard\ncursor-style = bar\ncursor-style-blink = false\nscrollback-limit = 1000\n",
        );
        assert_eq!(cfg.font_size, 11.0);
        assert_eq!(cfg.background_opacity, 0.9);
        assert_eq!(cfg.padding_x, (4.0, 6.0));
        assert_eq!(cfg.padding_y, (8.0, 8.0));
        assert!(cfg.padding_balance);
        assert_eq!(cfg.copy_on_select, CopyOnSelect::Clipboard);
        assert_eq!(cfg.cursor_style, CursorStyle::Bar);
        assert_eq!(cfg.cursor_blink, Some(false));
        assert_eq!(cfg.scrollback_limit, Some(1000));
    }

    #[test]
    fn empty_value_resets() {
        let cfg = run(
            "font-size = 20\nfont-size =\nbackground = #000000\nbackground =\ncursor-color = red\ncursor-color =\npalette = 1=#fff\npalette =\nwindow-padding-x = 9\nwindow-padding-x =\n",
        );
        let def = Config::default();
        assert_eq!(cfg.font_size, def.font_size);
        assert_eq!(cfg.background, def.background);
        assert_eq!(cfg.cursor_color, None);
        assert_eq!(cfg.palette[1], None);
        assert_eq!(cfg.padding_x, def.padding_x);
    }

    #[test]
    fn font_family_appends_and_resets() {
        let cfg = run("font-family = A\nfont-family = \"B C\"\nfont-family = D\n");
        assert_eq!(cfg.font_families, ["A", "B C", "D"]);
        let cfg = run("font-family = A\nfont-family =\nfont-family = E\n");
        assert_eq!(cfg.font_families, ["E"]);
    }

    #[test]
    fn quoted_values() {
        let cfg = run("font-family = \"IBM \\\"Plex\\\" Mono\"\nbackground = \"#102030\"\n");
        assert_eq!(cfg.font_families, ["IBM \"Plex\" Mono"]);
        assert_eq!(cfg.background, c(0x10, 0x20, 0x30));
    }

    #[test]
    fn color_forms() {
        assert_eq!(parse_color("#abc"), Some(c(0xaa, 0xbb, 0xcc)));
        assert_eq!(parse_color("#102030"), Some(c(0x10, 0x20, 0x30)));
        assert_eq!(parse_color("102030"), Some(c(0x10, 0x20, 0x30)));
        assert_eq!(parse_color("FFF"), Some(c(255, 255, 255)));
        assert_eq!(parse_color("Red"), Some(c(255, 0, 0)));
        assert_eq!(parse_color("dark gray"), Some(c(169, 169, 169)));
        assert_eq!(parse_color("grey50"), Some(c(128, 128, 128)));
        assert_eq!(parse_color("#12"), None);
        assert_eq!(parse_color("#ééé"), None);
        assert_eq!(parse_color("nonsense"), None);
    }

    #[test]
    fn palette_index_radixes() {
        let cfg = run(
            "palette = 1=#111111\npalette = 0x0a=#222222\npalette = 0b11=#333333\npalette = 0o10=#444444\npalette = 256=#555555\npalette = x=#666666\npalette = 2=zzz\n",
        );
        assert_eq!(cfg.palette[1], Some(c(0x11, 0x11, 0x11)));
        assert_eq!(cfg.palette[10], Some(c(0x22, 0x22, 0x22)));
        assert_eq!(cfg.palette[3], Some(c(0x33, 0x33, 0x33)));
        assert_eq!(cfg.palette[8], Some(c(0x44, 0x44, 0x44)));
        assert_eq!(cfg.palette[2], None);
        assert_eq!(cfg.palette.iter().flatten().count(), 4);
    }

    #[test]
    fn lenient_on_garbage() {
        let cfg = run(
            "???\n= x\nfont-size = abc\nfont-size = -3\nbackground = nope\nkeybind = ctrl+\nkeybind = bogus+a=copy_to_clipboard\nwindow-padding-x = q\n\u{0}\n",
        );
        assert_eq!(cfg, Config::default());
        let d = tmp();
        let p = d.join("bin");
        std::fs::write(&p, [0xffu8, 0xfe, b'=', 0x80]).unwrap();
        let _ = load_roots(&[p], &env(&d));
    }

    #[test]
    fn config_file_relative_optional_and_order() {
        let d = tmp();
        write(
            &d,
            "sub/inc.conf",
            "font-size = 15\nconfig-file = deeper.conf\n",
        );
        write(&d, "sub/deeper.conf", "font-size = 16\n");
        write(&d, "other.conf", "background = #111111\n");
        let main = write(
            &d,
            "config",
            "config-file = sub/inc.conf\nconfig-file = ?missing.conf\nconfig-file = ?other.conf\nfont-size = 10\nbackground = #222222\n",
        );
        let (cfg, files) = load_roots(&[main.clone()], &env(&d));
        assert_eq!(cfg.font_size, 16.0);
        assert_eq!(cfg.background, c(0x11, 0x11, 0x11));
        assert_eq!(
            files,
            vec![
                main,
                d.join("sub/inc.conf"),
                d.join("other.conf"),
                d.join("sub/deeper.conf")
            ]
        );
    }

    #[test]
    fn config_file_cycle_cut() {
        let d = tmp();
        write(&d, "a", "config-file = b\nfont-size = 11\n");
        write(
            &d,
            "b",
            "config-file = a\nconfig-file = b\nfont-size = 12\n",
        );
        let (cfg, files) = load_roots(&[d.join("a")], &env(&d));
        assert_eq!(cfg.font_size, 12.0);
        assert_eq!(files.len(), 2);
    }

    #[test]
    fn config_file_empty_clears_pending() {
        let d = tmp();
        write(&d, "b", "font-size = 12\n");
        let main = write(&d, "config", "config-file = b\nconfig-file =\n");
        assert_eq!(load_roots(&[main], &env(&d)).0.font_size, 12.0);
        let d = tmp();
        write(&d, "b", "font-size = 12\n");
        let main = write(
            &d,
            "config",
            "config-file = b\nconfig-file =\nconfig-file = c\n",
        );
        assert_eq!(load_roots(&[main], &env(&d)).0.font_size, 12.0);
    }

    #[test]
    fn theme_by_name_with_explicit_override_any_order() {
        let d = tmp();
        write(
            &d,
            "themes/mine",
            "background = 101010\nforeground = #eeeeee\npalette = 1=#aa0000\npalette = 2=#00aa00\nfont-size = 99\nselection-background = 333333\n",
        );
        let cfg = run_with(
            &d,
            "background = #ff0000\ntheme = mine\npalette = 1=#0000aa\n",
        );
        assert_eq!(cfg.background, c(255, 0, 0));
        assert_eq!(cfg.foreground, c(0xee, 0xee, 0xee));
        assert_eq!(cfg.palette[1], Some(c(0, 0, 0xaa)));
        assert_eq!(cfg.palette[2], Some(c(0, 0xaa, 0)));
        assert_eq!(cfg.selection_background, Some(c(0x33, 0x33, 0x33)));
        assert_eq!(cfg.font_size, 12.0);
    }

    fn run_with(d: &Path, text: &str) -> Config {
        let p = write(d, "config", text);
        load_roots(&[p], &env(d)).0
    }

    #[test]
    fn theme_in_included_file_and_files_list() {
        let d = tmp();
        write(&d, "themes/t", "foreground = #010203\n");
        write(&d, "inc", "theme = t\n");
        let main = write(&d, "config", "config-file = inc\n");
        let (cfg, files) = load_roots(&[main], &env(&d));
        assert_eq!(cfg.foreground, c(1, 2, 3));
        assert!(files.contains(&d.join("themes/t")));
    }

    #[test]
    fn theme_light_dark_and_absolute() {
        let d = tmp();
        write(&d, "themes/day", "background = ffffff\n");
        write(&d, "themes/night", "background = 000001\n");
        let cfg = run_with(&d, "theme = light:day,dark:night\n");
        assert_eq!(cfg.background, c(0, 0, 1));
        let cfg = run_with(&d, "theme = dark:night,light:day\n");
        assert_eq!(cfg.background, c(0, 0, 1));
        let abs = write(&d, "elsewhere/x", "background = 020304\n");
        let cfg = run_with(&d, &format!("theme = {}\n", abs.display()));
        assert_eq!(cfg.background, c(2, 3, 4));
        let cfg = run_with(&d, "theme = missing\n");
        assert_eq!(cfg.background, Config::default().background);
    }

    #[test]
    fn theme_dirs_derived_from_environment() {
        let e = Env::from_vars(
            Some("/xdg".into()),
            Some("/home/u".into()),
            Some("/res".into()),
            Some("/a:/b".into()),
        );
        assert_eq!(e.config_dir, PathBuf::from("/xdg/ghostty"));
        assert_eq!(
            e.theme_dirs,
            [
                "/xdg/ghostty/themes",
                "/res/themes",
                "/a/ghostty/themes",
                "/b/ghostty/themes"
            ]
            .map(PathBuf::from)
        );
        let e = Env::from_vars(None, Some("/home/u".into()), None, None);
        assert_eq!(e.config_dir, PathBuf::from("/home/u/.config/ghostty"));
    }

    #[test]
    fn theme_found_in_resource_dir() {
        let d = tmp();
        write(&d, "res/themes/found", "foreground = 0a0b0c\n");
        let e = Env::from_vars(
            Some(d.join("cfg").display().to_string()),
            None,
            Some(d.join("res").display().to_string()),
            None,
        );
        let p = write(&d, "config", "theme = found\n");
        assert_eq!(load_roots(&[p], &e).0.foreground, c(10, 11, 12));
    }

    #[test]
    fn keybind_defaults_and_overrides() {
        let cfg = run("");
        assert_eq!(find(&cfg, true, true, "c"), Some(&Action::Copy));
        assert_eq!(
            find(&cfg, false, true, "insert"),
            Some(&Action::PasteSelection)
        );
        assert_eq!(find(&cfg, true, false, "0"), Some(&Action::FontReset));
        let cfg = run(
            "keybind = ctrl+shift+c=paste_from_clipboard\nkeybind = ctrl+shift+v=unbind\nkeybind = shift+page_up=scroll_page_lines:-5\nkeybind = ctrl+shift+x=copy_to_clipboard\nkeybind = ctrl+==increase_font_size:2\n",
        );
        assert_eq!(find(&cfg, true, true, "c"), Some(&Action::Paste));
        assert_eq!(find(&cfg, true, true, "v"), None);
        assert_eq!(
            find(&cfg, false, true, "page_up"),
            Some(&Action::ScrollLines(-5))
        );
        assert_eq!(find(&cfg, true, true, "x"), Some(&Action::Copy));
        assert_eq!(find(&cfg, true, false, "="), Some(&Action::FontBigger(2.0)));
        assert_eq!(find(&cfg, true, false, "+"), Some(&Action::FontBigger(1.0)));
    }

    #[test]
    fn keybind_unsupported_action_removes_default() {
        let cfg = run(
            "keybind = ctrl+shift+c=new_tab\nkeybind = ctrl+enter=unbind\nkeybind = shift+home=text:abc\n",
        );
        assert_eq!(find(&cfg, true, true, "c"), None);
        assert_eq!(find(&cfg, false, true, "home"), None);
        assert_eq!(find(&cfg, true, true, "v"), Some(&Action::Paste));
    }

    #[test]
    fn keybind_clear_and_reset() {
        let cfg = run("keybind = clear\nkeybind = ctrl+k=scroll_to_top\n");
        assert_eq!(cfg.keybinds.len(), 1);
        assert_eq!(find(&cfg, true, false, "k"), Some(&Action::ScrollToTop));
        let cfg = run("keybind = clear\nkeybind =\n");
        assert_eq!(cfg.keybinds, default_keybinds());
    }

    #[test]
    fn keybind_prefixes_and_sequences() {
        let cfg = run(
            "keybind = performable:ctrl+k=scroll_page_down\nkeybind = global:unconsumed:alt+j=scroll_to_bottom\nkeybind = ctrl+a>c=copy_to_clipboard\nkeybind = ctrl+shift+v>x=unbind\n",
        );
        assert_eq!(find(&cfg, true, false, "k"), Some(&Action::ScrollPageDown));
        assert!(
            cfg.keybinds
                .iter()
                .any(|k| k.mods.alt && k.key == "j" && k.action == Action::ScrollToBottom)
        );
        assert_eq!(find(&cfg, true, false, "a"), None);
        assert_eq!(find(&cfg, true, true, "v"), Some(&Action::Paste));
    }

    #[test]
    fn keybind_plus_key_and_aliases() {
        let cfg = run(
            "keybind = ctrl+shift+plus=decrease_font_size:3\nkeybind = super+equal=reset_font_size\n",
        );
        assert_eq!(find(&cfg, true, true, "+"), Some(&Action::FontSmaller(3.0)));
        assert!(
            cfg.keybinds
                .iter()
                .any(|k| k.mods.logo && k.key == "=" && k.action == Action::FontReset)
        );
    }

    #[test]
    fn explicit_empty_reset_keeps_theme_colour() {
        let d = tmp();
        write(&d, "themes/t", "background = 111111\n");
        let cfg = run_with(&d, "theme = t\nbackground = #ffffff\nbackground =\n");
        assert_eq!(cfg.background, c(0x11, 0x11, 0x11));
    }
}
