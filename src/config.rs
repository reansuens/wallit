//! Settings: built in defaults, then the config file, then command line flags.
//!
//! The config file is plain sections with `key = value` lines. Quotes around values are optional,
//! `#` starts a comment. See `pano_wall --init-config` for a commented example.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fit {
    Cover,
    Fill,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Beyond {
    Clamp,
    Wrap,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Easing {
    Smooth,
    Linear,
    EaseOut,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Backend {
    Auto,
    Ext,
    Mango,
    Hyprland,
    Sway,
    Niri,
    None,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Missing {
    Default,
    Previous,
}

/// Where the pictures come from.
#[derive(Clone, Debug, PartialEq)]
pub enum Images {
    /// one picture per workspace number (from [windows] keys and/or a folder of numbered files)
    PerWorkspace(BTreeMap<u32, PathBuf>),
    /// one long picture cut into equal slices
    Panorama(PathBuf),
}

#[derive(Clone, Debug)]
pub struct MonitorRule {
    pub on: bool,
    pub fit: Fit,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub images: Option<Images>,
    pub count: usize,
    pub default_image: Option<PathBuf>,
    pub missing: Missing,
    pub backend: Backend,
    pub cache_dir: PathBuf,
    pub stop: Vec<String>,
    pub replace: bool,
    pub slide: f64,
    pub slide_max: f64,
    pub easing: Easing,
    pub beyond: Beyond,
    pub monitor_default: MonitorRule,
    pub monitors: BTreeMap<String, MonitorRule>,
    pub config_path: Option<PathBuf>,
    pub debug: bool,
}

/// What the command line asked for besides settings.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Run,
    Help,
    Version,
    Check,
    PrintConfig,
    InitConfig { force: bool },
    ListWorkspaces,
    BuildCache,
}

pub struct Problem {
    pub fatal: bool,
    pub text: String,
}

// ---------- defaults ----------

pub const DEFAULT_SLIDE: f64 = 0.16;

pub fn default_cache_dir() -> PathBuf {
    match std::env::var("XDG_CACHE_HOME") {
        Ok(d) if !d.is_empty() => PathBuf::from(d).join("pano_wall"),
        _ => home().join(".cache/pano_wall"),
    }
}

pub fn default_config_path() -> PathBuf {
    match std::env::var("XDG_CONFIG_HOME") {
        Ok(d) if !d.is_empty() => PathBuf::from(d).join("pano_wall/config.toml"),
        _ => home().join(".config/pano_wall/config.toml"),
    }
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
}

impl Default for Config {
    fn default() -> Self {
        Config {
            images: None,
            count: 0,
            default_image: None,
            missing: Missing::Default,
            backend: Backend::Auto,
            cache_dir: default_cache_dir(),
            stop: Vec::new(),
            replace: true,
            slide: DEFAULT_SLIDE,
            slide_max: 0.0,
            easing: Easing::Smooth,
            beyond: Beyond::Clamp,
            monitor_default: MonitorRule { on: true, fit: Fit::Cover },
            monitors: BTreeMap::new(),
            config_path: None,
            debug: false,
        }
    }
}

impl Config {
    /// slide time in seconds for a jump of `steps` slices
    pub fn slide_time(&self, steps: f64) -> f64 {
        if self.slide <= 0.0 {
            return 0.0;
        }
        // today's curve: 0.16 s for one step, 0.025 s more per extra step, at most 0.30 s,
        // all of it scaled by the chosen one step time
        let k = self.slide / DEFAULT_SLIDE;
        let max = if self.slide_max > 0.0 { self.slide_max } else { 0.30 * k };
        (self.slide + 0.025 * k * (steps - 1.0).max(0.0)).min(max.max(self.slide))
    }

    pub fn rule(&self, output: &str) -> MonitorRule {
        self.monitors.get(output).cloned().unwrap_or_else(|| self.monitor_default.clone())
    }

    /// slice index (0 based) for a workspace number reported by the compositor
    pub fn slice_for(&self, number: u32) -> usize {
        let n = self.count.max(1) as u32;
        // workspace 0 is the one on the 0 key, the tenth
        let num = if number == 0 { 10 } else { number };
        let idx = match self.beyond {
            Beyond::Clamp => num.clamp(1, n),
            Beyond::Wrap => (num - 1) % n + 1,
        };
        (idx - 1) as usize
    }

    /// image path for slice i (0 based) in per workspace mode, after the missing rule
    pub fn image_for(&self, i: usize) -> Option<PathBuf> {
        let map = match &self.images {
            Some(Images::PerWorkspace(m)) => m,
            _ => return self.default_image.clone(),
        };
        let num = i as u32 + 1;
        if let Some(p) = map.get(&num) {
            return Some(p.clone());
        }
        let previous = || {
            map.range(..num).next_back().or_else(|| map.range(num..).next()).map(|(_, p)| p.clone())
        };
        match self.missing {
            Missing::Default => self.default_image.clone().or_else(previous),
            Missing::Previous => previous().or_else(|| self.default_image.clone()),
        }
    }
}

// ---------- words ----------

const NUMBER_WORDS: [&str; 21] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve",
    "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen", "twenty",
];

/// workspace number of a [windows] key: words zero to twenty or plain numbers, zero and 0 mean 10
pub fn workspace_key(key: &str) -> Option<u32> {
    let k = key.trim().to_ascii_lowercase();
    let n = if let Some(i) = NUMBER_WORDS.iter().position(|w| *w == k) {
        i as u32
    } else {
        k.parse::<u32>().ok()?
    };
    Some(if n == 0 { 10 } else { n })
}

fn word_of(n: u32) -> String {
    match n {
        10 => "zero".into(),
        1..=9 | 11..=20 => NUMBER_WORDS[n as usize].into(),
        _ => n.to_string(),
    }
}

pub fn expand_path(v: &str, base: Option<&Path>) -> PathBuf {
    let v = v.trim();
    if v == "~" {
        return home();
    }
    if let Some(rest) = v.strip_prefix("~/") {
        return home().join(rest);
    }
    let p = PathBuf::from(v);
    match base {
        Some(b) if p.is_relative() => b.join(p),
        _ => p,
    }
}

fn yes_no(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "yes" | "on" | "true" | "1" => Some(true),
        "no" | "off" | "false" | "0" => Some(false),
        _ => None,
    }
}

