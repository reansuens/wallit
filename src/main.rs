//! pano_wall: one long wallpaper across your workspaces, for Wayland compositors with layer shell.
//!
//! Every output gets a background layer surface. Workspace N shows slice N of the wall. When the
//! workspace of an output changes, the wall slides sideways to the new slice, one frame per
//! compositor frame callback, so it runs at the refresh rate of that output and nothing runs
//! while the wall stands still.
//!
//! Per output the whole wall is kept as one raw XRGB file in the cache folder, already scaled to
//! the output pixel size, and mmapped. A frame is a copy of one crop into a wl_shm buffer.

mod config;
mod wall;
mod ws;

use std::collections::HashMap;
use std::fs;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_output, wl_region, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::workspace::v1::client::ext_workspace_manager_v1::ExtWorkspaceManagerV1;
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

use config::{Action, Backend, Config, Easing, Fit};

const NBUF: usize = 3;

static DEBUG: AtomicBool = AtomicBool::new(false);

macro_rules! dlog {
    ($($a:tt)*) => { if DEBUG.load(Ordering::Relaxed) { eprintln!($($a)*); } }
}

// ---------- slide curve ----------

struct Anim {
    start: f64,
    target: f64,
    v0: f64, // pixels per second at t0
    t0: Instant,
    dur: f64,
    easing: Easing,
    frames: u32,
    stamps: Vec<u32>,
}

impl Anim {
    // position, speed, finished
    fn eval(&self, now: Instant) -> (f64, f64, bool) {
        let u = (now - self.t0).as_secs_f64() / self.dur;
        if u >= 1.0 {
            return (self.target, 0.0, true);
        }
        let u = u.max(0.0);
        let d = self.target - self.start;
        match self.easing {
            // cubic Hermite: eased in and out, keeps the speed it had when a slide is retargeted
            Easing::Smooth => {
                let s = u * u * (3.0 - 2.0 * u);
                let h10 = u - 2.0 * u * u + u * u * u;
                let p = self.start + d * s + self.v0 * self.dur * h10;
                let v = (d * (6.0 * u - 6.0 * u * u) + self.v0 * self.dur * (1.0 - 4.0 * u + 3.0 * u * u)) / self.dur;
                (p, v, false)
            }
            Easing::Linear => (self.start + d * u, d / self.dur, false),
            Easing::EaseOut => {
                let r = 1.0 - u;
                (self.start + d * (1.0 - r * r * r), d * 3.0 * r * r / self.dur, false)
            }
        }
    }
}

// ---------- outputs ----------

struct Buf {
    buffer: wl_buffer::WlBuffer,
    busy: bool,
}

struct Out {
    gname: u32,
    wl: wl_output::WlOutput,
    name: Option<String>,
    mode: (i32, i32),
    swapped: bool,
    scale: i32,
    done: bool,
    // set when the layer surface was closed while the output stayed, rebuilt on the next done
    closed: bool,
    surface: Option<wl_surface::WlSurface>,
    layer: Option<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1>,
    viewport: Option<wp_viewport::WpViewport>,
    configured: bool,
    logical: (i32, i32),
    fit: Fit,
    pw: usize,
    ph: usize,
    wall: Option<wall::Wall>,
    pool: Option<wl_shm_pool::WlShmPool>,
    pool_map: Option<memmap2::MmapMut>,
    bufs: Vec<Buf>,
    slice: usize,
    pos: f64,
    anim: Option<Anim>,
    frame_pending: bool,
}

impl Out {
    fn new(gname: u32, wl: wl_output::WlOutput) -> Self {
        Out {
            gname,
            wl,
            name: None,
            mode: (0, 0),
            swapped: false,
            scale: 1,
            done: false,
            closed: false,
            surface: None,
            layer: None,
            viewport: None,
            configured: false,
            logical: (0, 0),
            fit: Fit::Cover,
            pw: 0,
            ph: 0,
            wall: None,
            pool: None,
            pool_map: None,
            bufs: Vec::new(),
            slice: 0,
            pos: 0.0,
            anim: None,
            frame_pending: false,
        }
    }

    fn label(&self) -> &str {
        self.name.as_deref().unwrap_or("?")
    }

