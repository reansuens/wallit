//! Workspace sources. Each one tells the main loop "output X now shows workspace number N".
//!
//! ext (the standard ext-workspace Wayland protocol) runs inside the main Wayland connection,
//! see ext.rs. The compositor specific ones below run in threads and send their news through
//! a channel, then write one byte to a pipe so the main loop wakes up.
//!
//! Every IPC backend treats compositor events only as a hint and reads the full state again,
//! so a missed or reordered event never leaves a monitor on the wrong slice.

pub mod ext;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use serde_json::Value;

use crate::config::Backend;

pub struct Event {
    pub output: String,
    pub number: u32,
}

/// where backends send their news
#[derive(Clone)]
pub struct Sink {
    tx: mpsc::Sender<Event>,
    wake: i32,
}

impl Sink {
    pub fn new(tx: mpsc::Sender<Event>, wake: i32) -> Sink {
        Sink { tx, wake }
    }

    /// false once the main loop is gone
    pub fn send(&self, output: &str, number: u32) -> bool {
        if self.tx.send(Event { output: output.to_string(), number }).is_err() {
            return false;
        }
        unsafe {
            libc::write(self.wake, b"x".as_ptr() as *const libc::c_void, 1);
        }
        true
    }
}

/// a running IPC backend
pub enum Ipc {
    /// one `mmsg watch tags NAME` per output
    Mango(HashMap<String, (Arc<AtomicBool>, Arc<AtomicI32>)>, Sink),
    /// one thread for all outputs
    Thread,
}

impl Ipc {
    pub fn output_added(&mut self, name: &str) {
        if let Ipc::Mango(map, sink) = self {
            if !map.contains_key(name) {
                let alive = Arc::new(AtomicBool::new(true));
                let child = Arc::new(AtomicI32::new(0));
                spawn_mango(name.to_string(), alive.clone(), child.clone(), sink.clone());
                map.insert(name.to_string(), (alive, child));
            }
        }
    }

    pub fn output_removed(&mut self, name: &str) {
        if let Ipc::Mango(map, _) = self {
            if let Some((alive, child)) = map.remove(name) {
                alive.store(false, Ordering::SeqCst);
                let pid = child.load(Ordering::SeqCst);
                if pid > 0 {
                    unsafe { libc::kill(pid, libc::SIGTERM) };
                }
            }
        }
    }
}

fn which(prog: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(prog).is_file()))
        .unwrap_or(false)
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