fn parse_backend(v: &str) -> Option<Backend> {
    Some(match v.to_ascii_lowercase().as_str() {
        "auto" => Backend::Auto,
        "ext" | "ext-workspace" | "ext_workspace" | "wayland" => Backend::Ext,
        "mango" | "mangowc" | "mmsg" => Backend::Mango,
        "hyprland" | "hypr" => Backend::Hyprland,
        "sway" | "i3" => Backend::Sway,
        "niri" => Backend::Niri,
        "none" | "off" | "static" => Backend::None,
        _ => return None,
    })
}

pub fn backend_name(b: Backend) -> &'static str {
    match b {
        Backend::Auto => "auto",
        Backend::Ext => "ext",
        Backend::Mango => "mango",
        Backend::Hyprland => "hyprland",
        Backend::Sway => "sway",
        Backend::Niri => "niri",
        Backend::None => "none",
    }
}

fn parse_fit(v: &str) -> Option<Fit> {
    match v.to_ascii_lowercase().as_str() {
        "cover" | "crop" => Some(Fit::Cover),
        "fill" | "stretch" => Some(Fit::Fill),
        _ => None,
    }
}

fn parse_easing(v: &str) -> Option<Easing> {
    match v.to_ascii_lowercase().replace('_', "-").as_str() {
        "smooth" | "ease-in-out" | "ease" => Some(Easing::Smooth),
        "linear" => Some(Easing::Linear),
        "ease-out" | "out" => Some(Easing::EaseOut),
        _ => None,
    }
}

fn parse_beyond(v: &str) -> Option<Beyond> {
    match v.to_ascii_lowercase().as_str() {
        "clamp" | "last" | "stop" => Some(Beyond::Clamp),
        "wrap" | "loop" | "repeat" => Some(Beyond::Wrap),
        _ => None,
    }
}

/// seconds for a one step slide: fast, normal, slow, instant, or a number like 0.2 or 0.2s or 200ms
fn parse_speed(v: &str) -> Option<f64> {
    let v = v.trim().to_ascii_lowercase();
    match v.as_str() {
        "fast" => return Some(0.10),
        "normal" | "default" => return Some(DEFAULT_SLIDE),
        "slow" => return Some(0.26),
        "instant" | "none" | "off" => return Some(0.0),
        _ => {}
    }
    let (num, scale) = if let Some(n) = v.strip_suffix("ms") {
        (n, 0.001)
    } else if let Some(n) = v.strip_suffix('s') {
        (n, 1.0)
    } else {
        (v.as_str(), 1.0)
    };
    let s = num.trim().parse::<f64>().ok()? * scale;
    if (0.0..=10.0).contains(&s) {
        Some(s)
    } else {
        None
    }
}

fn parse_monitor_rule(v: &str, base: &MonitorRule) -> Result<MonitorRule, String> {
    let mut r = base.clone();
    for w in v.split(',').map(|w| w.trim()).filter(|w| !w.is_empty()) {
        if let Some(b) = yes_no(w) {
            r.on = b;
        } else if let Some(f) = parse_fit(w) {
            r.fit = f;
        } else {
            return Err(format!("unknown word '{}', use on, off, cover or fill", w));
        }
    }
    Ok(r)
}

fn list(v: &str) -> Vec<String> {
    v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

// ---------- the file ----------

#[derive(Default)]
struct FileSources {
    windows: BTreeMap<u32, PathBuf>,
    dir: Option<PathBuf>,
    panorama: Option<PathBuf>,
    slices: Option<usize>,
    count: Option<usize>,
}

fn unquote(v: &str) -> &str {
    let v = v.trim();
    if v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\''))) {
        &v[1..v.len() - 1]
    } else {
        v
    }
}

// strip a # comment that is not inside quotes
fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    for (i, c) in line.char_indices() {
        match (quote, c) {
            (None, '"') | (None, '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '#') => return &line[..i],
            _ => {}
        }
    }
    line
}

