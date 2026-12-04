//! The long wall of one output: all slices side by side, scaled to the output pixel size,
//! kept as raw XRGB8888 in the cache folder and mmapped.
//!
//! The file name carries a hash of everything that shapes the wall (picture paths, sizes and
//! mtimes, fit, slice count, pixel size), so a changed picture or setting builds a new file.
//! Older files of the same pixel size are removed when a new one is built.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;

use crate::config::{Config, Fit, Images};

const BUILD_THREADS: usize = 4;
const VERSION: &str = "pano_wall wall v2";

pub struct Wall {
    map: memmap2::Mmap,
    w: usize,
    h: usize,
    n: usize,
}

/// what a wall of one output is made of
struct Plan {
    n: usize,
    fit: Fit,
    // per slice picture (per workspace mode) or one panorama
    slices: Vec<Option<PathBuf>>,
    panorama: Option<PathBuf>,
    fallback: Option<PathBuf>,
}

impl Plan {
    fn new(cfg: &Config, fit: Fit) -> Plan {
        let n = cfg.count.max(1);
        match &cfg.images {
            Some(Images::Panorama(p)) => Plan { n, fit, slices: vec![], panorama: Some(p.clone()), fallback: cfg.default_image.clone() },
            _ => Plan { n, fit, slices: (0..n).map(|i| cfg.image_for(i)).collect(), panorama: None, fallback: cfg.default_image.clone() },
        }
    }

    fn key(&self, w: usize, h: usize) -> String {
        let mut k = format!("{}\n{}x{} n {} fit {:?}\n", VERSION, w, h, self.n, self.fit);
        let mut add = |tag: &str, p: &Option<PathBuf>| {
            let (len, mt) = p
                .as_ref()
                .and_then(|p| fs::metadata(p).ok())
                .map(|m| {
                    let mt = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
                    (m.len(), mt)
                })
                .unwrap_or((0, 0));
            let name = p.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "-".into());
            k.push_str(&format!("{} {} {} {}\n", tag, name, len, mt));
        };
        add("panorama", &self.panorama);
        add("fallback", &self.fallback);
        for s in &self.slices {
            add("slice", s);
        }
        k
    }
}

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

impl Wall {
    pub fn open(cfg: &Config, fit: Fit, w: usize, h: usize) -> io::Result<Wall> {
        let plan = Plan::new(cfg, fit);
        let dir = &cfg.cache_dir;
        fs::create_dir_all(dir)?;
        let key = plan.key(w, h);
        let stem = format!("wall_{}x{}_{:016x}", w, h, fnv(&key));
        let data = dir.join(format!("{}.xrgb", stem));
        let keyf = dir.join(format!("{}.key", stem));
        let total = (plan.n * w * h * 4) as u64;
        let fresh = fs::read_to_string(&keyf).map(|k| k == key).unwrap_or(false)
            && fs::metadata(&data).map(|m| m.len() == total).unwrap_or(false);
        if !fresh {
            build(&plan, &data, w, h)?;
            fs::write(&keyf, &key)?;
            prune(dir, w, h, &stem);
        }
        let file = fs::File::open(&data)?;
        // populate so the first slide does not stall on page faults
        let map = unsafe { memmap2::MmapOptions::new().populate().map(&file)? };
        Ok(Wall { map, w, h, n: plan.n })
    }

    pub fn slices(&self) -> usize {
        self.n
    }

    // copy the w x h window starting at wall column x into dst (tightly packed rows)
    pub fn copy_crop(&self, x: usize, dst: &mut [u8]) {
        let row = self.w * 4;
        let stride = self.n * self.w * 4;
        let off = x.min((self.n - 1) * self.w) * 4;
        for y in 0..self.h {
            let s = y * stride + off;
            dst[y * row..(y + 1) * row].copy_from_slice(&self.map[s..s + row]);
        }
    }
}