/// the compositor specific backend this session looks like, from the environment
pub fn detect_ipc() -> Option<Backend> {
    if env("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        return Some(Backend::Hyprland);
    }
    if env("SWAYSOCK").is_some() {
        return Some(Backend::Sway);
    }
    if env("NIRI_SOCKET").is_some() {
        return Some(Backend::Niri);
    }
    let desk = env("XDG_CURRENT_DESKTOP").unwrap_or_default().to_ascii_lowercase();
    if desk.contains("mango") {
        return Some(Backend::Mango);
    }
    if which("mmsg") {
        let ok = Command::new("mmsg")
            .args(["get", "version"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return Some(Backend::Mango);
        }
    }
    None
}

/// start a compositor specific backend, None if it cannot work here
pub fn start(b: Backend, sink: Sink) -> Option<Ipc> {
    match b {
        Backend::Mango => {
            if !which("mmsg") {
                eprintln!("pano_wall: backend mango needs mmsg in PATH");
                return None;
            }
            Some(Ipc::Mango(HashMap::new(), sink))
        }
        Backend::Hyprland => {
            let dir = hypr_dir()?;
            std::thread::spawn(move || hypr_thread(dir, sink));
            Some(Ipc::Thread)
        }
        Backend::Sway => {
            let sock = env("SWAYSOCK").or_else(|| env("I3SOCK"))?;
            std::thread::spawn(move || sway_thread(PathBuf::from(sock), sink));
            Some(Ipc::Thread)
        }
        Backend::Niri => {
            let sock = env("NIRI_SOCKET")?;
            std::thread::spawn(move || niri_thread(PathBuf::from(sock), sink));
            Some(Ipc::Thread)
        }
        _ => None,
    }
}

// keep the last number per output and send only changes
struct Dedup(HashMap<String, u32>);

impl Dedup {
    fn push(&mut self, sink: &Sink, list: &[(String, u32)]) -> bool {
        for (o, n) in list {
            if self.0.get(o) != Some(n) {
                self.0.insert(o.clone(), *n);
                if !sink.send(o, *n) {
                    return false;
                }
            }
        }
        true
    }
}

// ---------- mango ----------

/// lowest active tag of one `mmsg watch tags` JSON line
pub fn mango_active(line: &str) -> Option<u32> {
    let v: Value = serde_json::from_str(line).ok()?;
    let min = v
        .get("active_tags")
        .and_then(|t| t.as_array())
        .and_then(|tags| tags.iter().filter_map(|t| t.as_u64()).filter(|&t| t > 0).min());
    if let Some(m) = min {
        return Some(m as u32);
    }
    // older mmsg without active_tags: look at the tag list
    v.get("tags")?
        .as_array()?
        .iter()
        .filter(|t| t.get("is_active").and_then(|a| a.as_bool()) == Some(true))
        .filter_map(|t| t.get("index").and_then(|i| i.as_u64()))
        .min()
        .map(|m| m as u32)
}

fn spawn_mango(name: String, alive: Arc<AtomicBool>, child_pid: Arc<AtomicI32>, sink: Sink) {
    std::thread::spawn(move || {
        let mut last = 0u32;
        while alive.load(Ordering::SeqCst) {
            let child = unsafe {
                Command::new("mmsg")
                    .args(["watch", "tags", &name])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .pre_exec(|| {
                        // the watcher dies with us
                        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                        Ok(())
                    })
                    .spawn()
            };
            if let Ok(mut child) = child {
                child_pid.store(child.id() as i32, Ordering::SeqCst);
                let stdout = child.stdout.take().unwrap();
                for line in BufReader::new(stdout).lines() {
                    let line = match line {
                        Ok(l) => l,
                        Err(_) => break,
                    };
                    if !alive.load(Ordering::SeqCst) {
                        break;
                    }
                    // mmsg repeats the same state often, pass on real changes only
                    if let Some(tag) = mango_active(&line) {
                        if tag != last {
                            last = tag;
                            if !sink.send(&name, tag) {
                                return;
                            }
                        }
                    }
                }
                let _ = child.kill();
                let _ = child.wait();
                child_pid.store(0, Ordering::SeqCst);
            }
            if alive.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    });
}

// ---------- hyprland ----------

fn hypr_dir() -> Option<PathBuf> {
    let sig = env("HYPRLAND_INSTANCE_SIGNATURE")?;
    let mut dirs = Vec::new();
    if let Some(rd) = env("XDG_RUNTIME_DIR") {
        dirs.push(PathBuf::from(rd).join("hypr").join(&sig));
    }
    // Hyprland before 0.40 used /tmp
    dirs.push(PathBuf::from("/tmp/hypr").join(&sig));
    dirs.into_iter().find(|d| d.join(".socket2.sock").exists())
}

fn hypr_query(dir: &PathBuf, cmd: &str) -> Option<Value> {
    let mut s = UnixStream::connect(dir.join(".socket.sock")).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    s.write_all(cmd.as_bytes()).ok()?;
    let mut out = String::new();
    s.read_to_string(&mut out).ok()?;
    serde_json::from_str(&out).ok()
}

/// active workspace per monitor from `j/monitors`, named workspaces by their order in `j/workspaces`
pub fn hypr_active(monitors: &Value, workspaces: Option<&Value>) -> Vec<(String, u32)> {
    let mut res = Vec::new();
    // order of all normal workspaces: numbered ones by id, then named ones by id
    // named workspaces have a negative id in older Hyprland and a null id in 0.57
    let mut order: Vec<(i64, String)> = workspaces
        .and_then(|w| w.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|w| Some((w.get("id").and_then(|i| i.as_i64()).unwrap_or(0), w.get("name")?.as_str()?.to_string())))
                .filter(|(_, n)| !n.starts_with("special"))
                .collect()
        })
        .unwrap_or_default();
    // numbered ones by id, then named ones in the order Hyprland lists them (stable sort)
    order.sort_by_key(|(id, _)| if *id >= 1 { (0, *id) } else { (1, 0) });
    for m in monitors.as_array().into_iter().flatten() {
        let name = match m.get("name").and_then(|n| n.as_str()) {
            Some(n) => n,
            None => continue,
        };
        let aw = match m.get("activeWorkspace") {
            Some(a) => a,
            None => continue,
        };
        let id = aw.get("id").and_then(|i| i.as_i64()).unwrap_or(0);
        // type is "special" for scratchpads in 0.57, older versions only say so in the name
        if aw.get("type").and_then(|t| t.as_str()) == Some("special") {
            continue;
        }
        let wname = aw.get("name").and_then(|n| n.as_str()).unwrap_or("");
        let num = if id >= 1 {
            id as u32
        } else if wname.starts_with("special") {
            continue;
        } else {
            match order.iter().position(|(_, n)| n == wname) {
                Some(p) => p as u32 + 1,
                None => continue,
            }
        };
        res.push((name.to_string(), num));
    }
    res
}