fn parse_file(text: &str, file: &Path, cfg: &mut Config, src: &mut FileSources, problems: &mut Vec<Problem>) {
    let base = file.parent().map(|p| p.to_path_buf());
    let base = base.as_deref();
    let fname = file.display().to_string();
    let mut section = String::from("general");
    let mut monitor_lines: Vec<(usize, String, String)> = Vec::new();
    for (ln, raw) in text.lines().enumerate() {
        let ln = ln + 1;
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let warn = |problems: &mut Vec<Problem>, fatal: bool, msg: String| {
            problems.push(Problem { fatal, text: format!("{} line {}: {}", fname, ln, msg) })
        };
        if line.starts_with('[') {
            if !line.ends_with(']') {
                warn(problems, false, format!("section header '{}' has no closing ]", line));
                continue;
            }
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            match section.as_str() {
                "general" | "windows" | "workspaces" | "folder" | "panorama" | "motion" | "behavior" | "behaviour"
                | "monitors" => {}
                _ => warn(problems, false, format!("unknown section [{}], its keys are ignored", section)),
            }
            continue;
        }
        let (key, val) = match line.split_once('=') {
            Some((k, v)) => (unquote(k).trim().to_string(), unquote(v).to_string()),
            None => {
                warn(problems, false, format!("'{}' is not a key = value line, ignored", line));
                continue;
            }
        };
        let k = key.to_ascii_lowercase();
        let bad = |problems: &mut Vec<Problem>, hint: &str| {
            warn(problems, false, format!("[{}] {} = {} is not valid, {}. Using the default", section, key, val, hint))
        };
        match section.as_str() {
            "general" => match k.as_str() {
                "backend" => match parse_backend(&val) {
                    Some(b) => cfg.backend = b,
                    None => bad(problems, "use auto, ext, mango, hyprland, sway, niri or none"),
                },
                "cache" | "cache_dir" => cfg.cache_dir = expand_path(&val, base),
                "stop" | "stop_others" => cfg.stop = list(&val),
                "replace" => match yes_no(&val) {
                    Some(b) => cfg.replace = b,
                    None => bad(problems, "use yes or no"),
                },
                _ => warn(problems, false, format!("unknown key '{}' in [general], ignored", key)),
            },
            "windows" | "workspaces" => match k.as_str() {
                "default" => cfg.default_image = Some(expand_path(&val, base)),
                "missing" => match val.to_ascii_lowercase().as_str() {
                    "default" => cfg.missing = Missing::Default,
                    "previous" | "prev" => cfg.missing = Missing::Previous,
                    _ => bad(problems, "use default or previous"),
                },
                "count" => match val.parse::<usize>() {
                    Ok(n) if (1..=100).contains(&n) => src.count = Some(n),
                    _ => bad(problems, "use a whole number from 1 to 100"),
                },
                _ => match workspace_key(&k) {
                    Some(n) if n <= 100 => {
                        if src.windows.insert(n, expand_path(&val, base)).is_some() {
                            warn(problems, false, format!("workspace {} is set twice, the later line wins", n));
                        }
                    }
                    _ => warn(
                        problems,
                        false,
                        format!("unknown key '{}' in [{}], use zero to twenty, a number, default, missing or count", key, section),
                    ),
                },
            },
            "folder" => match k.as_str() {
                "dir" | "path" => src.dir = Some(expand_path(&val, base)),
                _ => warn(problems, false, format!("unknown key '{}' in [folder], ignored", key)),
            },
            "panorama" => match k.as_str() {
                "file" | "image" | "path" => src.panorama = Some(expand_path(&val, base)),
                "slices" => match val.parse::<usize>() {
                    Ok(n) if (1..=100).contains(&n) => src.slices = Some(n),
                    _ => bad(problems, "use a whole number from 1 to 100"),
                },
                _ => warn(problems, false, format!("unknown key '{}' in [panorama], ignored", key)),
            },
            "motion" => match k.as_str() {
                "slide_speed" | "speed" => match parse_speed(&val) {
                    Some(s) => cfg.slide = s,
                    None => bad(problems, "use fast, normal, slow, instant or seconds like 0.2"),
                },
                "slide_max" | "longest" => match parse_speed(&val) {
                    Some(s) => cfg.slide_max = s,
                    None => bad(problems, "use seconds like 0.3"),
                },
                "easing" => match parse_easing(&val) {
                    Some(e) => cfg.easing = e,
                    None => bad(problems, "use smooth, linear or ease-out"),
                },
                _ => warn(problems, false, format!("unknown key '{}' in [motion], ignored", key)),
            },
            "behavior" | "behaviour" => match k.as_str() {
                "beyond" | "out_of_range" => match parse_beyond(&val) {
                    Some(b) => cfg.beyond = b,
                    None => bad(problems, "use clamp or wrap"),
                },
                _ => warn(problems, false, format!("unknown key '{}' in [behavior], ignored", key)),
            },
            "monitors" => monitor_lines.push((ln, key, val)),
            _ => {}
        }
    }
    // the default line first, so per monitor lines start from it wherever it stands
    for (ln, key, val) in monitor_lines.iter().filter(|m| m.1.eq_ignore_ascii_case("default") || m.1 == "*") {
        match parse_monitor_rule(val, &cfg.monitor_default) {
            Ok(r) => cfg.monitor_default = r,
            Err(e) => problems.push(Problem { fatal: false, text: format!("{} line {}: [monitors] {}: {}", fname, ln, key, e) }),
        }
    }
    for (ln, key, val) in monitor_lines.iter().filter(|m| !(m.1.eq_ignore_ascii_case("default") || m.1 == "*")) {
        match parse_monitor_rule(val, &cfg.monitor_default) {
            Ok(r) => {
                cfg.monitors.insert(key.clone(), r);
            }
            Err(e) => problems.push(Problem { fatal: false, text: format!("{} line {}: [monitors] {}: {}", fname, ln, key, e) }),
        }
    }
}