// remove older walls of this pixel size, they belong to pictures or settings that changed
fn prune(dir: &Path, w: usize, h: usize, keep: &str) {
    let prefix = format!("wall_{}x{}_", w, h);
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(&prefix) && !name.starts_with(keep) && (name.ends_with(".xrgb") || name.ends_with(".key")) {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}

struct SendPtr(*mut u8);
unsafe impl Send for SendPtr {}
unsafe impl Sync for SendPtr {}

impl SendPtr {
    fn get(&self) -> *mut u8 {
        self.0
    }
}

struct Rgb {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

fn decode(path: &Path) -> Result<Rgb, String> {
    let img = image::ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())?
        .into_rgb8();
    Ok(Rgb { w: img.width() as usize, h: img.height() as usize, px: img.into_raw() })
}

fn decode_or_fallback(p: &Option<PathBuf>, fallback: &Option<PathBuf>) -> Option<Rgb> {
    if let Some(p) = p {
        match decode(p) {
            Ok(r) => return Some(r),
            Err(e) => eprintln!("pano_wall: {}: {}", p.display(), e),
        }
    }
    if let Some(f) = fallback {
        if Some(f) != p.as_ref() {
            match decode(f) {
                Ok(r) => return Some(r),
                Err(e) => eprintln!("pano_wall: {}: {}", f.display(), e),
            }
        }
    }
    None
}

fn build(plan: &Plan, data: &Path, w: usize, h: usize) -> io::Result<()> {
    let tmp = data.with_extension(format!("tmp{}", std::process::id()));
    let n = plan.n;
    let total = n * w * h * 4;
    // a panorama is decoded once and shared by the threads
    let pano = plan.panorama.as_ref().map(|p| decode_or_fallback(&Some(p.clone()), &plan.fallback));
    let res = (|| {
        let file = fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&tmp)?;
        file.set_len(total as u64)?;
        let mut map = unsafe { memmap2::MmapMut::map_mut(&file)? };
        let base = SendPtr(map.as_mut_ptr());
        let next = AtomicUsize::new(0);
        let (base, next, pano) = (&base, &next, &pano);
        std::thread::scope(|sc| {
            for _ in 0..BUILD_THREADS.min(n) {
                sc.spawn(move || loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= n {
                        break;
                    }
                    // slice i: columns i*w .. (i+1)*w of an n*w wide canvas for a panorama,
                    // or a whole w wide canvas of its own picture
                    let rgb = match pano {
                        Some(Some(src)) => resample(src, n * w, h, plan.fit, i * w, w),
                        Some(None) => vec![24u8; w * h * 3],
                        None => match decode_or_fallback(&plan.slices[i], &plan.fallback) {
                            Some(src) => resample(&src, w, h, plan.fit, 0, w),
                            None => vec![24u8; w * h * 3],
                        },
                    };
                    let stride = n * w * 4;
                    for y in 0..h {
                        // slices fill disjoint columns of the wall
                        let row = unsafe { std::slice::from_raw_parts_mut(base.get().add(y * stride + i * w * 4), w * 4) };
                        let src = &rgb[y * w * 3..(y + 1) * w * 3];
                        for x in 0..w {
                            row[x * 4] = src[x * 3 + 2];
                            row[x * 4 + 1] = src[x * 3 + 1];
                            row[x * 4 + 2] = src[x * 3];
                            row[x * 4 + 3] = 255;
                        }
                    }
                });
            }
        });
        map.flush()?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
        return res;
    }
    fs::rename(&tmp, data)
}

fn lanczos3(x: f64) -> f64 {
    let x = x.abs();
    if x < 1e-9 {
        return 1.0;
    }
    if x >= 3.0 {
        return 0.0;
    }
    let px = std::f64::consts::PI * x;
    3.0 * px.sin() * (px / 3.0).sin() / (px * px)
}

// for output pixels d0 .. d0+count: first source index and normalized weights
fn weights(n_src: usize, d0: usize, count: usize, off: f64, scale: f64) -> Vec<(usize, Vec<f32>)> {
    let fs = (1.0 / scale).max(1.0);
    let support = 3.0 * fs;
    (d0..d0 + count)
        .map(|d| {
            let c = off + (d as f64 + 0.5) / scale;
            let lo = ((c - support).floor().max(0.0) as usize).min(n_src - 1);
            let hi = ((c + support).ceil().max(0.0) as usize).min(n_src).max(lo + 1);
            let mut ws: Vec<f64> = (lo..hi).map(|s| lanczos3((s as f64 + 0.5 - c) / fs)).collect();
            let sum: f64 = ws.iter().sum();
            if sum.abs() > 1e-12 {
                ws.iter_mut().for_each(|v| *v /= sum);
            } else {
                ws.iter_mut().for_each(|v| *v = 0.0);
                ws[0] = 1.0;
            }
            (lo, ws.into_iter().map(|v| v as f32).collect())
        })
        .collect()
}