    // pixel size the wall must have on this output
    fn pixel_size(&self, have_viewporter: bool) -> (usize, usize) {
        let (lw, lh) = self.logical;
        if have_viewporter && self.mode.0 > 0 && self.mode.1 > 0 {
            let (w, h) = if self.swapped { (self.mode.1, self.mode.0) } else { self.mode };
            return (w as usize, h as usize);
        }
        ((lw * self.scale.max(1)) as usize, (lh * self.scale.max(1)) as usize)
    }

    fn drop_buffers(&mut self) {
        for b in self.bufs.drain(..) {
            b.buffer.destroy();
        }
        if let Some(p) = self.pool.take() {
            p.destroy();
        }
        self.pool_map = None;
    }

    fn teardown(&mut self) {
        if let Some(l) = self.layer.take() {
            l.destroy();
        }
        if let Some(v) = self.viewport.take() {
            v.destroy();
        }
        if let Some(s) = self.surface.take() {
            s.destroy();
        }
        self.drop_buffers();
        self.wall = None;
        self.configured = false;
        self.anim = None;
        self.frame_pending = false;
    }

    // copy the crop at x into a free buffer and commit it, with a frame callback if wanted
    fn draw(&mut self, x: f64, want_frame: bool, qh: &QueueHandle<State>) {
        let surface = match &self.surface {
            Some(s) => s.clone(),
            None => return,
        };
        let n = self.wall.as_ref().map(|w| w.slices()).unwrap_or(1);
        let maxx = ((n - 1) * self.pw) as f64;
        let xi = x.round().clamp(0.0, maxx) as usize;
        let free = self.bufs.iter().position(|b| !b.busy);
        // always attach a buffer: some compositors (mango) send frame callbacks only for frames
        // they render, so a commit without new content would stall the slide
        match (free, &self.wall, &mut self.pool_map) {
            (Some(i), Some(wall), Some(map)) => {
                let size = self.pw * self.ph * 4;
                let dst = &mut map[i * size..(i + 1) * size];
                let tc = Instant::now();
                wall.copy_crop(xi, dst);
                dlog!("copy {:.2} ms", tc.elapsed().as_secs_f64() * 1000.0);
                surface.attach(Some(&self.bufs[i].buffer), 0, 0);
                surface.damage_buffer(0, 0, self.pw as i32, self.ph as i32);
                self.bufs[i].busy = true;
            }
            (None, _, _) => dlog!("{}: no free buffer", self.label()),
            _ => {}
        }
        if want_frame {
            surface.frame(qh, self.gname);
            self.frame_pending = true;
        }
        surface.commit();
    }

    fn set_slice(&mut self, slice: usize, cfg: &Config, instant: bool, qh: &QueueHandle<State>) {
        let n = self.wall.as_ref().map(|w| w.slices()).unwrap_or(cfg.count.max(1));
        let slice = slice.min(n - 1);
        self.slice = slice;
        let target = (slice * self.pw) as f64;
        if !self.configured || self.wall.is_none() {
            self.pos = target;
            return;
        }
        let now = Instant::now();
        let (p, v) = match &self.anim {
            Some(a) => {
                let (p, v, _) = a.eval(now);
                (p, v)
            }
            None => (self.pos, 0.0),
        };
        if (target - p).abs() < 0.5 && v == 0.0 {
            return;
        }
        let steps = (target - p).abs() / self.pw as f64;
        let dur = if instant { 0.0 } else { cfg.slide_time(steps) };
        dlog!("{} slide to slice {} from x {:.0}, {:.2} slices, {:.3} s", self.label(), slice + 1, p, steps, dur);
        if dur <= 0.0 {
            // instant: jump there
            self.anim = None;
            self.pos = target;
            if !self.frame_pending {
                self.draw(target, false, qh);
            }
            return;
        }
        // keep the current speed only toward the new target and at most 3 times the mean speed,
        // above that the Hermite curve would overshoot and swing back
        let d = target - p;
        let v0 = if d.abs() < 0.5 || cfg.easing != Easing::Smooth { 0.0 } else { (v * dur / d).clamp(0.0, 3.0) * d / dur };
        self.anim = Some(Anim { start: p, target, v0, t0: now, dur, easing: cfg.easing, frames: 0, stamps: Vec::new() });
        self.pos = p;
        if !self.frame_pending {
            // draw right away, the next frames follow the compositor frame callbacks
            self.draw(p, true, qh);
        }
    }