/// numbered pictures in a folder: any png or jpg whose name ends in a number, slice_01.png, 3.jpg ...
pub fn scan_folder(dir: &Path) -> Result<BTreeMap<u32, PathBuf>, String> {
    let rd = fs::read_dir(dir).map_err(|e| format!("cannot read folder {}: {}", dir.display(), e))?;
    let mut map = BTreeMap::new();
    for e in rd.flatten() {
        let p = e.path();
        let ext = p.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
        if !matches!(ext.as_str(), "png" | "jpg" | "jpeg") {
            continue;
        }
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let digits: String = stem.chars().rev().take_while(|c| c.is_ascii_digit()).collect::<Vec<_>>().into_iter().rev().collect();
        if let Ok(n) = digits.parse::<u32>() {
            let n = if n == 0 { 10 } else { n };
            if (1..=100).contains(&n) {
                map.insert(n, p);
            }
        }
    }
    Ok(map)
}

// ---------- command line ----------

fn need<'a>(args: &'a [String], i: &mut usize, flag: &str, problems: &mut Vec<Problem>) -> Option<&'a str> {
    *i += 1;
    match args.get(*i) {
        Some(v) => Some(v.as_str()),
        None => {
            problems.push(Problem { fatal: true, text: format!("{} needs a value", flag) });
            None
        }
    }
}