/// Fit src onto a tw x th canvas (cover: scale to cover and crop centered, fill: stretch) and
/// return columns x0 .. x0+cw of it as packed RGB. Lanczos3, separable.
fn resample(src: &Rgb, tw: usize, th: usize, fit: Fit, x0: usize, cw: usize) -> Vec<u8> {
    let (sw, sh) = (src.w, src.h);
    if sw == tw && sh == th {
        let mut out = Vec::with_capacity(cw * th * 3);
        for y in 0..th {
            out.extend_from_slice(&src.px[(y * sw + x0) * 3..(y * sw + x0 + cw) * 3]);
        }
        return out;
    }
    let (sx, sy, ox, oy) = match fit {
        Fit::Cover => {
            let s = (tw as f64 / sw as f64).max(th as f64 / sh as f64);
            (s, s, (sw as f64 - tw as f64 / s) / 2.0, (sh as f64 - th as f64 / s) / 2.0)
        }
        Fit::Fill => (tw as f64 / sw as f64, th as f64 / sh as f64, 0.0, 0.0),
    };
    let hw = weights(sw, x0, cw, ox, sx);
    let vw = weights(sh, 0, th, oy, sy);
    // only the source rows the vertical pass reads
    let r0 = vw.iter().map(|(lo, _)| *lo).min().unwrap_or(0);
    let r1 = vw.iter().map(|(lo, ws)| lo + ws.len()).max().unwrap_or(sh);
    let mut mid = vec![0f32; (r1 - r0) * cw * 3];
    for y in r0..r1 {
        let srow = &src.px[y * sw * 3..(y + 1) * sw * 3];
        let mrow = &mut mid[(y - r0) * cw * 3..(y - r0 + 1) * cw * 3];
        for (x, (lo, ws)) in hw.iter().enumerate() {
            let (mut r, mut g, mut b) = (0f32, 0f32, 0f32);
            for (k, wt) in ws.iter().enumerate() {
                let s = (lo + k) * 3;
                r += srow[s] as f32 * wt;
                g += srow[s + 1] as f32 * wt;
                b += srow[s + 2] as f32 * wt;
            }
            mrow[x * 3] = r;
            mrow[x * 3 + 1] = g;
            mrow[x * 3 + 2] = b;
        }
    }
    let mut out = vec![0u8; cw * th * 3];
    let mut acc = vec![0f32; cw * 3];
    for (y, (lo, ws)) in vw.iter().enumerate() {
        acc.iter_mut().for_each(|v| *v = 0.0);
        for (k, wt) in ws.iter().enumerate() {
            let m = lo + k - r0;
            let mrow = &mid[m * cw * 3..(m + 1) * cw * 3];
            for (a, v) in acc.iter_mut().zip(mrow) {
                *a += v * wt;
            }
        }
        for (o, a) in out[y * cw * 3..(y + 1) * cw * 3].iter_mut().zip(&acc) {
            *o = a.round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(w: usize, h: usize) -> Rgb {
        let mut px = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                px.extend_from_slice(&[(x * 255 / (w - 1)) as u8, (y * 255 / (h - 1)) as u8, 77]);
            }
        }
        Rgb { w, h, px }
    }

    #[test]
    fn panorama_cut_matches_whole_resize() {
        // cutting the fitted panorama into slices must give the same pixels as fitting it whole
        let src = ramp(400, 60);
        for fit in [Fit::Cover, Fit::Fill] {
            let whole = resample(&src, 5 * 32, 24, fit, 0, 5 * 32);
            for i in 0..5 {
                let part = resample(&src, 5 * 32, 24, fit, i * 32, 32);
                for y in 0..24 {
                    assert_eq!(&part[y * 32 * 3..(y + 1) * 32 * 3], &whole[(y * 160 + i * 32) * 3..(y * 160 + i * 32 + 32) * 3]);
                }
            }
        }
    }

    #[test]
    fn cover_crops_fill_stretches() {
        // a wide source on a square canvas: cover keeps the middle, fill keeps both ends
        let src = ramp(300, 100);
        let cover = resample(&src, 50, 50, Fit::Cover, 0, 50);
        let fill = resample(&src, 50, 50, Fit::Fill, 0, 50);
        assert!(cover[0] > 60, "cover left edge {}", cover[0]);
        assert!(fill[0] < 10, "fill left edge {}", fill[0]);
        assert!(fill[49 * 3] > 245);
    }

    #[test]
    fn same_size_is_a_copy() {
        let src = ramp(64, 16);
        let out = resample(&src, 64, 16, Fit::Cover, 16, 16);
        assert_eq!(&out[0..3], &src.px[16 * 3..17 * 3]);
    }
}