    fn on_frame(&mut self, stamp: u32, qh: &QueueHandle<State>) {
        self.frame_pending = false;
        let now = Instant::now();
        let (p, finished) = match &mut self.anim {
            Some(a) => {
                a.stamps.push(stamp);
                let (p, _, fin) = a.eval(now);
                if !fin {
                    a.frames += 1;
                }
                (p, fin)
            }
            None => {
                // an instant jump that waited for a pending frame
                if self.configured {
                    let p = self.pos;
                    self.draw(p, false, qh);
                }
                return;
            }
        };
        self.pos = p;
        if finished {
            let a = self.anim.take().unwrap();
            if DEBUG.load(Ordering::Relaxed) {
                let st = &a.stamps;
                let gaps: Vec<u32> = st.windows(2).map(|w| w[1].wrapping_sub(w[0])).collect();
                eprintln!(
                    "{} done: {} frames in {:.3} s, mean gap {:.2} ms, max gap {} ms",
                    self.label(),
                    a.frames,
                    (now - a.t0).as_secs_f64(),
                    if gaps.is_empty() { 0.0 } else { gaps.iter().sum::<u32>() as f64 / gaps.len() as f64 },
                    gaps.iter().max().copied().unwrap_or(0)
                );
            }
            self.draw(p, false, qh);
        } else {
            self.draw(p, true, qh);
        }
    }
}

// ---------- state ----------

pub struct State {
    cfg: Config,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    layer_shell: Option<zwlr_layer_shell_v1::ZwlrLayerShellV1>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    registry: Option<wl_registry::WlRegistry>,
    ext_global: Option<(u32, u32)>,
    pub ext: ws::ext::ExtState,
    use_ext: bool,
    ipc: Option<ws::Ipc>,
    outs: Vec<Out>,
    // last workspace number per output name, so a monitor plugged in again starts in place
    last: HashMap<String, u32>,
    started: bool,
    others_stopped: bool,
}

impl State {
    fn new(cfg: Config) -> State {
        State {
            cfg,
            compositor: None,
            shm: None,
            layer_shell: None,
            viewporter: None,
            registry: None,
            ext_global: None,
            ext: Default::default(),
            use_ext: false,
            ipc: None,
            outs: Vec::new(),
            last: HashMap::new(),
            started: false,
            others_stopped: false,
        }
    }

    fn out_mut(&mut self, gname: u32) -> Option<&mut Out> {
        self.outs.iter_mut().find(|o| o.gname == gname)
    }

    /// a backend says output `name` shows workspace `number`
    fn apply_number(&mut self, name: &str, number: u32, qh: &QueueHandle<State>) {
        if self.last.get(name) == Some(&number) {
            return;
        }
        dlog!("{}: workspace {}", name, number);
        // the first report for an output places the wall, later ones slide it
        let first = !self.last.contains_key(name);
        self.last.insert(name.to_string(), number);
        let slice = self.cfg.slice_for(number);
        let cfg = self.cfg.clone();
        for o in self.outs.iter_mut().filter(|o| o.name.as_deref() == Some(name)) {
            o.set_slice(slice, &cfg, first, qh);
        }
    }

    /// a batch of ext-workspace changes is complete
    pub fn ext_done(&mut self, qh: &QueueHandle<State>) {
        if !self.use_ext {
            return;
        }
        let act = self.ext.active();
        for (oid, n) in act {
            let name = self.outs.iter().find(|o| o.wl.id() == oid).and_then(|o| o.name.clone());
            if let Some(name) = name {
                self.apply_number(&name, n, qh);
            }
        }
    }