/// Read flags, the config file and defaults. Returns the action, the settings and any problems.
pub fn load(args: &[String]) -> (Action, Config, Vec<Problem>) {
    let mut problems = Vec::new();
    let mut action = Action::Run;
    let mut force = false;
    let mut cfg_path: Option<PathBuf> = None;
    let mut no_config = false;
    // flag values, applied after the file
    let mut f_dir = None;
    let mut f_image = None;
    let mut f_slices = None;
    let mut f_count = None;
    let mut f_default = None;
    let mut f_fit = None;
    let mut f_backend = None;
    let mut f_easing = None;
    let mut f_speed = None;
    let mut f_beyond = None;
    let mut f_outputs: Option<Vec<String>> = None;
    let mut f_cache = None;
    let mut f_stop = None;
    let mut f_replace = None;
    let mut debug = std::env::var("PANO_DEBUG").map(|v| v == "1").unwrap_or(false);

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        // allow --flag=value too
        let (a, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_string())),
            _ => (a, None),
        };
        let val = |i: &mut usize, problems: &mut Vec<Problem>| -> Option<String> {
            match &inline {
                Some(v) => Some(v.clone()),
                None => need(args, i, a, problems).map(|s| s.to_string()),
            }
        };
        match a {
            "-h" | "--help" => action = Action::Help,
            "-V" | "--version" => action = Action::Version,
            "--check" => action = Action::Check,
            "--print-config" => action = Action::PrintConfig,
            "--init-config" => action = Action::InitConfig { force: false },
            "--force" => force = true,
            "--list-workspaces" => action = Action::ListWorkspaces,
            "--build-cache" => action = Action::BuildCache,
            "--debug" => debug = true,
            "--no-config" => no_config = true,
            "--no-replace" => f_replace = Some(false),
            "-c" | "--config" => cfg_path = val(&mut i, &mut problems).map(|v| expand_path(&v, None)),
            "-d" | "--dir" => f_dir = val(&mut i, &mut problems),
            "-i" | "--image" | "--panorama" => f_image = val(&mut i, &mut problems),
            "--slices" => {
                if let Some(v) = val(&mut i, &mut problems) {
                    match v.parse::<usize>() {
                        Ok(n) if (1..=100).contains(&n) => f_slices = Some(n),
                        _ => problems.push(Problem { fatal: true, text: format!("--slices {}: use a whole number from 1 to 100", v) }),
                    }
                }
            }
            "-n" | "--count" | "--workspaces" => {
                if let Some(v) = val(&mut i, &mut problems) {
                    match v.parse::<usize>() {
                        Ok(n) if (1..=100).contains(&n) => f_count = Some(n),
                        _ => problems.push(Problem { fatal: true, text: format!("{} {}: use a whole number from 1 to 100", a, v) }),
                    }
                }
            }
            "--default" | "--fallback" => f_default = val(&mut i, &mut problems),
            "--fit" => {
                if let Some(v) = val(&mut i, &mut problems) {
                    match parse_fit(&v) {
                        Some(f) => f_fit = Some(f),
                        None => problems.push(Problem { fatal: true, text: format!("--fit {}: use cover or fill", v) }),
                    }
                }
            }
            "-b" | "--backend" => {
                if let Some(v) = val(&mut i, &mut problems) {
                    match parse_backend(&v) {
                        Some(b) => f_backend = Some(b),
                        None => problems.push(Problem {
                            fatal: true,
                            text: format!("--backend {}: use auto, ext, mango, hyprland, sway, niri or none", v),
                        }),
                    }
                }
            }
            "--easing" => {
                if let Some(v) = val(&mut i, &mut problems) {
                    match parse_easing(&v) {
                        Some(e) => f_easing = Some(e),
                        None => problems.push(Problem { fatal: true, text: format!("--easing {}: use smooth, linear or ease-out", v) }),
                    }
                }
            }
            "-s" | "--speed" | "--slide-speed" => {
                if let Some(v) = val(&mut i, &mut problems) {
                    match parse_speed(&v) {
                        Some(s) => f_speed = Some(s),
                        None => problems.push(Problem {
                            fatal: true,
                            text: format!("--speed {}: use fast, normal, slow, instant or seconds like 0.2", v),
                        }),
                    }
                }
            }
            "--beyond" => {
                if let Some(v) = val(&mut i, &mut problems) {
                    match parse_beyond(&v) {
                        Some(b) => f_beyond = Some(b),
                        None => problems.push(Problem { fatal: true, text: format!("--beyond {}: use clamp or wrap", v) }),
                    }
                }
            }
            "-o" | "--outputs" | "--output" => f_outputs = val(&mut i, &mut problems).map(|v| list(&v)),
            "--cache-dir" => f_cache = val(&mut i, &mut problems),
            "--stop" => f_stop = val(&mut i, &mut problems).map(|v| list(&v)),
            _ => problems.push(Problem { fatal: true, text: format!("unknown option '{}', see pano_wall --help", args[i]) }),
        }
        i += 1;
    }
    if action == (Action::InitConfig { force: false }) {
        action = Action::InitConfig { force };
    }

    let mut cfg = Config { debug, ..Config::default() };
    let mut src = FileSources::default();
    if !no_config && !matches!(action, Action::PrintConfig | Action::InitConfig { .. } | Action::Help | Action::Version) {
        let explicit = cfg_path.is_some();
        let path = cfg_path.unwrap_or_else(default_config_path);
        match fs::read_to_string(&path) {
            Ok(text) => {
                parse_file(&text, &path, &mut cfg, &mut src, &mut problems);
                cfg.config_path = Some(path);
            }
            Err(e) if explicit => problems.push(Problem { fatal: true, text: format!("cannot read config {}: {}", path.display(), e) }),
            Err(_) => {}
        }
    }

    // flags win over the file
    if let Some(v) = f_default {
        cfg.default_image = Some(expand_path(&v, None));
    }
    if let Some(v) = f_backend {
        cfg.backend = v;
    }
    if let Some(v) = f_easing {
        cfg.easing = v;
    }
    if let Some(v) = f_speed {
        cfg.slide = v;
        cfg.slide_max = 0.0;
    }
    if let Some(v) = f_beyond {
        cfg.beyond = v;
    }
    if let Some(v) = f_fit {
        cfg.monitor_default.fit = v;
        for r in cfg.monitors.values_mut() {
            r.fit = v;
        }
    }
    if let Some(list) = f_outputs {
        // only these outputs, each keeps its file rule for fit
        let mut m = BTreeMap::new();
        for name in &list {
            let mut r = cfg.rule(name);
            r.on = true;
            m.insert(name.clone(), r);
        }
        cfg.monitor_default.on = false;
        cfg.monitors = m;
    }
    if let Some(v) = f_cache {
        cfg.cache_dir = expand_path(&v, None);
    }
    if let Some(v) = f_stop {
        cfg.stop = v;
    }
    if let Some(v) = f_replace {
        cfg.replace = v;
    }
    if f_dir.is_some() || f_image.is_some() {
        // image flags replace every image source of the file
        src.windows.clear();
        src.dir = f_dir.map(|v| expand_path(&v, None));
        src.panorama = f_image.map(|v| expand_path(&v, None));
    }
    if f_slices.is_some() {
        src.slices = f_slices;
    }
    if f_count.is_some() {
        src.count = f_count;
    }

    resolve_images(&mut cfg, src, &mut problems);
    (action, cfg, problems)
}