/// does a socket2 line change which workspace a monitor shows
pub fn hypr_relevant(line: &str) -> bool {
    let ev = line.split(">>").next().unwrap_or("");
    matches!(
        ev,
        "workspace" | "workspacev2" | "focusedmon" | "focusedmonv2" | "moveworkspace" | "moveworkspacev2"
            | "monitoradded" | "monitoraddedv2" | "renameworkspace" | "createworkspace" | "createworkspacev2"
            | "destroyworkspace" | "destroyworkspacev2" | "monitorremoved" | "monitorremovedv2"
    )
}

fn hypr_thread(dir: PathBuf, sink: Sink) {
    let mut dd = Dedup(HashMap::new());
    loop {
        let refresh = |dd: &mut Dedup| -> bool {
            match hypr_query(&dir, "j/monitors") {
                Some(m) => {
                    let w = hypr_query(&dir, "j/workspaces");
                    dd.push(&sink, &hypr_active(&m, w.as_ref()))
                }
                None => true,
            }
        };
        if !refresh(&mut dd) {
            return;
        }
        if let Ok(s) = UnixStream::connect(dir.join(".socket2.sock")) {
            for line in BufReader::new(s).lines() {
                let line = match line {
                    Ok(l) => l,
                    Err(_) => break,
                };
                // socket2 is chatty (window titles, focus), most lines do not matter here
                if hypr_relevant(&line) && !refresh(&mut dd) {
                    return;
                }
            }
        }
        std::thread::sleep(Duration::from_secs(1));
        if !dir.join(".socket2.sock").exists() {
            return;
        }
    }
}

// ---------- sway ----------

const I3_MAGIC: &[u8] = b"i3-ipc";
const I3_GET_WORKSPACES: u32 = 1;
const I3_SUBSCRIBE: u32 = 2;

fn i3_send(s: &mut UnixStream, kind: u32, payload: &str) -> std::io::Result<()> {
    let mut msg = Vec::with_capacity(14 + payload.len());
    msg.extend_from_slice(I3_MAGIC);
    msg.extend_from_slice(&(payload.len() as u32).to_ne_bytes());
    msg.extend_from_slice(&kind.to_ne_bytes());
    msg.extend_from_slice(payload.as_bytes());
    s.write_all(&msg)
}

fn i3_recv(s: &mut UnixStream) -> std::io::Result<(u32, Vec<u8>)> {
    let mut head = [0u8; 14];
    s.read_exact(&mut head)?;
    if &head[..6] != I3_MAGIC {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "bad ipc magic"));
    }
    let len = u32::from_ne_bytes(head[6..10].try_into().unwrap()) as usize;
    let kind = u32::from_ne_bytes(head[10..14].try_into().unwrap());
    let mut body = vec![0u8; len];
    s.read_exact(&mut body)?;
    Ok((kind, body))
}