    // create the layer surface of an output once its name is known
    fn setup(&mut self, gname: u32, qh: &QueueHandle<State>) {
        let (compositor, layer_shell) = match (&self.compositor, &self.layer_shell) {
            (Some(c), Some(l)) => (c.clone(), l.clone()),
            _ => return,
        };
        let viewporter = self.viewporter.clone();
        let cfg = self.cfg.clone();
        let last = self.last.clone();
        let o = match self.out_mut(gname) {
            Some(o) => o,
            None => return,
        };
        if o.surface.is_some() {
            return;
        }
        if o.name.is_none() {
            // wl_output before version 4 has no name event
            if o.wl.version() >= 4 {
                return;
            }
            o.name = Some(format!("output-{}", gname));
        }
        let name = o.name.clone().unwrap();
        let rule = cfg.rule(&name);
        if !rule.on {
            dlog!("{}: off in config", name);
            return;
        }
        o.fit = rule.fit;
        o.closed = false;
        o.slice = last.get(&name).map(|&n| cfg.slice_for(n)).unwrap_or(0);
        let surface = compositor.create_surface(qh, ());
        let region = compositor.create_region(qh, ());
        surface.set_input_region(Some(&region));
        region.destroy();
        let layer = layer_shell.get_layer_surface(&surface, Some(&o.wl), zwlr_layer_shell_v1::Layer::Background, "pano_wall".into(), qh, gname);
        use zwlr_layer_surface_v1::Anchor;
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_exclusive_zone(-1);
        layer.set_size(0, 0);
        layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::None);
        o.viewport = viewporter.map(|v| v.get_viewport(&surface, qh, ()));
        surface.commit();
        o.surface = Some(surface);
        o.layer = Some(layer);
        dlog!("{}: surface created, slice {}", name, o.slice + 1);
        if let Some(ipc) = &mut self.ipc {
            ipc.output_added(&name);
        }
    }

    /// make sure the wall and buffers match the output pixel size, then show the current spot
    fn refresh(&mut self, gname: u32, qh: &QueueHandle<State>) {
        let shm = match &self.shm {
            Some(s) => s.clone(),
            None => return,
        };
        let have_vp = self.viewporter.is_some();
        let cfg = self.cfg.clone();
        let o = match self.out_mut(gname) {
            Some(o) => o,
            None => return,
        };
        if o.surface.is_none() || o.logical.0 <= 0 || o.logical.1 <= 0 {
            return;
        }
        let (pw, ph) = o.pixel_size(have_vp);
        if pw < 2 || ph < 2 {
            return;
        }
        let rebuild = o.wall.is_none() || (pw, ph) != (o.pw, o.ph);
        if rebuild {
            o.drop_buffers();
            o.wall = None;
            o.anim = None;
            o.pw = pw;
            o.ph = ph;
            let t = Instant::now();
            match wall::Wall::open(&cfg, o.fit, pw, ph) {
                Ok(w) => o.wall = Some(w),
                Err(e) => {
                    eprintln!("pano_wall: {}: cannot build the wall at {}x{}: {}", o.label(), pw, ph, e);
                    return;
                }
            }
            dlog!("{}: wall {}x{} ready in {:.2} s", o.label(), pw, ph, t.elapsed().as_secs_f64());
            // hand the decode and resize memory of the build threads back to the system
            unsafe { libc::malloc_trim(0) };
            let size = pw * ph * 4;
            let total = size * NBUF;
            let fd = unsafe { libc::memfd_create(c"pano_wall".as_ptr(), libc::MFD_CLOEXEC) };
            if fd < 0 {
                return;
            }
            let file = fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
            if file.set_len(total as u64).is_err() {
                return;
            }
            let map = match unsafe { memmap2::MmapMut::map_mut(&file) } {
                Ok(m) => m,
                Err(_) => return,
            };
            let pool = shm.create_pool(file.as_fd(), total as i32, qh, ());
            for i in 0..NBUF {
                let b = pool.create_buffer((i * size) as i32, pw as i32, ph as i32, (pw * 4) as i32, wl_shm::Format::Xrgb8888, qh, (gname, i));
                o.bufs.push(Buf { buffer: b, busy: false });
            }
            o.pool = Some(pool);
            o.pool_map = Some(map);
            o.pos = (o.slice * pw) as f64;
        }
        if let (Some(v), Some(s)) = (&o.viewport, &o.surface) {
            v.set_destination(o.logical.0, o.logical.1);
            s.set_buffer_scale(1);
        } else if let Some(s) = &o.surface {
            s.set_buffer_scale(o.scale.max(1));
        }
        o.configured = true;
        if rebuild || o.anim.is_none() {
            let p = o.pos;
            let fp = o.frame_pending;
            o.draw(p, fp || o.anim.is_some(), qh);
        } else if let Some(s) = &o.surface {
            s.commit();
        }
    }

    fn remove_output(&mut self, i: usize) {
        let mut o = self.outs.remove(i);
        dlog!("{}: removed", o.label());
        o.teardown();
        if let (Some(ipc), Some(n)) = (&mut self.ipc, &o.name) {
            ipc.output_removed(n);
        }
        if o.wl.version() >= 3 {
            o.wl.release();
        }
    }
}

