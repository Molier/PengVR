//! `dev.draw_probe`, request `views`: where every draw and dispatch of a few frames takes its view from. Log only.
//!
//! The file `views` in the probe's folder holds how many presents to record (empty: 3, at most 12). For two seconds before,
//! the shaders' table reads are looked up (`crumbs`); then each call is written with its phase, programs, targets,
//! viewport, scissor and root arguments, and each buffer it is given with the first bytes it held at that moment.
//! `views-N.txt` has the calls, `views-N.bin` the bytes; `tools/view_census.py` finds the matrices in them.
//!
//! Not seen: buffers reached through a heap index in a constant, and what the card itself writes before it reads.
//! A buffer given by a table the shader's reads are not known for is marked `u`: bound, perhaps not read.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

use pengvin_probe::Mutex;

use super::{CommandList, DrawCall, crumbs, param_set, pipeline, root_word};
use crate::d3d12x::RootLocation;
use crate::d3d12x::descriptors::{Held, held};

const OFF: u8 = 0;
const PRIME: u8 = 1;
const ON: u8 = 2;
const HEAD: usize = 4096;
const UNKNOWN_SLOTS: u32 = 64;
const MOST_BYTES: usize = 384 << 20;
/// Buffers up to this size are searched for the references' bytes.
const SEARCHED: u64 = 64 << 20;

static STAGE: AtomicU8 = AtomicU8::new(OFF);
static FRAMES_LEFT: AtomicU32 = AtomicU32::new(0);
static LOG: Mutex<Option<Box<Log>>> = Mutex::new(None);
static PROGRAMS: Mutex<Vec<(u32, u64)>> = Mutex::new(Vec::new());

#[derive(Default)]
struct Log {
    text: String,
    bytes: Vec<u8>,
    /// Where and how long, this present: which piece of `bytes` it is.
    seen: HashMap<(u64, usize), Option<(usize, usize)>>,
    pieces: HashMap<(u64, usize), usize>,
    large: HashMap<u64, u64>,
    references: Vec<(&'static str, Vec<u8>)>,
    present: u32,
    calls: u32,
}

fn hash(bytes: &[u8]) -> u64 {
    bytes.chunks(8).fold(0xcbf2_9ce4_8422_2325, |h, c| {
        let mut w = [0; 8];
        w[..c.len()].copy_from_slice(c);
        (h ^ u64::from_le_bytes(w)).wrapping_mul(0x0100_0000_01b3).rotate_left(23)
    })
}

impl Log {
    fn piece(&mut self, at: u64, len: usize) -> Option<(usize, usize)> {
        if let Some(known) = self.seen.get(&(at, len)) {
            return *known;
        }
        let mut raw = vec![0; len];
        let kept = (self.bytes.len() + len <= MOST_BYTES && crumbs::peek(at, &mut raw)).then(|| {
            let bytes = &mut self.bytes;
            let start = *self.pieces.entry((hash(&raw), len)).or_insert_with(|| {
                bytes.extend_from_slice(&raw);
                bytes.len() - len
            });
            (start, len)
        });
        self.seen.insert((at, len), kept);
        kept
    }

    fn buffer(&mut self, name: &str, base: u64, stride: u64, bytes: u64) {
        let len = (bytes.min(HEAD as u64) as usize) & !3;
        let _ = write!(self.text, " {name}={base:x}:{stride}:{bytes}");
        if len == 0 {
            return;
        }
        if let Some((at, len)) = self.piece(base, len) {
            let _ = write!(self.text, "@{at}+{len}");
        }
        if bytes > HEAD as u64 {
            let most = self.large.entry(base).or_default();
            *most = (*most).max(bytes);
        }
    }