fn resolve_images(cfg: &mut Config, src: FileSources, problems: &mut Vec<Problem>) {
    if let Some(p) = src.panorama {
        if src.dir.is_some() || !src.windows.is_empty() {
            problems.push(Problem {
                fatal: false,
                text: "both a panorama and per workspace pictures are set, the panorama is used".into(),
            });
        }
        if fs::metadata(&p).is_err() {
            problems.push(Problem { fatal: cfg.default_image.is_none(), text: format!("panorama {} not found", p.display()) });
        }
        cfg.count = src.count.or(src.slices).unwrap_or(10);
        cfg.images = Some(Images::Panorama(p));
    } else if src.dir.is_some() || !src.windows.is_empty() {
        let mut map = BTreeMap::new();
        if let Some(d) = &src.dir {
            match scan_folder(d) {
                Ok(m) => {
                    if m.is_empty() {
                        problems.push(Problem { fatal: false, text: format!("no numbered png or jpg pictures in {}", d.display()) });
                    }
                    map = m;
                }
                Err(e) => problems.push(Problem { fatal: src.windows.is_empty() && cfg.default_image.is_none(), text: e }),
            }
        }
        // [windows] entries win over folder files with the same number
        for (n, p) in src.windows {
            map.insert(n, p);
        }
        for (n, p) in &map {
            if fs::metadata(p).is_err() {
                problems.push(Problem { fatal: false, text: format!("workspace {} ({}): {} not found, the missing rule applies", n, word_of(*n), p.display()) });
            }
        }
        map.retain(|_, p| fs::metadata(p).is_ok());
        cfg.count = src.count.or_else(|| map.keys().next_back().map(|&n| n as usize)).unwrap_or(1).max(1);
        if map.is_empty() && cfg.default_image.is_none() {
            problems.push(Problem { fatal: true, text: "no usable pictures and no default picture".into() });
        }
        cfg.images = Some(Images::PerWorkspace(map));
    } else if cfg.default_image.is_some() {
        cfg.count = src.count.unwrap_or(1);
        cfg.images = Some(Images::PerWorkspace(BTreeMap::new()));
    } else {
        problems.push(Problem {
            fatal: true,
            text: "no pictures set. Use --dir FOLDER, --image PANORAMA, or a config file (pano_wall --init-config writes one)".into(),
        });
    }
    if let Some(d) = &cfg.default_image {
        if fs::metadata(d).is_err() {
            problems.push(Problem { fatal: false, text: format!("default picture {} not found", d.display()) });
            cfg.default_image = None;
        }
    }
}

// ---------- texts ----------

pub fn describe(cfg: &Config) -> String {
    let mut s = String::new();
    let p = |s: &mut String, t: String| {
        s.push_str(&t);
        s.push('\n');
    };
    p(&mut s, format!("config file: {}", cfg.config_path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "none".into())));
    match &cfg.images {
        Some(Images::Panorama(f)) => p(&mut s, format!("pictures: panorama {} cut into {} slices", f.display(), cfg.count)),
        Some(Images::PerWorkspace(_)) => {
            p(&mut s, format!("pictures: one per workspace, {} workspaces on the wall", cfg.count));
            for i in 0..cfg.count {
                let n = i as u32 + 1;
                let img = cfg.image_for(i).map(|p| p.display().to_string()).unwrap_or_else(|| "(plain dark grey)".into());
                p(&mut s, format!("  workspace {:>2} ({}): {}", n, word_of(n), img));
            }
        }
        None => p(&mut s, "pictures: none".into()),
    }
    p(&mut s, format!("default picture: {}", cfg.default_image.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "none".into())));
    p(&mut s, format!("missing workspaces show: {}", if cfg.missing == Missing::Default { "the default picture" } else { "the previous picture" }));
    p(&mut s, format!("backend: {}", backend_name(cfg.backend)));
    p(&mut s, format!(
        "slide: {:.3} s for one step, {:.3} s for the longest jump, easing {:?}",
        cfg.slide_time(1.0),
        cfg.slide_time(cfg.count.max(2) as f64 - 1.0),
        cfg.easing
    ));
    p(&mut s, format!("workspaces past {}: {:?}", cfg.count, cfg.beyond));
    p(&mut s, format!("monitors: default {}, {:?}", if cfg.monitor_default.on { "on" } else { "off" }, cfg.monitor_default.fit));
    for (name, r) in &cfg.monitors {
        p(&mut s, format!("  {}: {}, {:?}", name, if r.on { "on" } else { "off" }, r.fit));
    }
    p(&mut s, format!("cache: {}", cfg.cache_dir.display()));
    p(&mut s, format!("stop other programs once up: {}", if cfg.stop.is_empty() { "none".into() } else { cfg.stop.join(", ") }));
    p(&mut s, format!("replace a running copy: {}", if cfg.replace { "yes" } else { "no" }));
    s
}

pub const EXAMPLE_CONFIG: &str = r#"# pano_wall config
# Location: ~/.config/pano_wall/config.toml (or pass --config FILE)
# Lines are key = value. Quotes are optional. A # starts a comment.
# Paths may be absolute, start with ~, or be relative to this file.
# Flags on the command line win over this file. Run pano_wall --check to see what it resolved.