// ---------- dispatch ----------

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(st: &mut Self, reg: &wl_registry::WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        match ev {
            wl_registry::Event::Global { name, interface, version } => match interface.as_str() {
                "wl_compositor" => st.compositor = Some(reg.bind(name, version.min(4), qh, ())),
                "wl_shm" => st.shm = Some(reg.bind(name, 1, qh, ())),
                "zwlr_layer_shell_v1" => st.layer_shell = Some(reg.bind(name, version.min(4), qh, ())),
                "wp_viewporter" => st.viewporter = Some(reg.bind(name, 1, qh, ())),
                "ext_workspace_manager_v1" => st.ext_global = Some((name, version)),
                "wl_output" => {
                    let o: wl_output::WlOutput = reg.bind(name, version.min(4), qh, name);
                    st.outs.push(Out::new(name, o));
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(i) = st.outs.iter().position(|o| o.gname == name) {
                    st.remove_output(i);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for State {
    fn event(st: &mut Self, _: &wl_output::WlOutput, ev: wl_output::Event, gname: &u32, _: &Connection, qh: &QueueHandle<Self>) {
        let started = st.started;
        let o = match st.out_mut(*gname) {
            Some(o) => o,
            None => return,
        };
        match ev {
            wl_output::Event::Name { name } => o.name = Some(name),
            wl_output::Event::Geometry { transform, .. } => {
                use wl_output::Transform as T;
                o.swapped = matches!(transform, WEnum::Value(T::_90 | T::_270 | T::Flipped90 | T::Flipped270));
            }
            wl_output::Event::Scale { factor } => o.scale = factor,
            wl_output::Event::Mode { flags: WEnum::Value(f), width, height, .. } if f.contains(wl_output::Mode::Current) => {
                o.mode = (width, height)
            }
            wl_output::Event::Done => {
                o.done = true;
                let needs_setup = o.surface.is_none();
                let configured = o.configured;
                if started && needs_setup {
                    // a monitor plugged in later, or one whose surface was closed
                    st.setup(*gname, qh);
                } else if configured {
                    // mode, scale or rotation may have changed
                    st.refresh(*gname, qh);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, u32> for State {
    fn event(st: &mut Self, layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ev: zwlr_layer_surface_v1::Event, gname: &u32, _: &Connection, qh: &QueueHandle<Self>) {
        match ev {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                layer.ack_configure(serial);
                if let Some(o) = st.out_mut(*gname) {
                    if width > 0 && height > 0 {
                        o.logical = (width as i32, height as i32);
                    }
                }
                st.refresh(*gname, qh);
            }
            zwlr_layer_surface_v1::Event::Closed => {
                if let Some(o) = st.out_mut(*gname) {
                    dlog!("{}: surface closed", o.label());
                    o.teardown();
                    o.closed = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, u32> for State {
    fn event(st: &mut Self, _: &wl_callback::WlCallback, ev: wl_callback::Event, gname: &u32, _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_callback::Event::Done { callback_data } = ev {
            if let Some(o) = st.out_mut(*gname) {
                o.on_frame(callback_data, qh);
            }
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, (u32, usize)> for State {
    fn event(st: &mut Self, _: &wl_buffer::WlBuffer, ev: wl_buffer::Event, data: &(u32, usize), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_buffer::Event::Release = ev {
            if let Some(o) = st.out_mut(data.0) {
                if let Some(b) = o.bufs.get_mut(data.1) {
                    b.busy = false;
                }
            }
        }
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_region::WlRegion);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore zwlr_layer_shell_v1::ZwlrLayerShellV1);
delegate_noop!(State: ignore wp_viewporter::WpViewporter);
delegate_noop!(State: ignore wp_viewport::WpViewport);

// ---------- single copy per display ----------

fn display_name() -> String {
    std::env::var("WAYLAND_DISPLAY").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "wayland-0".into())
}

fn run_dir() -> String {
    std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into())
}

fn wait_gone(pid: i32, ms: u64) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(ms) {
        if unsafe { libc::kill(pid, 0) } != 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

// the WAYLAND_DISPLAY a process was started with
fn proc_display(pid: i32) -> Option<String> {
    let env = fs::read(format!("/proc/{}/environ", pid)).ok()?;
    let mut disp = "wayland-0".to_string();
    for kv in env.split(|&b| b == 0) {
        if let Some(v) = kv.strip_prefix(b"WAYLAND_DISPLAY=") {
            if !v.is_empty() {
                disp = String::from_utf8_lossy(v).into_owned();
            }
        }
    }
    Some(disp)
}

// arguments of a process, to tell a running wall from a --check or --list-workspaces run
fn is_tool_run(pid: i32) -> bool {
    let cmd = fs::read(format!("/proc/{}/cmdline", pid)).unwrap_or_default();
    cmd.split(|&b| b == 0).any(|a| {
        matches!(a, b"--check" | b"--print-config" | b"--init-config" | b"--list-workspaces" | b"--build-cache" | b"--help" | b"-h")
    })
}

/// stop other copies of this program on the same Wayland display, keep copies on other displays
fn replace_running() {
    let me = std::process::id() as i32;
    let comm = fs::read_to_string("/proc/self/comm").unwrap_or_default().trim().to_string();
    let disp = display_name();
    let uid = unsafe { libc::getuid() };
    let mut victims = Vec::new();
    if let Ok(rd) = fs::read_dir("/proc") {
        for e in rd.flatten() {
            let pid: i32 = match e.file_name().to_string_lossy().parse() {
                Ok(p) => p,
                Err(_) => continue,
            };
            if pid == me {
                continue;
            }
            use std::os::unix::fs::MetadataExt;
            if e.metadata().map(|m| m.uid() != uid).unwrap_or(true) {
                continue;
            }
            let c = fs::read_to_string(format!("/proc/{}/comm", pid)).unwrap_or_default();
            if c.trim() != comm || is_tool_run(pid) {
                continue;
            }
            if proc_display(pid).as_deref() == Some(disp.as_str()) {
                victims.push(pid);
            }
        }
    }
    for pid in victims {
        dlog!("stopping the running copy {}", pid);
        unsafe { libc::kill(pid, libc::SIGTERM) };
        if !wait_gone(pid, 2000) {
            unsafe { libc::kill(pid, libc::SIGKILL) };
            wait_gone(pid, 500);
        }
    }
    let _ = fs::write(format!("{}/pano_wall-{}.pid", run_dir(), disp), format!("{}\n", me));
}

// once our own surfaces are up, the other wallpaper programs named in the config can go
fn stop_others(list: &[String]) {
    for p in list {
        let _ = Command::new("pkill").args(["-x", p]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
}

// ---------- setup ----------

fn connect(st: &mut State) -> (Connection, EventQueue<State>, QueueHandle<State>) {
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("pano_wall: cannot connect to a Wayland display ({}). Is WAYLAND_DISPLAY set?", e);
            std::process::exit(1);
        }
    };
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    st.registry = Some(conn.display().get_registry(&qh, ()));
    queue.roundtrip(st).expect("roundtrip");
    queue.roundtrip(st).expect("roundtrip");
    (conn, queue, qh)
}

fn bind_ext(st: &mut State, queue: &mut EventQueue<State>, qh: &QueueHandle<State>) -> bool {
    // bind on the first registry, a second one would announce every output again
    let (name, version, reg) = match (st.ext_global, &st.registry) {
        (Some(g), Some(r)) => (g.0, g.1, r.clone()),
        _ => return false,
    };
    let mgr: ExtWorkspaceManagerV1 = reg.bind(name, version.min(1), qh, ());
    st.ext.mgr = Some(mgr);
    for _ in 0..3 {
        let _ = queue.roundtrip(st);
    }
    st.ext.dones > 0
}

/// outputs that will show the wall
fn wanted_outputs(st: &State) -> Vec<String> {
    st.outs.iter().filter_map(|o| o.name.clone()).filter(|n| st.cfg.rule(n).on).collect()
}

/// does ext-workspace give every wanted output an active workspace
fn ext_covers(st: &State) -> bool {
    let act = st.ext.active();
    let wanted = wanted_outputs(st);
    !wanted.is_empty()
        && wanted.iter().all(|name| {
            st.outs.iter().find(|o| o.name.as_deref() == Some(name)).map(|o| act.iter().any(|(id, _)| *id == o.wl.id())).unwrap_or(false)
        })
}

/// pick and start the workspace backend
fn choose_backend(st: &mut State, queue: &mut EventQueue<State>, qh: &QueueHandle<State>, sink: ws::Sink) -> &'static str {
    let want = st.cfg.backend;
    if want == Backend::Ext || want == Backend::Auto {
        if bind_ext(st, queue, qh) && (want == Backend::Ext || ext_covers(st)) {
            st.use_ext = true;
            return "ext";
        }
        st.ext.stop();
        if want == Backend::Ext {
            eprintln!("pano_wall: this compositor has no usable ext-workspace, workspaces are not followed");
            return "none";
        }
    }
    let ipc = match want {
        Backend::Auto => ws::detect_ipc(),
        Backend::None => None,
        b => Some(b),
    };
    if let Some(b) = ipc {
        if let Some(h) = ws::start(b, sink) {
            st.ipc = Some(h);
            return config::backend_name(b);
        }
        eprintln!("pano_wall: backend {} cannot start here, workspaces are not followed", config::backend_name(b));
    }
    "none"
}

// ---------- tools ----------

fn list_workspaces(cfg: Config) {
    let mut st = State::new(cfg);
    let (_conn, mut queue, qh) = connect(&mut st);
    println!("outputs:");
    for o in &st.outs {
        println!(
            "  {} mode {}x{} scale {}{}",
            o.name.as_deref().unwrap_or("?"),
            o.mode.0,
            o.mode.1,
            o.scale,
            if st.cfg.rule(o.name.as_deref().unwrap_or("")).on { "" } else { " (off in config)" }
        );
    }
    if st.ext_global.is_some() {
        bind_ext(&mut st, &mut queue, &qh);
        println!("ext-workspace-v1: present");
        let names: HashMap<_, _> = st.outs.iter().map(|o| (o.wl.id(), o.name.clone().unwrap_or_default())).collect();
        print!("{}", st.ext.dump(&|id| names.get(id).cloned().unwrap_or_else(|| "?".into())));
        println!("ext gives every output an active workspace: {}", if ext_covers(&st) { "yes" } else { "no" });
        st.ext.stop();
    } else {
        println!("ext-workspace-v1: not offered by this compositor");
    }
    let ipc = ws::detect_ipc();
    println!("compositor IPC found: {}", ipc.map(config::backend_name).unwrap_or("none"));
    let b = match st.cfg.backend {
        Backend::Auto | Backend::Ext => ipc,
        Backend::None => None,
        b => Some(b),
    };
    if let Some(b) = b {
        let mut pipe = [0i32; 2];
        unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) };
        let (tx, rx) = mpsc::channel();
        if let Some(mut h) = ws::start(b, ws::Sink::new(tx, pipe[1])) {
            for n in wanted_outputs(&st) {
                h.output_added(&n);
            }
            println!("{} reports (1.5 s):", config::backend_name(b));
            let t = Instant::now();
            while t.elapsed() < Duration::from_millis(1500) {
                while let Ok(e) = rx.try_recv() {
                    println!("  {} shows workspace {} -> slice {}", e.output, e.number, st.cfg.slice_for(e.number) + 1);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            for n in wanted_outputs(&st) {
                h.output_removed(&n);
            }
        }
    }
}

fn build_cache(cfg: Config) {
    let mut st = State::new(cfg);
    let _conn = connect(&mut st);
    for o in &st.outs {
        let name = o.name.clone().unwrap_or_else(|| "?".into());
        let rule = st.cfg.rule(&name);
        if !rule.on {
            continue;
        }
        let (w, h) = if o.swapped { (o.mode.1, o.mode.0) } else { o.mode };
        if w < 2 || h < 2 {
            println!("{}: no mode, skipped", name);
            continue;
        }
        let t = Instant::now();
        match wall::Wall::open(&st.cfg, rule.fit, w as usize, h as usize) {
            Ok(_) => println!("{} {}x{} ready in {:.2} s", name, w, h, t.elapsed().as_secs_f64()),
            Err(e) => println!("{} failed: {}", name, e),
        }
    }
}

fn init_config(force: bool, path: Option<std::path::PathBuf>) -> i32 {
    let path = path.unwrap_or_else(config::default_config_path);
    if path.exists() && !force {
        eprintln!("{} already exists, add --force to overwrite it", path.display());
        return 1;
    }
    if let Some(d) = path.parent() {
        let _ = fs::create_dir_all(d);
    }
    match fs::write(&path, config::EXAMPLE_CONFIG) {
        Ok(_) => {
            println!("wrote {}", path.display());
            0
        }
        Err(e) => {
            eprintln!("cannot write {}: {}", path.display(), e);
            1
        }
    }
}

// ---------- main ----------

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (action, cfg, problems) = config::load(&args);
    DEBUG.store(cfg.debug, Ordering::Relaxed);
    let fatal = problems.iter().any(|p| p.fatal);
    match action {
        Action::Help => {
            print!("{}", config::HELP);
            return;
        }
        Action::Version => {
            println!("pano_wall {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Action::PrintConfig => {
            print!("{}", config::EXAMPLE_CONFIG);
            return;
        }
        Action::InitConfig { force } => {
            let path = args.windows(2).find(|w| w[0] == "--config" || w[0] == "-c").map(|w| config::expand_path(&w[1], None));
            std::process::exit(init_config(force, path));
        }
        Action::Check => {
            print!("{}", config::describe(&cfg));
            if problems.is_empty() {
                println!("no problems found");
            }
            for p in &problems {
                println!("{}: {}", if p.fatal { "error" } else { "warning" }, p.text);
            }
            std::process::exit(if fatal { 1 } else { 0 });
        }
        _ => {}
    }
    for p in &problems {
        eprintln!("pano_wall: {}: {}", if p.fatal { "error" } else { "warning" }, p.text);
    }
    if fatal && action != Action::ListWorkspaces {
        std::process::exit(1);
    }
    match action {
        Action::ListWorkspaces => return list_workspaces(cfg),
        Action::BuildCache => return build_cache(cfg),
        _ => {}
    }

    if cfg.replace {
        replace_running();
    }
    let mut st = State::new(cfg);
    let (conn, mut queue, qh) = connect(&mut st);
    if st.layer_shell.is_none() || st.compositor.is_none() || st.shm.is_none() {
        eprintln!("pano_wall: this compositor has no layer shell (zwlr_layer_shell_v1), so it cannot show a wallpaper client. GNOME is one of those.");
        std::process::exit(1);
    }
    let mut pipe = [0i32; 2];
    unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) };
    let (tx, rx) = mpsc::channel::<ws::Event>();
    let used = choose_backend(&mut st, &mut queue, &qh, ws::Sink::new(tx, pipe[1]));
    eprintln!("pano_wall: following workspaces with: {}", used);
    st.started = true;
    let ids: Vec<u32> = st.outs.iter().map(|o| o.gname).collect();
    for g in ids {
        st.setup(g, &qh);
    }
    // the first ext state arrived before the surfaces existed
    st.ext_done(&qh);
    let _ = queue.roundtrip(&mut st);

    loop {
        if !st.others_stopped && st.outs.iter().all(|o| o.surface.is_none() || o.configured) {
            // our wall is on screen now
            let _ = conn.flush();
            let _ = queue.roundtrip(&mut st);
            stop_others(&st.cfg.stop);
            st.others_stopped = true;
        }
        if let Err(e) = conn.flush() {
            eprintln!("pano_wall: flush: {}", e);
            std::process::exit(1);
        }
        let guard = match queue.prepare_read() {
            Some(g) => g,
            None => {
                let _ = queue.dispatch_pending(&mut st);
                continue;
            }
        };
        let wfd = guard.connection_fd().as_raw_fd();
        let mut fds = [
            libc::pollfd { fd: wfd, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: pipe[0], events: libc::POLLIN, revents: 0 },
        ];
        let r = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
        if r < 0 {
            drop(guard);
            continue;
        }
        if fds[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            eprintln!("pano_wall: compositor gone");
            std::process::exit(0);
        }
        if fds[0].revents & libc::POLLIN != 0 {
            if let Err(e) = guard.read() {
                eprintln!("pano_wall: read: {}", e);
                std::process::exit(1);
            }
        } else {
            drop(guard);
        }
        if let Err(e) = queue.dispatch_pending(&mut st) {
            eprintln!("pano_wall: protocol error: {}", e);
            std::process::exit(1);
        }
        if fds[1].revents & libc::POLLIN != 0 {
            let mut b = [0u8; 64];
            while unsafe { libc::read(pipe[0], b.as_mut_ptr() as *mut libc::c_void, b.len()) } > 0 {}
            while let Ok(e) = rx.try_recv() {
                st.apply_number(&e.output, e.number, &qh);
            }
        }
    }
}