    fn table(&mut self, param: usize, table: u64, offsets: Option<&crumbs::Offsets>) {
        let all: Vec<u32>;
        let (words, mark) = match offsets {
            Some(known) => (&known.words[..], 't'),
            None => {
                all = (0..UNKNOWN_SLOTS).map(|i| i * 32).collect();
                (&all[..], 'u')
            }
        };
        for &offset in words {
            let mut row = [0; 32];
            if !crumbs::peek(table + u64::from(offset), &mut row) {
                continue;
            }
            let w: [u32; 8] = std::array::from_fn(|k| u32::from_le_bytes(row[4 * k..4 * k + 4].try_into().unwrap()));
            if w == [0; 8] {
                continue;
            }
            match held(&w) {
                Held::Buffer => {
                    let base = u64::from(w[0]) | u64::from(w[1] & 0xffff) << 32;
                    let stride = u64::from(w[1] >> 16 & 0x3fff);
                    if base >= 0x1_0000 {
                        self.buffer(&format!("{mark}{param}+{offset}"), base, stride, u64::from(w[2]) * stride.max(1));
                    }
                }
                Held::Tsharp => {
                    let _ = write!(self.text, " i{mark}{param}+{offset}={:x}:{:x}:{:x}:{:x}", w[0], w[1], w[2], w[3]);
                }
                Held::ImageHandle => {
                    let _ = write!(self.text, " h{mark}{param}+{offset}={:x}:{:x}:{:x}", w[0], w[1], w[2]);
                }
            }
        }
    }

    /// Where the references' first 48 bytes lie in the large buffers, now.
    fn search(&mut self) {
        let mut wanted: Vec<(&'static str, usize, [u8; 48])> = Vec::new();
        for (i, (name, bytes)) in self.references.iter().enumerate() {
            if let Some(first) = bytes.first_chunk::<48>() && first[..12] != [0; 12] {
                wanted.push((name, i, *first));
            }
        }
        if wanted.is_empty() {
            return;
        }
        let mut page = vec![0u8; 1 << 20];
        for (&base, &bytes) in &self.large {
            let end = bytes.min(SEARCHED);
            let mut at = 0;
            while at < end {
                let len = (end - at).min(page.len() as u64) as usize & !15;
                if len < 48 || !crumbs::peek(base + at, &mut page[..len]) {
                    break;
                }
                for start in (0..=len - 48).step_by(16) {
                    for (name, i, first) in &wanted {
                        if page[start..start + 48] == first[..] {
                            let _ = writeln!(self.text, "found {name} ref={i} in={base:x} at={}", at + start as u64);
                        }
                    }
                }
                at += (len - if len == page.len() { 48 } else { 0 }) as u64;
            }
        }
    }
}

/// The recorder's name for a program (`profiling gpu --by shader`), so that its times can be put beside the calls.
pub(crate) fn program(id: u32, hash: u64) {
    PROGRAMS.lock().unwrap_or_else(|e| e.into_inner()).push((id, hash));
}

#[inline]
pub(crate) fn active() -> bool {
    STAGE.load(Relaxed) != OFF
}

/// A matrix or a palette the title's own code just made, to be found again in what the card is given.
pub fn reference(name: &'static str, bytes: impl FnOnce() -> Option<Vec<u8>>) {
    let (logged, followed) = (STAGE.load(Relaxed) == ON, super::view_near::wants(name));
    if !logged && !followed {
        return;
    }
    let Some(bytes) = bytes() else { return };
    if followed {
        super::view_near::follow(name, &bytes);
    }
    if !logged {
        return;
    }
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let Some(log) = log.as_mut() else { return };
    let start = log.bytes.len();
    log.bytes.extend_from_slice(&bytes);
    let _ = writeln!(log.text, "ref {name} {} present={} @{start}+{}", log.references.len(), log.present, bytes.len());
    log.references.push((name, bytes));
}

/// Another picture was handed over.
pub(crate) fn presented() {
    if STAGE.load(Relaxed) != ON {
        return;
    }
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let Some(log) = log.as_mut() else { return };
    log.search();
    log.present += 1;
    log.seen.clear();
    let _ = writeln!(log.text, "present {}", log.present);
    if FRAMES_LEFT.fetch_sub(1, Relaxed) <= 1 {
        STAGE.store(OFF, Relaxed);
    }
}

/// Records as the request `asked` says and writes it to `dir`; blocks the probe's own thread until then.
pub(crate) fn record(dir: &Path, asked: &str) -> std::io::Result<()> {
    let frames = asked.trim().parse::<u32>().unwrap_or(3).clamp(1, 12);
    STAGE.store(PRIME, Relaxed);
    std::thread::sleep(Duration::from_secs(2));
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::default());
    FRAMES_LEFT.store(frames, Relaxed);
    STAGE.store(ON, Relaxed);
    let begun = Instant::now();
    while active() && begun.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(20));
    }
    STAGE.store(OFF, Relaxed);
    let Some(mut log) = LOG.lock().unwrap_or_else(|e| e.into_inner()).take() else { return Ok(()) };
    for (id, hash) in PROGRAMS.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let _ = writeln!(log.text, "prog {id:08x} {hash:016x}");
    }
    let serial = (1..).find(|n| !dir.join(format!("views-{n}.txt")).exists()).unwrap_or(1);
    std::fs::File::create(dir.join(format!("views-{serial}.bin")))?.write_all(&log.bytes)?;
    std::fs::File::create(dir.join(format!("views-{serial}.txt")))?.write_all(log.text.as_bytes())?;
    tracing::info!(serial, calls = log.calls, presents = log.present, bytes = log.bytes.len(), "dev.draw_probe: views written");
    Ok(())
}