[windows]
# One picture per workspace. zero is the tenth workspace, the one on the 0 key (Mod+0).
# Plain numbers work as keys too (1 = a.png, 10 = b.png) and so do eleven to twenty or 13, 14 ...
# one = ~/wallpapers/pano/slice_01.png
# two = ~/wallpapers/pano/slice_02.png
# three = ~/wallpapers/pano/slice_03.png
# four = ~/wallpapers/pano/slice_04.png
# five = ~/wallpapers/pano/slice_05.png
# six = ~/wallpapers/pano/slice_06.png
# seven = ~/wallpapers/pano/slice_07.png
# eight = ~/wallpapers/pano/slice_08.png
# nine = ~/wallpapers/pano/slice_09.png
# zero = ~/wallpapers/pano/slice_10.png
# Shown for a workspace that has no picture
# default = ~/wallpapers/plain.png
# What a workspace with no picture shows: default (the picture above) or previous (the nearest one before it)
# missing = default
# How many workspaces the wall spans. Leave it out to use the highest one set.
# count = 10

[folder]
# Instead of listing pictures: a folder of numbered pictures, slice_01.png, slice_02.png ...
# The number at the end of the name is the workspace. [windows] lines win over files with the same number.
# dir = ~/wallpapers/pano

[panorama]
# Or one long picture cut into equal slices, one slice per workspace.
# This wins over [windows] and [folder] when set.
# file = ~/wallpapers/long.png
# slices = 10

[motion]
# How long a slide of one workspace takes: fast, normal, slow, instant, or seconds like 0.2
# Longer jumps take a little longer. normal is 0.16 s for one step up to 0.30 s for far jumps.
slide_speed = normal
# Longest slide in seconds. Leave it out to scale it with slide_speed.
# slide_max = 0.30
# smooth (eased in and out, keeps its speed when you switch again mid slide), linear or ease-out
easing = smooth

[behavior]
# Workspaces past the last slice: clamp (stay on the last slice) or wrap (start again at the first)
beyond = clamp

[monitors]
# default applies to every monitor. Words: on or off, cover or fill.
# cover fills the screen and crops what sticks out, fill stretches the picture to the exact screen size.
default = on, cover
# Per monitor lines use the output name (see wlr-randr or your compositor):
# HDMI-A-1 = off
# eDP-1 = on, fill

[general]
# How to follow workspaces: auto, ext, mango, hyprland, sway, niri or none
backend = auto
# Where the resized walls are kept. Safe to delete.
# cache = ~/.cache/pano_wall
# Other wallpaper programs to stop once the wall is on screen, comma separated
# stop = swaybg, hyprpaper
# Starting pano_wall again replaces a running copy on the same display
replace = yes
"#;

pub const HELP: &str = r#"pano_wall: a wallpaper that is one long picture across your workspaces.
Each workspace shows its own part of the picture, and when you switch workspace
the wall slides sideways to the new part. Works on Wayland compositors with
layer shell (Mango, Hyprland, Sway, niri, river, labwc and others).

USAGE
  pano_wall --dir FOLDER            folder of numbered pictures, slice_01.png ...
  pano_wall --image LONG.png        one long picture, cut into 10 slices
  pano_wall                         use ~/.config/pano_wall/config.toml

PICTURES
  -d, --dir FOLDER       numbered pictures (png or jpg). The number at the end of
                         the name is the workspace, slice_01.png is workspace 1,
                         slice_10.png or slice_00.png is workspace 10 (the 0 key)
  -i, --image FILE       one long panorama, cut into equal slices
      --slices N         slices of the panorama (default 10)
  -n, --count N          workspaces on the wall (default: the highest picture
                         number, or the slice count for a panorama)
      --default FILE     picture for workspaces without one (also --fallback)
      --fit MODE         cover (default): fill the screen, crop what sticks out
                         fill: stretch to the exact screen size

MOTION
  -s, --speed SPEED      one step slide: fast, normal (default, 0.16 s),
                         slow, instant, or seconds like 0.2. Far jumps take a
                         bit longer, up to about twice the one step time
      --easing E         smooth (default), linear or ease-out
      --beyond MODE      workspaces past the last slice: clamp (default) shows
                         the last slice, wrap starts again at the first

WORKSPACES
  -b, --backend B        how workspaces are followed:
                         auto (default) picks the first that works:
                           ext       the standard ext-workspace Wayland protocol
                           mango     mmsg watch tags
                           hyprland  the Hyprland event socket
                           sway      the Sway IPC socket
                           niri      niri msg event-stream
                         none        no following, every screen shows slice 1
  -o, --outputs A,B      only use these outputs (names as in wlr-randr)

OTHER
  -c, --config FILE      read this config file instead of the default
      --no-config        ignore the config file
      --cache-dir DIR    where resized walls are kept (~/.cache/pano_wall)
      --stop A,B         stop these programs once the wall is up (swaybg ...)
      --no-replace       do not stop a running copy on the same display
      --debug            log slides and frame timing (or PANO_DEBUG=1)

TOOLS
      --check            read the config, print what it resolved and any problems
      --print-config     print the built in defaults as a commented config
      --init-config      write that example to ~/.config/pano_wall/config.toml
                         (add --force to overwrite)
      --list-workspaces  print the workspaces the compositor reports and quit
      --build-cache      resize the pictures for the connected monitors and quit
  -h, --help             this text
  -V, --version          version