/// visible workspace per output from a GET_WORKSPACES reply.
/// Numbered workspaces use their number, named ones their place among that output's workspaces.
pub fn sway_visible(reply: &Value) -> Vec<(String, u32)> {
    let mut res = Vec::new();
    let list = match reply.as_array() {
        Some(l) => l,
        None => return res,
    };
    let mut pos: HashMap<String, u32> = HashMap::new();
    for w in list {
        let out = match w.get("output").and_then(|o| o.as_str()) {
            Some(o) => o.to_string(),
            None => continue,
        };
        let p = pos.entry(out.clone()).or_insert(0);
        *p += 1;
        if w.get("visible").and_then(|v| v.as_bool()) != Some(true) {
            continue;
        }
        let num = w.get("num").and_then(|n| n.as_i64()).unwrap_or(-1);
        let num = if num >= 0 { num as u32 } else { *p };
        res.push((out, num));
    }
    res
}

fn sway_thread(sock: PathBuf, sink: Sink) {
    let mut dd = Dedup(HashMap::new());
    loop {
        let query = || -> Option<Value> {
            let mut q = UnixStream::connect(&sock).ok()?;
            q.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
            i3_send(&mut q, I3_GET_WORKSPACES, "").ok()?;
            let (_, body) = i3_recv(&mut q).ok()?;
            serde_json::from_slice(&body).ok()
        };
        if let Some(v) = query() {
            if !dd.push(&sink, &sway_visible(&v)) {
                return;
            }
        }
        if let Ok(mut s) = UnixStream::connect(&sock) {
            if i3_send(&mut s, I3_SUBSCRIBE, r#"["workspace","output"]"#).is_ok() {
                loop {
                    let (kind, _) = match i3_recv(&mut s) {
                        Ok(m) => m,
                        Err(_) => break,
                    };
                    // events have the high bit set, the first reply is the subscribe answer
                    if kind & 0x8000_0000 == 0 {
                        continue;
                    }
                    if let Some(v) = query() {
                        if !dd.push(&sink, &sway_visible(&v)) {
                            return;
                        }
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_secs(1));
        if !sock.exists() {
            return;
        }
    }
}

// ---------- niri ----------

#[derive(Default)]
pub struct Niri {
    // id, idx, output, is_active
    ws: Vec<(u64, u32, Option<String>, bool)>,
}

impl Niri {
    /// apply one event-stream line, true if workspaces changed
    pub fn apply(&mut self, line: &str) -> bool {
        let v: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => return false,
        };
        if let Some(c) = v.get("WorkspacesChanged") {
            self.ws = c
                .get("workspaces")
                .and_then(|w| w.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|w| {
                            Some((
                                w.get("id")?.as_u64()?,
                                w.get("idx")?.as_u64()? as u32,
                                w.get("output").and_then(|o| o.as_str()).map(|s| s.to_string()),
                                w.get("is_active").and_then(|a| a.as_bool()).unwrap_or(false),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            return true;
        }
        if let Some(a) = v.get("WorkspaceActivated") {
            let id = match a.get("id").and_then(|i| i.as_u64()) {
                Some(i) => i,
                None => return false,
            };
            let out = match self.ws.iter().find(|w| w.0 == id) {
                Some(w) => w.2.clone(),
                None => return false,
            };
            for w in self.ws.iter_mut().filter(|w| w.2 == out) {
                w.3 = w.0 == id;
            }
            return true;
        }
        false
    }

    pub fn active(&self) -> Vec<(String, u32)> {
        self.ws.iter().filter(|w| w.3).filter_map(|w| Some((w.2.clone()?, w.1))).collect()
    }
}

fn niri_thread(sock: PathBuf, sink: Sink) {
    let mut dd = Dedup(HashMap::new());
    loop {
        if let Ok(mut s) = UnixStream::connect(&sock) {
            if s.write_all(b"\"EventStream\"\n").is_ok() {
                let mut st = Niri::default();
                for line in BufReader::new(s).lines() {
                    let line = match line {
                        Ok(l) => l,
                        Err(_) => break,
                    };
                    if st.apply(&line) && !dd.push(&sink, &st.active()) {
                        return;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_secs(1));
        if !sock.exists() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mango_lines() {
        // recorded from mmsg 0.16 (trimmed)
        let l = r#"{"monitor":"eDP-1","tags":[{"index":1,"is_active":false},{"index":3,"is_active":true}],"active_tags":[3,5]}"#;
        assert_eq!(mango_active(l), Some(3));
        let old = r#"{"monitor":"eDP-1","tags":[{"index":1,"is_active":false},{"index":4,"is_active":true}]}"#;
        assert_eq!(mango_active(old), Some(4));
        assert_eq!(mango_active("not json"), None);
    }

    #[test]
    fn hyprland_monitors() {
        let m: Value = serde_json::from_str(
            r#"[{"name":"DP-1","activeWorkspace":{"id":3,"name":"3"}},
                {"name":"HDMI-A-1","activeWorkspace":{"id":-1337,"name":"web"}},
                {"name":"DP-2","activeWorkspace":{"id":-98,"name":"special:magic"}}]"#,
        )
        .unwrap();
        let w: Value = serde_json::from_str(
            r#"[{"id":1,"name":"1"},{"id":3,"name":"3"},{"id":-1337,"name":"web"},{"id":-98,"name":"special:magic"}]"#,
        )
        .unwrap();
        assert_eq!(hypr_active(&m, Some(&w)), vec![("DP-1".into(), 3), ("HDMI-A-1".into(), 3)]);
        // Hyprland 0.57 shapes, recorded in a nested session: named workspaces have a null id
        let m: Value = serde_json::from_str(r#"[{"name":"WAYLAND-1","activeWorkspace":{"address":"web","id":null,"type":"normal","name":"web"}}]"#).unwrap();
        let w: Value = serde_json::from_str(r#"[{"id":1,"name":"1"},{"id":null,"name":"web"}]"#).unwrap();
        assert_eq!(hypr_active(&m, Some(&w)), vec![("WAYLAND-1".into(), 2)]);
        assert!(hypr_relevant("workspacev2>>4,4"));
        assert!(!hypr_relevant("activewindow>>kitty,~"));
    }

    #[test]
    fn sway_workspaces() {
        let v: Value = serde_json::from_str(
            r#"[{"num":1,"name":"1","visible":false,"output":"eDP-1"},
                {"num":2,"name":"2","visible":true,"output":"eDP-1"},
                {"num":-1,"name":"mail","visible":false,"output":"HDMI-A-1"},
                {"num":-1,"name":"web","visible":true,"output":"HDMI-A-1"}]"#,
        )
        .unwrap();
        assert_eq!(sway_visible(&v), vec![("eDP-1".into(), 2), ("HDMI-A-1".into(), 2)]);
    }

    #[test]
    fn niri_stream() {
        let mut n = Niri::default();
        assert!(n.apply(
            r#"{"WorkspacesChanged":{"workspaces":[
                {"id":1,"idx":1,"name":null,"output":"eDP-1","is_active":true,"is_focused":true,"active_window_id":null},
                {"id":2,"idx":2,"name":null,"output":"eDP-1","is_active":false,"is_focused":false,"active_window_id":null},
                {"id":3,"idx":1,"name":"web","output":"HDMI-A-1","is_active":true,"is_focused":false,"active_window_id":null}]}}"#
                .replace('\n', "")
                .as_str()
        ));
        assert_eq!(n.active(), vec![("eDP-1".into(), 1), ("HDMI-A-1".into(), 1)]);
        assert!(n.apply(r#"{"WorkspaceActivated":{"id":2,"focused":true}}"#));
        assert_eq!(n.active(), vec![("eDP-1".into(), 2), ("HDMI-A-1".into(), 1)]);
        assert!(!n.apply(r#"{"WindowFocusChanged":{"id":null}}"#));
    }
}