impl CommandList {
    /// Notes the call about to be recorded with everything it is given.
    #[cold]
    pub(super) fn note_views(&self, graphics: bool, pso: &pipeline::PipelineState, call: DrawCall, threads: Option<[u32; 3]>) {
        let (layout, user, given) = if graphics {
            (&self.graphics_layout, &self.graphics_user, self.graphics.given)
        } else {
            (&self.compute_layout, &self.compute_user, self.compute.given)
        };
        let Some(layout) = layout else { return };
        let offsets = |location| match location {
            RootLocation::UserSgpr(sgpr) => pso.table_offsets(sgpr as u8),
            RootLocation::Spill(_) => None,
        };
        if STAGE.load(Relaxed) == PRIME {
            for slot in layout.params.iter().filter(|slot| slot.kind == 0) {
                let _ = offsets(slot.location);
            }
            return;
        }
        let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
        let Some(log) = log.as_mut() else { return };
        log.calls += 1;
        let _ = write!(log.text, "{} n={} list={:x} rec={} phase={:?} ps=", if graphics { "draw" } else { "disp" },
            log.calls, std::ptr::from_ref(self) as usize, self.recording, pengvin_core::gpu::phase::current().unwrap_or(0));
        if graphics {
            for (stage, code, _) in pso.graphics_programs().into_iter().flat_map(|p| p.iter()) {
                let _ = write!(log.text, "{stage:?}-{:08x},", code.program_id());
            }
            for (at, target) in self.rtvs[..self.rtv_count].iter().enumerate() {
                if let Some(t) = target {
                    let _ = write!(log.text, " rt{at}={:x}:{}x{}:{}:{}", t.va, t.width, t.height, t.dxgi_format, t.first_layer);
                }
            }
            if let Some(t) = &self.dsv {
                let _ = write!(log.text, " ds={:x}:{}x{}:{}:{}", t.va, t.width, t.height, t.dxgi_format, t.first_layer);
            }
            for v in &self.viewports[..self.viewport_count.min(1)] {
                let _ = write!(log.text, " vp={},{},{},{},{},{}", v.x, v.y, v.width, v.height, v.minDepth, v.maxDepth);
            }
            for r in &self.scissors[..self.scissor_count.min(1)] {
                let _ = write!(log.text, " sc={},{},{},{}", r.offset.x, r.offset.y, r.extent.width, r.extent.height);
            }
            let _ = write!(log.text, " ib={:x}:{}", self.index_buffer.va, self.index_buffer.size);
        } else {
            let _ = write!(log.text, "Cs-{:08x},", pso.compute_id());
        }
        let _ = write!(log.text, " call={}", format!("{call:?}").replace(' ', ""));
        if let Some([x, y, z]) = threads {
            let _ = write!(log.text, " threads={x},{y},{z}");
        }
        for (param, slot) in layout.params.iter().enumerate().filter(|&(param, _)| param_set(given, param)) {
            let at = root_word(slot.location, graphics);
            let words = user.get(at..(at + slot.dwords.max(1) as usize).min(user.len())).unwrap_or_default();
            match (slot.kind, words) {
                (0, &[table, ..]) if table != 0 => log.table(param, u64::from(table), offsets(slot.location)),
                (1, words) => {
                    let _ = write!(log.text, " c{param}=");
                    words.iter().for_each(|w| { let _ = write!(log.text, "{w:x},"); });
                }
                (2..=4, &[lo, hi, ..]) => log.buffer(&format!("r{param}"), u64::from(hi) << 32 | u64::from(lo), 0, HEAD as u64),
                _ => {}
            }
        }
        log.text.push('\n');
    }
}