CONFIG FILE
  ~/.config/pano_wall/config.toml, plain sections with key = value lines:
    [windows]   one = a.png ... nine = i.png, zero = j.png (zero is the 10th
                workspace, the 0 key), also 11, 12 ..., default, missing, count
    [folder]    dir      [panorama] file, slices
    [motion]    slide_speed, slide_max, easing
    [behavior]  beyond   [monitors] default = on, cover  or  NAME = off
    [general]   backend, cache, stop, replace
  pano_wall --print-config shows every key with comments.

Flags win over the config file, the config file wins over the defaults.
Running pano_wall again replaces the copy that is already running.
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> (Config, FileSources, Vec<Problem>) {
        let mut cfg = Config::default();
        let mut src = FileSources::default();
        let mut pr = Vec::new();
        parse_file(text, Path::new("/cfg/config.toml"), &mut cfg, &mut src, &mut pr);
        (cfg, src, pr)
    }

    #[test]
    fn keys_words_numbers() {
        assert_eq!(workspace_key("one"), Some(1));
        assert_eq!(workspace_key("Zero"), Some(10));
        assert_eq!(workspace_key("0"), Some(10));
        assert_eq!(workspace_key("10"), Some(10));
        assert_eq!(workspace_key("thirteen"), Some(13));
        assert_eq!(workspace_key("13"), Some(13));
        assert_eq!(workspace_key("banana"), None);
    }

    #[test]
    fn file_parses_with_relative_paths_and_warnings() {
        let (cfg, src, pr) = parse(
            "[windows]\none = a.png\nzero = \"~/b.png\" # tenth\n13 = /abs/c.png\nbogus = x\n[motion]\nslide_speed = slow\n[monitors]\nHDMI-A-1 = off\ndefault = fill\n[weird]\nx = 1\n",
        );
        assert_eq!(src.windows.get(&1), Some(&PathBuf::from("/cfg/a.png")));
        assert_eq!(src.windows.get(&10), Some(&home().join("b.png")));
        assert_eq!(src.windows.get(&13), Some(&PathBuf::from("/abs/c.png")));
        assert!((cfg.slide - 0.26).abs() < 1e-9);
        // default line applies before per monitor lines, wherever it stands
        assert_eq!(cfg.monitor_default.fit, Fit::Fill);
        assert!(!cfg.monitors["HDMI-A-1"].on);
        assert_eq!(cfg.monitors["HDMI-A-1"].fit, Fit::Fill);
        assert_eq!(pr.len(), 2);
        assert!(pr[0].text.contains("line 5") && pr[0].text.contains("bogus"));
        assert!(pr.iter().all(|p| !p.fatal));
    }

    #[test]
    fn bad_value_names_line_and_key() {
        let (cfg, _, pr) = parse("[motion]\n\nslide_speed = warp9\n");
        assert_eq!(cfg.slide, DEFAULT_SLIDE);
        assert!(pr[0].text.contains("line 3") && pr[0].text.contains("slide_speed"));
    }

    #[test]
    fn slide_time_matches_old_curve() {
        let c = Config::default();
        assert!((c.slide_time(1.0) - 0.16).abs() < 1e-9);
        assert!((c.slide_time(3.0) - 0.21).abs() < 1e-9);
        assert!((c.slide_time(9.0) - 0.30).abs() < 1e-9);
        let i = Config { slide: 0.0, ..Config::default() };
        assert_eq!(i.slide_time(4.0), 0.0);
    }

    #[test]
    fn beyond_and_zero() {
        let mut c = Config { count: 10, ..Config::default() };
        assert_eq!(c.slice_for(1), 0);
        assert_eq!(c.slice_for(0), 9);
        assert_eq!(c.slice_for(14), 9);
        c.beyond = Beyond::Wrap;
        assert_eq!(c.slice_for(14), 3);
        assert_eq!(c.slice_for(10), 9);
        assert_eq!(c.slice_for(11), 0);
    }

    #[test]
    fn missing_rules() {
        let mut m = BTreeMap::new();
        m.insert(1, PathBuf::from("/a"));
        m.insert(4, PathBuf::from("/d"));
        let mut c = Config { count: 5, images: Some(Images::PerWorkspace(m)), ..Config::default() };
        assert_eq!(c.image_for(2), Some(PathBuf::from("/a")));
        c.default_image = Some(PathBuf::from("/def"));
        assert_eq!(c.image_for(2), Some(PathBuf::from("/def")));
        c.missing = Missing::Previous;
        assert_eq!(c.image_for(4), Some(PathBuf::from("/d")));
        assert_eq!(c.image_for(3), Some(PathBuf::from("/d")));
    }

    #[test]
    fn example_config_is_clean() {
        let (_, _, pr) = parse(EXAMPLE_CONFIG);
        assert!(pr.is_empty(), "{:?}", pr.iter().map(|p| &p.text).collect::<Vec<_>>());
    }

    #[test]
    fn speed_words_and_units() {
        assert_eq!(parse_speed("200ms"), Some(0.2));
        assert_eq!(parse_speed("0.3s"), Some(0.3));
        assert_eq!(parse_speed("fast"), Some(0.10));
        assert_eq!(parse_speed("-1"), None);
    }
}
