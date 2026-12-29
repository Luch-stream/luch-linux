//! Receiver display dimensions and temporary GNOME layout for extended desktops.
use crate::input::map::Rect;
use luch_proto::msg::{Message, VideoDecoder, Welcome};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use zbus::{zvariant::OwnedValue, Connection};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}
impl Default for Size {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
        }
    }
}
impl Size {
    fn new(width: u64, height: u64) -> Option<Self> {
        // NV12 requires even dimensions. Do not accept unbounded dimensions from the network.
        (16..=8192).contains(&width).then_some(())?;
        (16..=8192).contains(&height).then_some(())?;
        Some(Self {
            width: width as u32 & !1,
            height: height as u32 & !1,
        })
    }
}

/// The size a show of a screen of `source` pixels goes at to a receiver whose screen is `screen` (native_size): the
/// largest of the source's own shape inside the receiver's screen, never more pixels than the source has (a bigger
/// picture would only be scaled up here and down there), even for 4:2:0. No source known (a window, no Mutter): the
/// receiver's screen as it is.
pub fn show_size(source: Option<Size>, screen: Size) -> Size {
    let Some(src) = source.filter(|s| s.width > 0 && s.height > 0) else {
        return screen;
    };
    let scale = (screen.width as f64 / src.width as f64)
        .min(screen.height as f64 / src.height as f64)
        .min(1.0);
    let even = |v: f64| ((v.round() as u32) & !1).max(16);
    Size {
        width: even(src.width as f64 * scale),
        height: even(src.height as f64 * scale),
    }
}

/// The receiver's screen for a picture in `codec` at `fps` (screen_size: `output` when its decoder takes it, never
/// more pixels than `own`, this computer's screen shown), capped by what its decoder takes for `codec`
/// (hw.video[codec].max), as a show's box. The size a mirror of a Luch receiver goes at, before show_size.
#[cfg(test)]
pub fn receiver_box(welcome: &Value, codec: &str, fps: u32, own: Option<Size>) -> Option<Size> {
    receiver_box_of(&Welcome::read(welcome), codec, fps, own)
}

fn receiver_box_of(w: &Welcome, codec: &str, fps: u32, own: Option<Size>) -> Option<Size> {
    Some(box_of(w, codec, screen_size_of(w, codec, fps, own)?))
}

/// The box of H.264 encoded on the processor (the ladder's last rung): the receiver's `current` (no raise to
/// `output`), capped by its H.264 decoder and held into 1920x1080 in its shape: 4K at 60 frames is more than a
/// processor's encoder keeps up with.
#[cfg(test)]
pub fn software_box(welcome: &Value) -> Option<Size> {
    software_box_of(&Welcome::read(welcome))
}

fn software_box_of(w: &Welcome) -> Option<Size> {
    let b = box_of(w, luch_proto::session::AVC, native_size_of(w)?);
    Some(software_cap(b))
}

/// A size held into 1920x1080 (long side first, its shape and orientation kept, even sides).
fn software_cap(size: Size) -> Size {
    let (l, s) = fit_into(long_first((size.width, size.height)), (1920, 1080));
    let (width, height) = turned_like((size.width, size.height), (l, s));
    Size { width, height }
}

/// `screen` turned as a handheld receiver is taken to be (on its side), and capped by its decoder's max for `codec`
/// either way round.
fn box_of(w: &Welcome, codec: &str, mut screen: Size) -> Size {
    // PROTOCOL.md 4a: until it says how it is turned, a phone or tablet is on its side. The welcome has how its own
    // screens stood, upright for a phone often held sideways to watch.
    let handheld = matches!(w.display().kind.as_deref(), Some("tablet" | "phone"));
    if handheld && screen.height > screen.width {
        std::mem::swap(&mut screen.width, &mut screen.height);
    }
    match w
        .video_decoder(codec)
        .and_then(|d| d.max.as_deref())
        .and_then(dims)
    {
        // A decoder's max is for its own orientation: either way round.
        Some(max) => {
            let (hi, lo) = long_first(max);
            let cap = if screen.width >= screen.height {
                Size {
                    width: hi,
                    height: lo,
                }
            } else {
                Size {
                    width: lo,
                    height: hi,
                }
            };
            show_size(Some(screen), cap)
        }
        None => screen,
    }
}

/// How a mirror's size is chosen (start_mirror): a size the person asked for, `LUCH_SIZE`, a virtual monitor (at the
/// receiver's `current`), or the receiver's box for each codec fitted to the monitor shown here (None: a window).
#[derive(Clone, Debug, PartialEq)]
pub enum Aim {
    Requested(Size),
    Env(String),
    Virtual,
    Shown(Option<Size>),
}

/// The size of one rung of a show's ladder (ladder::Sizes): a picture in `codec`, on the GPU (`gpu`) or the processor,
/// to `welcomes` (the target and a group's members that show the picture: the smallest of theirs), at `fps`. Each
/// codec its own decoder's size; H.264 on the processor no raise and at most 1920x1080 (software_box).
pub fn rung_size(aim: &Aim, welcomes: &[&Value], codec: &str, gpu: bool, fps: u32) -> Size {
    let each = |w: &Welcome| match aim {
        Aim::Requested(s) => *s,
        Aim::Env(v) => {
            // The codec's own decoder's max, else the welcome's (which is H.264's, PROTOCOL.md 3).
            let max = w
                .video_decoder(codec)
                .and_then(|d| d.max.as_deref())
                .or(w.max.as_deref());
            let (width, height) = luch_proto::session::session_size(Some(v), max);
            Size { width, height }
        }
        Aim::Virtual => native_size_of(w).unwrap_or_default(),
        // No raise to `output` without knowing this computer's own screen (a window, a desktop that does not say
        // its monitors): nothing says there are 4K pixels to show, and a window would be stretched to them.
        Aim::Shown(None) if gpu => native_size_of(w)
            .map(|n| box_of(w, codec, n))
            .unwrap_or_default(),
        Aim::Shown(shown) => if gpu {
            receiver_box_of(w, codec, fps, *shown)
        } else {
            software_box_of(w)
        }
        .unwrap_or_default(),
    };
    let size = welcomes
        .iter()
        .map(|w| each(&Welcome::read(w)))
        .min_by_key(|s| u64::from(s.width) * u64::from(s.height))
        .unwrap_or_default();
    match aim {
        // A virtual monitor is made once, at the receiver's size: every rung shows it as it is.
        Aim::Virtual => size,
        Aim::Shown(shown) if gpu => show_size(*shown, size),
        Aim::Shown(shown) => software_cap(show_size(*shown, size)),
        _ if gpu => size,
        _ => software_cap(size),
    }
}

/// A monitor that is on, as GNOME or KDE tells it.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    /// The connector's name: `HDMI-A-1` in KDE (the kernel's), `HDMI-1` in GNOME.
    pub name: String,
    /// GNOME: the vendor, product and serial it knows the monitor by; its touch screens are given to one by them.
    pub edid: Option<[String; 3]>,
    /// Quarter turns from how the panel is built, as `wl_output` counts them.
    pub turns: u8,
    pub primary: bool,
    pub px: Size,
    /// Where it lies in the desktop's layout, logical pixels.
    pub area: Rect,
}

/// The monitor a show has, and the layout's bounding box, logical pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub screen: Screen,
    pub layout: Rect,
    /// GNOME: another monitor has the same vendor, product and serial.
    pub twin: bool,
}

/// The monitors that are on: asked of GNOME, else of KDE; empty on other desktops.
pub async fn screens() -> Vec<Screen> {
    match mutter_screens().await {
        Some(all) if !all.is_empty() => all,
        _ => kde_screens().await.unwrap_or_default(),
    }
}

/// The biggest monitor, what luch-kms takes (the largest plane; it is told this one by name, `--screen`, for of two
/// alike it would take either). Of monitors of one size the primary one.
pub async fn biggest_monitor() -> Option<Shown> {
    let all = screens().await;
    let shown = biggest_of(&all);
    if let Ok(mut n) = KMS_SCREEN.lock() {
        *n = shown
            .as_ref()
            .filter(|_| all.len() > 1)
            .map(|m| m.screen.name.clone());
    }
    shown
}

/// `biggest_monitor`'s name when there are several, as it was last asked: every show asks for its size before it starts.
static KMS_SCREEN: Mutex<Option<String>> = Mutex::new(None);

/// The monitor luch-kms is to show, None when there is no choice (or nobody knows the monitors here).
pub fn kms_screen() -> Option<String> {
    KMS_SCREEN.lock().ok()?.clone()
}

fn biggest_of(all: &[Screen]) -> Option<Shown> {
    let pixels = |s: &Screen| u64::from(s.px.width) * u64::from(s.px.height);
    let mut best = all.first()?;
    for s in &all[1..] {
        if (pixels(s), s.primary) > (pixels(best), best.primary) {
            best = s;
        }
    }
    shown(all, best)
}

/// The monitor whose corner is at `position` of the layout: the one a portal's stream shows. A stream of the whole
/// desktop starts at a monitor's corner too, so it must be as big (`size`, logical pixels) as well.
pub async fn monitor_at(position: Option<(i32, i32)>, size: Option<(i32, i32)>) -> Option<Shown> {
    at_of(&screens().await, position?, size?)
}

fn at_of(all: &[Screen], position: (i32, i32), size: (i32, i32)) -> Option<Shown> {
    // The desktops round a scaled monitor's size each their own way.
    let near = |a: f64, b: i32| (a - f64::from(b)).abs() <= 2.0;
    let s = all.iter().find(|s| {
        near(s.area.x, position.0)
            && near(s.area.y, position.1)
            && near(s.area.w, size.0)
            && near(s.area.h, size.1)
    })?;
    shown(all, s)
}

fn shown(all: &[Screen], s: &Screen) -> Option<Shown> {
    let layout = all.iter().map(|s| s.area).reduce(union)?;
    Some(Shown {
        screen: s.clone(),
        layout,
        twin: s.edid.is_some() && all.iter().filter(|o| o.edid == s.edid).count() > 1,
    })
}

async fn kde_screens() -> Option<Vec<Screen>> {
    let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|d| d == "KDE"));
    if !kde {
        return None;
    }
    let asked = tokio::task::spawn_blocking(|| {
        std::process::Command::new("kscreen-doctor")
            .arg("-j")
            .stderr(std::process::Stdio::null())
            .output()
    });
    let said = tokio::time::timeout(std::time::Duration::from_secs(2), asked)
        .await
        .ok()?
        .ok()?
        .ok()?;
    kscreen_screens(&serde_json::from_slice(&said.stdout).ok()?)
}

/// The outputs that are on, from what `kscreen-doctor -j` prints.
fn kscreen_screens(said: &Value) -> Option<Vec<Screen>> {
    let mut all = Vec::new();
    for output in said["outputs"].as_array()? {
        if output["enabled"] != true {
            continue;
        }
        let Some(mode) = output["modes"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| m["id"] == output["currentModeId"])
        else {
            continue;
        };
        let (Some(name), Some(w), Some(h)) = (
            output["name"].as_str(),
            mode["size"]["width"].as_u64(),
            mode["size"]["height"].as_u64(),
        ) else {
            continue;
        };
        // KScreen's rotation is one bit: four quarter turns, then the same four flipped, which KWin's touch ignores.
        let rotation = output["rotation"].as_u64().unwrap_or(1).max(1);
        let turns = (rotation.trailing_zeros() % 4) as u8;
        let (w, h) = if turns % 2 == 1 { (h, w) } else { (w, h) };
        let Some(px) = Size::new(w, h) else {
            continue;
        };
        let scale = output["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0);
        all.push(Screen {
            name: name.into(),
            edid: None,
            turns,
            // The first in order of priority is KDE's primary one.
            primary: output["priority"] == 1,
            px,
            area: Rect {
                x: output["pos"]["x"].as_f64().unwrap_or(0.0),
                y: output["pos"]["y"].as_f64().unwrap_or(0.0),
                w: w as f64 / scale,
                h: h as f64 / scale,
            },
        });
    }
    Some(all)
}

/// The smallest box around both.
fn union(a: Rect, b: Rect) -> Rect {
    let (x0, y0) = (a.x.min(b.x), a.y.min(b.y));
    let (x1, y1) = ((a.x + a.w).max(b.x + b.w), (a.y + a.h).max(b.y + b.h));
    Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}
async fn mutter_screens() -> Option<Vec<Screen>> {
    let conn = Connection::session().await.ok()?;
    Some(mutter_screens_of(&state(&conn).await.ok()?))
}

fn mutter_screens_of(state: &State) -> Vec<Screen> {
    let logical_mode = number(&state.3, "layout-mode").unwrap_or(1) == 1;
    let mut all = Vec::new();
    for l in &state.2 {
        let Some(monitor) = l.5.first().and_then(|s| state.1.iter().find(|m| &m.0 == s)) else {
            continue;
        };
        let Some(mode) = current(monitor) else {
            continue;
        };
        // Turned a quarter (transform 1, 3, 5, 7): the picture is as high as the mode is wide.
        let (pw, ph) = if l.3 % 2 == 1 {
            (mode.2, mode.1)
        } else {
            (mode.1, mode.2)
        };
        let div = if logical_mode { l.2 } else { 1.0 };
        let (name, vendor, product, serial) = monitor.0.clone();
        all.push(Screen {
            name,
            edid: Some([vendor, product, serial]),
            turns: (l.3 % 4) as u8,
            primary: l.4,
            px: Size {
                width: pw.max(0) as u32,
                height: ph.max(0) as u32,
            },
            area: Rect {
                x: l.0 as f64,
                y: l.1 as f64,
                w: pw as f64 / div,
                h: ph as f64 / div,
            },
        });
    }
    all
}

/// Use display capabilities, never the decoder's unrelated maximum coded frame size.
/// Browsers send physical screen dimensions; older Android receivers advertise physical modes.
/// The scale a virtual monitor for this receiver gets: a tablet or phone draws at its own density (pixels per point:
/// 2 on an iPad, 2.4375 on many phones), so the extended desktop is the size of its own apps; GNOME's scales are whole
/// numbers without its experimental fractional scaling, so the nearest one, 1 to 3. A TV stays at 1.
pub fn virtual_scale(welcome: &Value) -> f64 {
    let display = Welcome::read(welcome).display();
    let handheld = matches!(display.kind.as_deref(), Some("tablet" | "phone"));
    match display.density {
        Some(d) if handheld && d.is_finite() => d.round().clamp(1.0, 3.0),
        _ => 1.0,
    }
}

/// The size to aim a picture for `codec` at `fps` at (PROTOCOL.md 5): the mode the receiver's screen really runs at
/// (`output`) when it is bigger than `current` on both sides, the same shape within a percent, held to 3840x2160 and
/// to this computer's screen (`own`, never more pixels than it has) in its shape, at no more than 60 frames, and its
/// decoder for `codec` says it takes that size at that rate (decodes); turned as `current` stands. Otherwise
/// native_size, as for receivers that do not send `output`. Without `current` there is nothing to compare: no raise.
/// The same rule as luch-win's quality::screen and the Mac's ReceiverCaps.screenSize (parity spec/screen.json).
#[cfg(test)]
pub fn screen_size(welcome: &Value, codec: &str, fps: u32, own: Option<Size>) -> Option<Size> {
    screen_size_of(&Welcome::read(welcome), codec, fps, own)
}

fn screen_size_of(w: &Welcome, codec: &str, fps: u32, own: Option<Size>) -> Option<Size> {
    let display = w.display();
    let raised = display
        .current
        .as_deref()
        .and_then(dims)
        .and_then(|current| {
            raise(
                display.output.as_deref()?,
                w.video_decoder(codec),
                current,
                fps,
                own,
            )
        });
    raised.or_else(|| native_size_of(w))
}

/// The UHD a `2160p60`/`2160p30` flag vouches for (Android asks areSizeAndRateSupported(3840, 2160, ..)).
const UHD: (u32, u32) = (3840, 2160);

/// screen_size's raise to `output`, or None.
fn raise(
    output: &str,
    decoder: Option<&VideoDecoder>,
    current: (u32, u32),
    fps: u32,
    own: Option<Size>,
) -> Option<Size> {
    if fps > 60 {
        return None;
    }
    let (cl, cs) = long_first(current);
    let (ol, os) = long_first(dims(output)?);
    // The same shape within a percent: a mode of another shape would put bars into the picture.
    let (a, b) = (u64::from(ol) * u64::from(cs), u64::from(os) * u64::from(cl));
    if a.abs_diff(b) * 100 > a {
        return None;
    }
    let bx = match own {
        Some(o) => {
            let (l, s) = long_first((o.width, o.height));
            (UHD.0.min(l), UHD.1.min(s))
        }
        None => UHD,
    };
    let (tl, ts) = fit_into((ol, os), bx);
    if tl <= cl || ts <= cs || !decodes(decoder, (tl, ts), fps) {
        return None;
    }
    let (width, height) = turned_like(current, (tl, ts));
    Some(Size { width, height })
}

/// Whether a receiver's hardware decoder (hw.video[codec]) says it takes `(long, short)` at `fps`: within its `max`
/// either way round, and above 1080p its `2160p60` (or `2160p30` up to 30 frames), at 1080p or less its `1080p60`
/// above 30 frames. A decoder that does not say is not taken to.
fn decodes(decoder: Option<&VideoDecoder>, (long, short): (u32, u32), fps: u32) -> bool {
    let Some(decoder) = decoder else {
        return false;
    };
    let fits = decoder
        .max
        .as_deref()
        .and_then(dims)
        .is_some_and(|(w, h)| w.max(h) >= long && w.min(h) >= short);
    let rate = match (u64::from(long) * u64::from(short) > 1920 * 1088, fps > 30) {
        (true, true) => decoder.p2160_60,
        (true, false) => decoder.p2160_30,
        (false, true) => decoder.p1080_60,
        (false, false) => return fits,
    };
    fits && rate == Some(true)
}

/// "WxH" or "WxH@Hz" (`x` or `X`, both sides above 0): the one reading of `current`, `output`, `modes` and a
/// decoder's `max` (luch-proto's msg::size_of, PROTOCOL.md 5 rule 1).
pub fn dims(mode: &str) -> Option<(u32, u32)> {
    luch_proto::msg::size_of(mode)
}

fn long_first((w, h): (u32, u32)) -> (u32, u32) {
    (w.max(h), w.min(h))
}

/// `(long, short)` turned the way `like` stands.
fn turned_like(like: (u32, u32), (long, short): (u32, u32)) -> (u32, u32) {
    if like.0 < like.1 {
        (short, long)
    } else {
        (long, short)
    }
}

/// `(long, short)` scaled down into `bx` (long side first) with its shape kept, never up; even sides.
fn fit_into((l, s): (u32, u32), (bl, bs): (u32, u32)) -> (u32, u32) {
    let (l64, s64, bl64, bs64) = (u64::from(l), u64::from(s), u64::from(bl), u64::from(bs));
    let (a, b) = if l <= bl && s <= bs {
        (l, s)
    } else if l64 * bs64 >= s64 * bl64 {
        (bl, (s64 * bl64 / l64.max(1)) as u32)
    } else {
        ((l64 * bs64 / s64.max(1)) as u32, bs)
    };
    (a & !1, b & !1)
}

/// "WxH@Hz" (or "WxH") as a size within what luchd takes from the network.
fn mode_size(mode: &str) -> Option<Size> {
    let (w, h) = dims(mode)?;
    Size::new(w.into(), h.into())
}

#[cfg(test)]
pub fn native_size(welcome: &Value) -> Option<Size> {
    native_size_of(&Welcome::read(welcome))
}

fn native_size_of(w: &Welcome) -> Option<Size> {
    let display = w.display();
    // Android reports the size that already includes the current rotation; physical modes do not.
    if let Some(size) = display.current.as_deref().and_then(mode_size) {
        return Some(size);
    }
    if let Some(size) = display
        .width
        .zip(display.height)
        .and_then(|(w, h)| Size::new(w.into(), h.into()))
    {
        return Some(size);
    }
    display
        .modes?
        .iter()
        .filter_map(|mode| mode_size(mode))
        .max_by_key(|s| u64::from(s.width) * u64::from(s.height))
}

type Props = HashMap<String, OwnedValue>;
type Spec = (String, String, String, String);
type Mode = (String, i32, i32, f64, f64, Vec<f64>, Props);
type Monitor = (Spec, Vec<Mode>, Props);
type Logical = (i32, i32, f64, u32, bool, Vec<Spec>, Props);
type State = (u32, Vec<Monitor>, Vec<Logical>, Props);
type Applied = (i32, i32, f64, u32, bool, Vec<(String, String, Props)>);
const NAME: &str = "org.gnome.Mutter.DisplayConfig";
const PATH: &str = "/org/gnome/Mutter/DisplayConfig";
fn flag(props: &Props, key: &str) -> bool {
    props
        .get(key)
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}
fn number(props: &Props, key: &str) -> Option<u32> {
    props.get(key).and_then(|v| u32::try_from(v).ok())
}
fn current(monitor: &Monitor) -> Option<&Mode> {
    monitor.1.iter().find(|m| flag(&m.6, "is-current"))
}
async fn state(conn: &Connection) -> Result<State, String> {
    conn.call_method(Some(NAME), PATH, Some(NAME), "GetCurrentState", &())
        .await
        .map_err(|e| format!("GNOME display layout: {e}"))?
        .body()
        .deserialize()
        .map_err(|e| e.to_string())
}

/// A logical monitor exactly as it was before the virtual one appeared.
#[derive(Clone, Debug)]
struct LogicalSnapshot {
    x: i32,
    y: i32,
    scale: f64,
    transform: u32,
    primary: bool,
    specs: Vec<Spec>,
    /// Mode id per connector at capture time, so a compositor fallback does not change the refresh rate.
    modes: Vec<(String, String)>,
    /// Logical width in the layout mode that was active then.
    width: i32,
}

fn snapshot(state: &State, logical: &Logical) -> Option<LogicalSnapshot> {
    let logical_mode = number(&state.3, "layout-mode").unwrap_or(1) == 1;
    let spec = logical.5.first()?;
    let monitor = state.1.iter().find(|m| &m.0 == spec)?;
    let mode = current(monitor)?;
    let pixels = if logical.3 % 2 == 1 { mode.2 } else { mode.1 };
    let width = if logical_mode {
        (f64::from(pixels) / logical.2).round() as i32
    } else {
        pixels
    };
    Some(LogicalSnapshot {
        x: logical.0,
        y: logical.1,
        scale: logical.2,
        transform: logical.3,
        primary: logical.4,
        specs: logical.5.clone(),
        modes: logical
            .5
            .iter()
            .filter_map(|spec| {
                let monitor = state.1.iter().find(|m| &m.0 == spec)?;
                let mode = current(monitor)?;
                Some((spec.0.clone(), mode.0.clone()))
            })
            .collect(),
        width,
    })
}

pub struct Layout {
    conn: Connection,
    before: HashSet<String>,
    /// The active layout when the session started: the compositor may reorder monitors when the virtual one appears.
    before_layout: Vec<LogicalSnapshot>,
}
impl Layout {
    pub async fn capture() -> Result<Self, String> {
        let conn = Connection::session().await.map_err(|e| e.to_string())?;
        let state = state(&conn).await?;
        let before = state.1.iter().map(|m| m.0 .0.clone()).collect();
        let before_layout = state.2.iter().filter_map(|l| snapshot(&state, l)).collect();
        Ok(Self {
            conn,
            before,
            before_layout,
        })
    }
    /// `scale`: what the virtual monitor should be drawn at (virtual_scale), when its mode takes it.
    pub async fn place_new_right(&self, size: Size, scale: f64) -> Result<String, String> {
        let mut last_error = "virtual monitor did not appear".to_string();
        // PipeWire creates/resizes the monitor asynchronously. A changed layout serial also
        // needs a fresh snapshot; never reapply an old configuration after another change.
        for _ in 0..30 {
            let state = state(&self.conn).await?;
            let new: Vec<_> = state
                .1
                .iter()
                .filter(|m| !self.before.contains(&m.0 .0) && m.0 .2 == "Virtual remote monitor")
                .collect();
            if new.len() > 1 {
                return Err("cannot identify our virtual monitor unambiguously".into());
            }
            if let Some(monitor) = new.first() {
                if current(monitor)
                    .is_some_and(|m| m.1 == size.width as i32 && m.2 == size.height as i32)
                {
                    let connector = monitor.0 .0.clone();
                    let keep =
                        with_newcomers(&state, &self.before_layout, &self.before, &connector);
                    match place_right(&state, &connector, &keep, scale) {
                        Ok(None) => return Ok(connector), // GNOME already placed it on the right.
                        Ok(Some(logical)) => {
                            let props = apply_props(&state)?;
                            match self
                                .conn
                                .call_method(
                                    Some(NAME),
                                    PATH,
                                    Some(NAME),
                                    "ApplyMonitorsConfig",
                                    &(state.0, 1u32, logical, props),
                                )
                                .await
                            {
                                Ok(_) => return Ok(connector), // temporary: do not overwrite monitors.xml
                                Err(e) => last_error = e.to_string(),
                            }
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        Err(format!("virtual display layout: {last_error}"))
    }

    /// After the portal session is closed, remove only the virtual monitor: put the physical
    /// monitors back exactly where and how they were before extend.
    pub async fn restore(&self, connector: &str) -> Result<(), String> {
        if self.before_layout.is_empty() {
            return Ok(());
        }
        // The portal session has just been closed: wait for Mutter to drop the virtual monitor.
        for _ in 0..20 {
            let state = state(&self.conn).await?;
            if !state.2.iter().any(|l| l.5.iter().any(|s| s.0 == connector)) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let state = state(&self.conn).await?;
        let keep = with_newcomers(&state, &self.before_layout, &self.before, connector);
        let applied = applied_from_snapshots(&state, &keep)?;
        if applied.is_empty() || layout_matches(&applied, &state) {
            return Ok(());
        }
        let props = apply_props(&state)?;
        self.conn
            .call_method(
                Some(NAME),
                PATH,
                Some(NAME),
                "ApplyMonitorsConfig",
                &(state.0, 1u32, applied, props),
            )
            .await
            .map_err(|e| format!("GNOME display layout: {e}"))?;
        Ok(())
    }
}

/// The captured layout plus the logical monitors that appeared since and are not `own`: the virtual monitor
/// of another receiver's session, or a display plugged in meanwhile. Applying the captured layout alone would
/// switch them off.
fn with_newcomers(
    state: &State,
    before: &[LogicalSnapshot],
    known: &HashSet<String>,
    own: &str,
) -> Vec<LogicalSnapshot> {
    let mut all = before.to_vec();
    all.extend(
        state
            .2
            .iter()
            .filter(|l| l.5.iter().all(|s| !known.contains(&s.0) && s.0 != own))
            .filter_map(|l| snapshot(state, l)),
    );
    all
}

/// The physical monitors exactly as captured, with the modes that were active then.
fn applied_from_snapshots(
    state: &State,
    before: &[LogicalSnapshot],
) -> Result<Vec<Applied>, String> {
    let mut applied = Vec::new();
    for snap in before {
        let mut monitors = Vec::new();
        for spec in &snap.specs {
            let Some(monitor) = state.1.iter().find(|m| &m.0 == spec) else {
                continue; // that monitor went away
            };
            let mode = snap
                .modes
                .iter()
                .find(|(c, _)| c == &spec.0)
                .and_then(|(_, id)| monitor.1.iter().find(|m| &m.0 == id))
                .or_else(|| current(monitor))
                .ok_or("missing active monitor mode")?;
            monitors.push((spec.0.clone(), mode.0.clone(), monitor_props(monitor)?));
        }
        if !monitors.is_empty() {
            applied.push((
                snap.x,
                snap.y,
                snap.scale,
                snap.transform,
                snap.primary,
                monitors,
            ));
        }
    }
    Ok(applied)
}

/// Whether a config would leave the current layout exactly as it is, in whatever order Mutter lists it.
fn layout_matches(applied: &[Applied], state: &State) -> bool {
    applied.len() == state.2.len()
        && applied.iter().all(|a| {
            let Some(l) = a
                .5
                .first()
                .and_then(|(conn, _, _)| state.2.iter().find(|l| l.5.iter().any(|s| &s.0 == conn)))
            else {
                return false;
            };
            a.0 == l.0
                && a.1 == l.1
                && a.2 == l.2
                && a.3 == l.3
                && a.4 == l.4
                && a.5.len() == l.5.len()
                && a.5.iter().all(|(conn, mode, _)| {
                    let Some(spec) = l.5.iter().find(|s| &s.0 == conn) else {
                        return false;
                    };
                    let Some(monitor) = state.1.iter().find(|m| &m.0 == spec) else {
                        return false;
                    };
                    current(monitor).is_some_and(|m| &m.0 == mode)
                })
        })
}

fn apply_props(state: &State) -> Result<Props, String> {
    let mut props = Props::new();
    if flag(&state.3, "supports-changing-layout-mode") {
        if let Some(mode) = number(&state.3, "layout-mode") {
            props.insert("layout-mode".into(), mode.into());
        }
    }
    let leased: Vec<_> = state
        .1
        .iter()
        .filter(|m| flag(&m.2, "is-for-lease"))
        .map(|m| m.0.clone())
        .collect();
    if !leased.is_empty() {
        props.insert(
            "monitors-for-lease".into(),
            OwnedValue::try_from(zbus::zvariant::Value::new(leased)).map_err(|e| e.to_string())?,
        );
    }
    Ok(props)
}

/// Restore the monitors exactly as they were before the virtual one appeared, then put it on the right.
fn place_right(
    state: &State,
    connector: &str,
    before: &[LogicalSnapshot],
    scale: f64,
) -> Result<Option<Vec<Applied>>, String> {
    let target = state
        .2
        .iter()
        .position(|l| l.5.iter().any(|s| s.0 == connector))
        .ok_or("virtual monitor has no logical monitor")?;
    if state.2[target].5.len() != 1 {
        return Err("virtual monitor unexpectedly belongs to a mirrored group".into());
    }
    let mut anchor = None;
    for snap in before {
        let edge = snap.x + snap.width;
        if anchor.is_none_or(|(right, _)| edge > right) {
            anchor = Some((edge, snap.y));
        }
    }
    let Some((x, y)) = anchor else {
        return Ok(None); // only display: nothing to extend
    };
    let mut applied = applied_from_snapshots(state, before)?;
    let mut monitors = Vec::new();
    // The scale asked for when its mode lists it (Mutter refuses another), else the one it has.
    let mut drawn_at = state.2[target].2;
    for spec in &state.2[target].5 {
        let monitor = state
            .1
            .iter()
            .find(|m| &m.0 == spec)
            .ok_or("missing monitor")?;
        let mode = current(monitor).ok_or("missing active monitor mode")?;
        if mode.5.iter().any(|s| (s - scale).abs() < 1e-6) {
            drawn_at = scale;
        }
        monitors.push((spec.0.clone(), mode.0.clone(), monitor_props(monitor)?));
    }
    applied.push((x, y, drawn_at, state.2[target].3, false, monitors));

    // Nothing to change: the virtual monitor is already on the right, the physical ones are in place
    // and no extra monitor was switched on.
    Ok((!layout_matches(&applied, state)).then_some(applied))
}

fn monitor_props(monitor: &Monitor) -> Result<Props, String> {
    let mut props = Props::new();
    for (source, target) in [
        ("is-underscanning", "underscanning"),
        ("color-mode", "color-mode"),
        ("rgb-range", "rgb-range"),
    ] {
        if let Some(value) = monitor.2.get(source) {
            props.insert(target.into(), value.try_clone().map_err(|e| e.to_string())?);
        }
    }
    Ok(props)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn uses_display_modes_instead_of_decoder_limit() {
        let welcome =
            json!({"max":"4096x2304", "hw":{"display":{"modes":["1920x1080@120","3840x2160@60"]}}});
        assert_eq!(
            native_size(&welcome),
            Some(Size {
                width: 3840,
                height: 2160
            })
        );
        assert_eq!(native_size(&json!({"max":"4096x2304"})), None);
    }
    #[test]
    fn browser_dimensions_preserve_orientation_and_reject_bad_sizes() {
        assert_eq!(
            native_size(&json!({"hw":{"display":{"width":1179,"height":2556}}})),
            Some(Size {
                width: 1178,
                height: 2556
            })
        );
        for modes in [
            json!(["0x0@60"]),
            json!(["999999x1080@60"]),
            json!(["garbage"]),
        ] {
            assert_eq!(
                native_size(&json!({"hw":{"display":{"modes":modes}}})),
                None
            );
        }
    }
    #[test]
    fn prefers_current_rotation_over_physical_modes() {
        let welcome = json!({"hw":{"display":{
            "modes":["1840x2800@120","2800x1840@120"],
            "current":"2800x1840@120"
        }}});
        assert_eq!(
            native_size(&welcome),
            Some(Size {
                width: 2800,
                height: 1840
            })
        );
    }
    fn monitor(name: &str, width: i32, height: i32) -> Monitor {
        let spec = (
            name.into(),
            "Vendor".into(),
            "Panel".into(),
            "serial".into(),
        );
        let mut props = Props::new();
        props.insert("is-current".into(), true.into());
        let mode = (
            format!("{width}x{height}@60"),
            width,
            height,
            60.0,
            1.0,
            vec![1.0, 1.25, 1.5],
            props,
        );
        (spec, vec![mode], Props::new())
    }
    fn snap(
        name: &str,
        x: i32,
        y: i32,
        scale: f64,
        transform: u32,
        primary: bool,
        width: i32,
    ) -> LogicalSnapshot {
        LogicalSnapshot {
            x,
            y,
            scale,
            transform,
            primary,
            specs: vec![(
                name.into(),
                "Vendor".into(),
                "Panel".into(),
                "serial".into(),
            )],
            modes: Vec::new(),
            width,
        }
    }
    #[test]
    fn a_show_takes_the_screens_shape_inside_the_receivers_and_never_more_pixels() {
        let ipad = Size {
            width: 2388,
            height: 1668,
        };
        let laptop = Size {
            width: 1920,
            height: 1200,
        };
        assert_eq!(show_size(Some(laptop), ipad), laptop, "no scaling up");
        let tv = Size {
            width: 1920,
            height: 1080,
        };
        assert_eq!(
            show_size(Some(laptop), tv),
            Size {
                width: 1728,
                height: 1080
            }
        );
        let uhd = Size {
            width: 3840,
            height: 2160,
        };
        assert_eq!(show_size(Some(uhd), tv), tv);
        assert_eq!(
            show_size(None, ipad),
            ipad,
            "a window: the receiver's screen"
        );
        let w = serde_json::json!({"hw": {"display": {"current": "2388x1668@120"},
            "video": {"video/avc": {"max": "4096x2304"}, "video/hevc": {"max": "1920x1080"}}}});
        assert_eq!(receiver_box(&w, "video/avc", 60, None), Some(ipad));
        assert_eq!(
            receiver_box(&w, "video/hevc", 60, None),
            Some(Size {
                width: 1546,
                height: 1080
            })
        );
        assert_eq!(
            receiver_box(&w, "video/av01", 60, None),
            Some(ipad),
            "no max given"
        );
    }

    #[test]
    fn kdes_biggest_screen_that_is_on() {
        let output = |name, enabled, x, (w, h): (u32, u32), scale, rotation| {
            json!({"name": name, "enabled": enabled, "pos": {"x": x, "y": 0}, "scale": scale, "rotation": rotation,
                   "currentModeId": "1", "modes": [{"id": "1", "size": {"width": w, "height": h}}]})
        };
        let said = json!({"outputs": [
            output("eDP-1", false, 0, (2880, 1800), 1.6, 1),
            output("HDMI-A-1", true, 0, (1920, 1080), 1.0, 1),
            output("DP-1", true, 1920, (3840, 2160), 2.0, 2),
        ]});
        let m = biggest_of(&kscreen_screens(&said).unwrap()).unwrap();
        // The panel that is off does not count; the biggest stands turned and scaled.
        assert_eq!(
            (
                m.screen.name.as_str(),
                m.screen.turns,
                m.screen.px.width,
                m.screen.px.height
            ),
            ("DP-1", 1, 2160, 3840)
        );
        let rect = |x, y, w, h| Rect { x, y, w, h };
        assert_eq!(m.screen.area, rect(1920.0, 0.0, 1080.0, 1920.0));
        assert_eq!(m.layout, rect(0.0, 0.0, 3000.0, 1920.0));
        // Turned and flipped (KScreen's 128) stands as high as its plain turn.
        let flipped = json!({"outputs": [output("DP-1", true, 0, (1920, 1080), 1.0, 128)]});
        let m = biggest_of(&kscreen_screens(&flipped).unwrap()).unwrap();
        assert_eq!((m.screen.turns, m.screen.px.height), (3, 1920));
        assert_eq!(
            biggest_of(&kscreen_screens(&json!({"outputs": []})).unwrap()),
            None
        );
    }

    /// Two monitors alike (the report of 29 December): the primary one is shown, whichever is listed first, and a
    /// portal's stream is known by where it starts and how big it is.
    #[test]
    fn of_two_monitors_alike_the_primary_one_is_shown() {
        let screen = |name: &str, x: f64, primary| Screen {
            name: name.into(),
            edid: None,
            turns: 0,
            primary,
            px: Size::default(),
            area: Rect {
                x,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
            },
        };
        let all = [screen("DP-1", 0.0, false), screen("DP-2", 1920.0, true)];
        let m = biggest_of(&all).unwrap();
        assert_eq!((m.screen.name.as_str(), m.layout.w), ("DP-2", 3840.0));
        let left = at_of(&all, (0, 0), (1920, 1080)).unwrap();
        assert_eq!(left.screen.name, "DP-1");
        // The whole desktop starts where the left one does, and is neither.
        assert_eq!(at_of(&all, (0, 0), (3840, 1080)), None);
    }

    /// A Horizon 20 Pro: menus at 1920x1080 on a 3840x2160 panel (PROTOCOL.md 5, `output`).
    fn horizon(video: Value) -> Value {
        json!({"hw": {"display": {"type": "tv", "current": "1920x1080@60", "output": "3840x2160@60",
            "modes": ["3840x2160@60"]}, "video": video}})
    }

    #[test]
    fn a_tv_showing_4k_gets_4k_when_its_decoder_takes_it() {
        let uhd = Size {
            width: 3840,
            height: 2160,
        };
        let fhd = Size::default();
        let both =
            horizon(json!({"video/hevc": {"max": "4096x2304", "2160p30": true, "2160p60": true}}));
        assert_eq!(screen_size(&both, "video/hevc", 60, None), Some(uhd));
        assert_eq!(receiver_box(&both, "video/hevc", 60, None), Some(uhd));
        // 4K only at 30: the picture keeps its 60 frames at the menus' size.
        let slow =
            horizon(json!({"video/hevc": {"max": "4096x2304", "2160p30": true, "2160p60": false}}));
        assert_eq!(screen_size(&slow, "video/hevc", 60, None), Some(fhd));
        assert_eq!(screen_size(&slow, "video/hevc", 30, None), Some(uhd));
        // No hardware decoder known for the codec: nothing says 4K plays.
        assert_eq!(screen_size(&both, "video/avc", 60, None), Some(fhd));
        // An older receiver: no output, its current as before.
        let old = json!({"hw": {"display": {"type": "tv", "current": "1920x1080@60", "modes": ["3840x2160@60"]},
            "video": {"video/hevc": {"max": "4096x2304", "2160p60": true}}}});
        assert_eq!(screen_size(&old, "video/hevc", 60, None), Some(fhd));
        // Another shape than current (a mode that does not match the picture): current.
        let odd = json!({"hw": {"display": {"current": "1920x1080@60", "output": "4096x2160@60"},
            "video": {"video/hevc": {"max": "4096x2304", "2160p60": true}}}});
        assert_eq!(screen_size(&odd, "video/hevc", 60, None), Some(fhd));
        // A phone held upright that draws below its panel: the panel, then on its side as before.
        let phone = json!({"hw": {"display": {"type": "phone", "current": "1008x2244@120", "output": "1344x2992@120"},
            "video": {"video/hevc": {"max": "4096x4096", "2160p60": true}}}});
        assert_eq!(
            receiver_box(&phone, "video/hevc", 60, None),
            Some(Size {
                width: 2992,
                height: 1344
            })
        );
    }

    #[test]
    fn a_phone_is_taken_to_be_on_its_side() {
        let on_its_side = Size {
            width: 2712,
            height: 1220,
        };
        let phone = json!({"hw": {"display": {"type": "phone", "current": "1220x2712@120"}}});
        assert_eq!(
            receiver_box(&phone, "video/avc", 60, None),
            Some(on_its_side)
        );
        // A screen of any other kind is taken as it says.
        let wall = json!({"hw": {"display": {"type": "tv", "current": "1080x1920@60"}}});
        assert_eq!(
            receiver_box(&wall, "video/avc", 60, None).map(|s| s.width),
            Some(1080)
        );
    }

    #[test]
    fn a_tablets_virtual_monitor_is_drawn_at_its_density() {
        let ipad = serde_json::json!({"hw": {"display": {"type": "tablet", "density": 2.0, "current": "2388x1668@120"}}});
        let phone = serde_json::json!({"hw": {"display": {"type": "phone", "density": 2.4375}}});
        let tv = serde_json::json!({"hw": {"display": {"type": "tv", "density": 2.0}}});
        assert_eq!(virtual_scale(&ipad), 2.0);
        assert_eq!(virtual_scale(&phone), 2.0);
        assert_eq!(virtual_scale(&tv), 1.0, "a TV stays at 1");
        assert_eq!(virtual_scale(&serde_json::json!({})), 1.0);
        assert_eq!(
            virtual_scale(
                &serde_json::json!({"hw": {"display": {"type": "tablet", "density": 9.0}}})
            ),
            3.0
        );

        // The iPad's 2388x1668 monitor, right of a 1920x1080 laptop: at scale 2 when its mode lists it.
        let laptop = monitor("laptop", 1920, 1080);
        let mut virtual_monitor = monitor("virtual", 2388, 1668);
        virtual_monitor.1[0].5 = vec![1.0, 2.0];
        let logical = vec![
            (0, 0, 1.0, 0, true, vec![laptop.0.clone()], Props::new()),
            (
                0,
                1080,
                1.0,
                0,
                false,
                vec![virtual_monitor.0.clone()],
                Props::new(),
            ),
        ];
        let before = vec![snap("laptop", 0, 0, 1.0, 0, true, 1920)];
        let mut state = (1, vec![laptop, virtual_monitor], logical, Props::new());
        let applied = place_right(&state, "virtual", &before, 2.0)
            .unwrap()
            .unwrap();
        assert_eq!((applied[1].0, applied[1].1, applied[1].2), (1920, 0, 2.0));
        // A mode that does not list it keeps the scale it has.
        state.1[1].1[0].5 = vec![1.0];
        let applied = place_right(&state, "virtual", &before, 2.0)
            .unwrap()
            .unwrap();
        assert_eq!(applied[1].2, 1.0);
    }

    #[test]
    fn places_virtual_right_of_scaled_rotated_displays_without_changing_them() {
        let mut main = monitor("main", 2560, 1440);
        main.2.insert("is-underscanning".into(), true.into());
        main.2.insert("color-mode".into(), 2u32.into());
        let rotated = monitor("portrait", 1920, 1080);
        let virtual_monitor = monitor("virtual", 3840, 2160);
        let logical = vec![
            (0, 0, 1.25, 0, true, vec![main.0.clone()], Props::new()),
            (
                2048,
                100,
                1.5,
                1,
                false,
                vec![rotated.0.clone()],
                Props::new(),
            ),
            (
                0,
                2000,
                1.0,
                0,
                false,
                vec![virtual_monitor.0.clone()],
                Props::new(),
            ),
        ];
        let before = vec![
            snap("main", 0, 0, 1.25, 0, true, 2048),
            snap("portrait", 2048, 100, 1.5, 1, false, 720),
        ];
        let mut state = (
            1,
            vec![main, rotated, virtual_monitor],
            logical,
            Props::new(),
        );
        let applied = place_right(&state, "virtual", &before, 1.0)
            .unwrap()
            .unwrap();
        assert_eq!((applied[2].0, applied[2].1), (2768, 100));
        assert_eq!(
            (
                applied[0].0,
                applied[0].1,
                applied[0].2,
                applied[0].3,
                applied[0].4
            ),
            (0, 0, 1.25, 0, true)
        );
        assert_eq!(
            (applied[1].0, applied[1].1, applied[1].2, applied[1].3),
            (2048, 100, 1.5, 1)
        );
        assert!(flag(&applied[0].5[0].2, "underscanning"));
        assert_eq!(number(&applied[0].5[0].2, "color-mode"), Some(2));
        for (logical, a) in state.2.iter_mut().zip(&applied) {
            logical.0 = a.0;
            logical.1 = a.1;
            logical.2 = a.2;
            logical.3 = a.3;
            logical.4 = a.4;
        }
        assert!(place_right(&state, "virtual", &before, 1.0)
            .unwrap()
            .is_none());
    }
    #[test]
    fn physical_layout_uses_pixel_width_without_dividing_by_scale() {
        let main = monitor("main", 3840, 2160);
        let target = monitor("virtual", 1920, 1080);
        let logical = vec![
            (0, 0, 2.0, 0, true, vec![main.0.clone()], Props::new()),
            (0, 2160, 1.0, 0, false, vec![target.0.clone()], Props::new()),
        ];
        let mut props = Props::new();
        props.insert("layout-mode".into(), 2u32.into());
        let state = (1, vec![main, target], logical, props);
        let before = vec![snap("main", 0, 0, 2.0, 0, true, 3840)];
        let applied = place_right(&state, "virtual", &before, 1.0)
            .unwrap()
            .unwrap();
        assert_eq!((applied[1].0, applied[1].1), (3840, 0));
    }
    #[test]
    fn does_not_enable_monitors_that_were_off() {
        let main = monitor("main", 2560, 1440);
        let off = monitor("off", 1920, 1080);
        let virtual_monitor = monitor("virtual", 1920, 1080);
        let logical = vec![
            (0, 0, 1.0, 0, true, vec![main.0.clone()], Props::new()),
            (2560, 0, 1.0, 0, false, vec![off.0.clone()], Props::new()),
            (
                4480,
                0,
                1.0,
                0,
                false,
                vec![virtual_monitor.0.clone()],
                Props::new(),
            ),
        ];
        let state = (1, vec![main, off, virtual_monitor], logical, Props::new());
        let before = vec![snap("main", 0, 0, 1.0, 0, true, 2560)];
        let applied = place_right(&state, "virtual", &before, 1.0)
            .unwrap()
            .unwrap();
        // The monitor that was off is left out and the virtual one goes right of the active display.
        assert_eq!(applied.len(), 2);
        assert_eq!((applied[1].0, applied[1].1), (2560, 0));
        assert!(applied.iter().all(|l| l.5.iter().all(|m| m.0 != "off")));
    }
    #[test]
    fn restores_monitor_order_when_mutter_reorders_them() {
        let left = monitor("left", 2560, 1440);
        let right = monitor("right", 3440, 1440);
        let virtual_monitor = monitor("virtual", 2800, 1840);
        // Mutter has swapped the physical monitors and put the virtual one after them.
        let logical = vec![
            (0, 0, 1.0, 0, true, vec![right.0.clone()], Props::new()),
            (3440, 0, 1.0, 0, false, vec![left.0.clone()], Props::new()),
            (
                6000,
                0,
                1.0,
                0,
                false,
                vec![virtual_monitor.0.clone()],
                Props::new(),
            ),
        ];
        let state = (1, vec![left, right, virtual_monitor], logical, Props::new());
        // Before extend: left was at 0, right at 2560 and primary.
        let before = vec![
            snap("left", 0, 0, 1.0, 0, false, 2560),
            snap("right", 2560, 0, 1.0, 0, true, 3440),
        ];
        let applied = place_right(&state, "virtual", &before, 1.0)
            .unwrap()
            .unwrap();
        assert_eq!((applied[0].5[0].0.as_str(), applied[0].0), ("left", 0));
        assert_eq!((applied[1].5[0].0.as_str(), applied[1].0), ("right", 2560));
        assert!(applied[1].4); // the primary flag stays on the right display
        assert_eq!((applied[2].0, applied[2].1), (6000, 0));
    }
    #[test]
    fn keeps_the_captured_refresh_rate() {
        let mut main = monitor("main", 2560, 1440);
        let mut fast = Props::new();
        fast.insert("is-current".into(), false.into());
        main.1.push((
            "2560x1440@144".into(),
            2560,
            1440,
            144.0,
            1.0,
            vec![1.0],
            fast,
        ));
        let virtual_monitor = monitor("virtual", 1920, 1080);
        let logical = vec![
            (0, 0, 1.0, 0, true, vec![main.0.clone()], Props::new()),
            (
                2560,
                0,
                1.0,
                0,
                false,
                vec![virtual_monitor.0.clone()],
                Props::new(),
            ),
        ];
        let state = (1, vec![main, virtual_monitor], logical, Props::new());
        // Before extend the display ran at 144 Hz; Mutter then fell back to the 60 Hz mode.
        let mut before = snap("main", 0, 0, 1.0, 0, true, 2560);
        before.modes = vec![("main".into(), "2560x1440@144".into())];
        let applied = place_right(&state, "virtual", &[before], 1.0)
            .unwrap()
            .unwrap();
        assert_eq!(applied[0].5[0].1, "2560x1440@144");
    }
    #[test]
    fn restores_monitors_mutter_disabled_after_the_virtual_one_left() {
        let main = monitor("main", 3440, 1440);
        let second = monitor("second", 2560, 1440);
        // Mutter dropped the virtual monitor and the second display with it.
        let logical = vec![(0, 0, 1.0, 0, true, vec![main.0.clone()], Props::new())];
        let state = (1, vec![main, second], logical, Props::new());
        let before = vec![
            snap("main", 0, 0, 1.0, 0, true, 3440),
            snap("second", 3440, 0, 1.0, 0, false, 2560),
        ];
        let applied = applied_from_snapshots(&state, &before).unwrap();
        assert_eq!(applied.len(), 2);
        assert_eq!((applied[1].0, applied[1].5[0].0.as_str()), (3440, "second"));
        assert!(!layout_matches(&applied, &state));
    }
    fn known(names: &[&str]) -> HashSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }
    #[test]
    fn stopping_one_extend_keeps_another_receivers_virtual_monitor() {
        // Session A extended to Meta-0, then session B to Meta-1; A has stopped and Meta-0 is gone.
        let main = monitor("main", 2560, 1440);
        let other = monitor("Meta-1", 1920, 1080);
        let logical = vec![
            (0, 0, 1.0, 0, true, vec![main.0.clone()], Props::new()),
            (2560, 0, 1.0, 0, false, vec![other.0.clone()], Props::new()),
        ];
        let state = (1, vec![main, other], logical, Props::new());
        let before = vec![snap("main", 0, 0, 1.0, 0, true, 2560)];
        let keep = with_newcomers(&state, &before, &known(&["main"]), "Meta-0");
        let applied = applied_from_snapshots(&state, &keep).unwrap();
        assert!(
            applied.iter().any(|l| l.0 == 2560 && l.5[0].0 == "Meta-1"),
            "{applied:?}"
        );
        assert!(layout_matches(&applied, &state), "nothing to change");
    }
    #[test]
    fn a_virtual_monitor_goes_right_of_one_that_appeared_meanwhile() {
        let main = monitor("main", 2560, 1440);
        let other = monitor("Meta-1", 1920, 1080);
        let ours = monitor("Meta-2", 1280, 720);
        let logical = vec![
            (0, 0, 1.0, 0, true, vec![main.0.clone()], Props::new()),
            (2560, 0, 1.0, 0, false, vec![other.0.clone()], Props::new()),
            (0, 1440, 1.0, 0, false, vec![ours.0.clone()], Props::new()),
        ];
        let state = (1, vec![main, other, ours], logical, Props::new());
        let before = vec![snap("main", 0, 0, 1.0, 0, true, 2560)];
        let keep = with_newcomers(&state, &before, &known(&["main"]), "Meta-2");
        let applied = place_right(&state, "Meta-2", &keep, 1.0).unwrap().unwrap();
        let at = |name: &str| {
            applied
                .iter()
                .find(|l| l.5[0].0 == name)
                .map(|l| (l.0, l.1))
        };
        assert_eq!(at("Meta-1"), Some((2560, 0)));
        assert_eq!(at("Meta-2"), Some((4480, 0)));
    }
    #[test]
    fn the_same_layout_listed_in_another_order_matches() {
        let left = monitor("left", 2560, 1440);
        let right = monitor("right", 1920, 1080);
        let logical = vec![
            (2560, 0, 1.0, 0, false, vec![right.0.clone()], Props::new()),
            (0, 0, 1.0, 0, true, vec![left.0.clone()], Props::new()),
        ];
        let state = (1, vec![left, right], logical, Props::new());
        let before = vec![
            snap("left", 0, 0, 1.0, 0, true, 2560),
            snap("right", 2560, 0, 1.0, 0, false, 1920),
        ];
        let applied = applied_from_snapshots(&state, &before).unwrap();
        assert!(layout_matches(&applied, &state));
    }

    fn sz(width: u32, height: u32) -> Size {
        Size { width, height }
    }

    /// A welcome with `current`, `output` (when given) and one HEVC decoder.
    fn tv_with(current: &str, output: Option<&str>, hevc: Value) -> Value {
        let mut display = json!({"type": "tv", "current": current});
        if let Some(o) = output {
            display["output"] = json!(o);
        }
        json!({"hw": {"display": display, "video": {"video/hevc": hevc}}})
    }

    const HEVC: &str = "video/hevc";
    const ALL: &str = r#"{"max": "4096x2304", "1080p60": true, "2160p30": true, "2160p60": true}"#;

    fn all() -> Value {
        serde_json::from_str(ALL).unwrap()
    }

    #[test]
    fn output_at_or_under_1080p_needs_1080p60_above_30_frames_and_only_max_at_30() {
        // A 720p UI on a 1080p panel: the raise is ≤ 1080p, so 1080p60 is what vouches at 60 frames.
        let with = tv_with(
            "1280x720@60",
            Some("1920x1080@60"),
            json!({"max": "1920x1080", "1080p60": true}),
        );
        assert_eq!(screen_size(&with, HEVC, 60, None), Some(sz(1920, 1080)));
        let without = tv_with(
            "1280x720@60",
            Some("1920x1080@60"),
            json!({"max": "1920x1080", "1080p60": false}),
        );
        assert_eq!(screen_size(&without, HEVC, 60, None), Some(sz(1280, 720)));
        // At 30 frames its max alone.
        assert_eq!(screen_size(&without, HEVC, 30, None), Some(sz(1920, 1080)));
        // Flags without a max: nothing says the size fits.
        let no_max = tv_with(
            "1280x720@60",
            Some("1920x1080@60"),
            json!({"1080p60": true, "2160p60": true}),
        );
        assert_eq!(screen_size(&no_max, HEVC, 30, None), Some(sz(1280, 720)));
        assert_eq!(screen_size(&no_max, HEVC, 60, None), Some(sz(1280, 720)));
    }

    #[test]
    fn a_decoders_max_is_taken_either_way_round() {
        let tv = tv_with(
            "1920x1080@60",
            Some("3840x2160@60"),
            json!({"max": "2160x4096", "2160p60": true}),
        );
        assert_eq!(screen_size(&tv, HEVC, 60, None), Some(sz(3840, 2160)));
    }

    #[test]
    fn the_shape_within_a_percent() {
        // 3840x2140 is 0.93% off 16:9 against 1920x1080: taken (fitted, even).
        let near = tv_with("1920x1080@60", Some("3840x2140@60"), all());
        assert_eq!(screen_size(&near, HEVC, 60, None), Some(sz(3840, 2140)));
        // 3840x2130 is 1.4% off: current.
        let off = tv_with("1920x1080@60", Some("3840x2130@60"), all());
        assert_eq!(screen_size(&off, HEVC, 60, None), Some(sz(1920, 1080)));
    }

    #[test]
    fn output_must_be_bigger_on_both_sides() {
        // One side bigger only (the same shape within a percent, as wide as current): current.
        let one = tv_with("1920x1080@60", Some("1920x1088@60"), all());
        assert_eq!(screen_size(&one, HEVC, 60, None), Some(sz(1920, 1080)));
        // Smaller than current (a 4K UI on a 1080p mode): current.
        let smaller = tv_with("3840x2160@60", Some("1920x1080@60"), all());
        assert_eq!(screen_size(&smaller, HEVC, 60, None), Some(sz(3840, 2160)));
    }

    #[test]
    fn thirty_and_thirty_one_frames_and_more_than_sixty() {
        let only30 = tv_with(
            "1920x1080@60",
            Some("3840x2160@60"),
            json!({"max": "4096x2304", "2160p30": true, "2160p60": false}),
        );
        assert_eq!(screen_size(&only30, HEVC, 30, None), Some(sz(3840, 2160)));
        assert_eq!(screen_size(&only30, HEVC, 31, None), Some(sz(1920, 1080)));
        // Above 60 frames no flag vouches for it.
        let tv = tv_with("1920x1080@60", Some("3840x2160@120"), all());
        assert_eq!(screen_size(&tv, HEVC, 60, None), Some(sz(3840, 2160)));
        assert_eq!(screen_size(&tv, HEVC, 61, None), Some(sz(1920, 1080)));
    }

    #[test]
    fn output_above_uhd_is_held_to_uhd_in_its_shape() {
        let big = json!({"max": "8192x8192", "2160p60": true});
        let five_k = tv_with("2560x1440@60", Some("5120x2880@60"), big.clone());
        assert_eq!(screen_size(&five_k, HEVC, 60, None), Some(sz(3840, 2160)));
        let eight_k = tv_with("1920x1080@60", Some("7680x4320@60"), big);
        assert_eq!(screen_size(&eight_k, HEVC, 60, None), Some(sz(3840, 2160)));
    }

    #[test]
    fn never_more_pixels_than_this_computers_screen() {
        let tv = tv_with("1920x1080@60", Some("3840x2160@60"), all());
        assert_eq!(
            screen_size(&tv, HEVC, 60, Some(sz(2560, 1440))),
            Some(sz(2560, 1440))
        );
        // A screen turned upright counts long side first.
        assert_eq!(
            screen_size(&tv, HEVC, 60, Some(sz(1440, 2560))),
            Some(sz(2560, 1440))
        );
        // A screen no bigger than the TV's menus: no raise.
        assert_eq!(
            screen_size(&tv, HEVC, 60, Some(sz(1920, 1200))),
            Some(sz(1920, 1080))
        );
    }

    #[test]
    fn one_way_of_reading_sizes() {
        // `X` and no `@Hz`, in current, output and max alike.
        let tv = tv_with(
            "1920X1080",
            Some("3840X2160"),
            json!({"max": "4096X2304", "2160p60": true}),
        );
        assert_eq!(screen_size(&tv, HEVC, 60, None), Some(sz(3840, 2160)));
        assert_eq!(native_size(&tv), Some(sz(1920, 1080)));
        // No current: no raise, the size the welcome otherwise gives (its biggest mode).
        let none = json!({"hw": {"display": {"output": "3840x2160@60", "modes": ["1920x1080@60"]},
            "video": {"video/hevc": all()}}});
        assert_eq!(screen_size(&none, HEVC, 60, None), Some(sz(1920, 1080)));
        let nothing =
            json!({"hw": {"display": {"output": "3840x2160@60"}, "video": {"video/hevc": all()}}});
        assert_eq!(screen_size(&nothing, HEVC, 60, None), None);
    }

    #[test]
    fn a_picture_turned_like_current() {
        // A phone held upright: output is said turned like current; the raise stays upright.
        let phone = json!({"hw": {"display": {"type": "phone", "current": "1008x2244@120",
            "output": "1344x2992@120"}, "video": {"video/hevc": {"max": "4096x4096", "2160p60": true}}}});
        assert_eq!(screen_size(&phone, HEVC, 60, None), Some(sz(1344, 2992)));
        // One whose output came on its side all the same: compared long side first, the result as current stands.
        let turned = json!({"hw": {"display": {"type": "phone", "current": "1008x2244@120",
            "output": "2992x1344@120"}, "video": {"video/hevc": {"max": "4096x4096", "2160p60": true}}}});
        assert_eq!(screen_size(&turned, HEVC, 60, None), Some(sz(1344, 2992)));
    }

    #[test]
    fn the_processors_h264_never_gets_more_than_1080p_nor_the_raise() {
        let tv = json!({"hw": {"display": {"type": "tv", "current": "1920x1080@60", "output": "3840x2160@60"},
            "video": {"video/avc": all(), "video/hevc": all()}}});
        assert_eq!(software_box(&tv), Some(sz(1920, 1080)));
        // A 4K UI too: 1080p on the processor.
        let uhd = tv_with("3840x2160@60", None, all());
        assert_eq!(software_box(&uhd), Some(sz(1920, 1080)));
        // A smaller current stays as it is: the raise is not taken there.
        let small = tv_with("1280x720@60", Some("1920x1080@60"), all());
        assert_eq!(software_box(&small), Some(sz(1280, 720)));
        // A phone on its side, held into 1920x1080 in its shape.
        let phone = json!({"hw": {"display": {"type": "phone", "current": "1080x2400@120"}}});
        assert_eq!(software_box(&phone), Some(sz(1920, 864)));
    }

    #[test]
    fn an_unknown_own_screen_is_no_reason_to_raise() {
        // A window, or a desktop that does not say its monitors (sway): nothing says this computer has 4K to show,
        // so the receiver's current, not its output.
        let tv = json!({"hw": {"display": {"type": "tv", "current": "1920x1080@60", "output": "3840x2160@60"},
            "video": {"video/hevc": all()}}});
        assert_eq!(
            rung_size(&Aim::Shown(None), &[&tv], HEVC, true, 60),
            sz(1920, 1080)
        );
        assert_eq!(
            rung_size(&Aim::Shown(Some(sz(3840, 2160))), &[&tv], HEVC, true, 60),
            sz(3840, 2160)
        );
    }

    #[test]
    fn each_rung_is_sized_for_its_own_codec() {
        // H.264 stops at 1080p while HEVC takes 4K: an HEVC rung at 4K, an H.264 rung at 1080p, the processor's
        // H.264 at 1080p.
        let tv = json!({"hw": {"display": {"type": "tv", "current": "1920x1080@60", "output": "3840x2160@60"},
            "video": {"video/hevc": all(), "video/avc": {"max": "1920x1088", "1080p60": true}}},
            "max": "1920x1088"});
        let shown = Some(sz(3840, 2160));
        let aim = Aim::Shown(shown);
        assert_eq!(rung_size(&aim, &[&tv], HEVC, true, 60), sz(3840, 2160));
        assert_eq!(
            rung_size(&aim, &[&tv], "video/avc", true, 60),
            sz(1920, 1080)
        );
        assert_eq!(
            rung_size(&aim, &[&tv], "video/avc", false, 60),
            sz(1920, 1080)
        );
        // A size the person asked for: as it is on the GPU, held to 1080p on the processor.
        let asked = Aim::Requested(sz(3840, 2160));
        assert_eq!(rung_size(&asked, &[&tv], HEVC, true, 60), sz(3840, 2160));
        assert_eq!(
            rung_size(&asked, &[&tv], "video/avc", false, 60),
            sz(1920, 1080)
        );
        // LUCH_SIZE=auto: the codec's own decoder max (hw.video[codec].max), not the welcome's (H.264's).
        let env = Aim::Env("auto".into());
        assert_eq!(rung_size(&env, &[&tv], HEVC, true, 60), sz(3840, 2160));
        assert_eq!(
            rung_size(&env, &[&tv], "video/avc", true, 60),
            sz(1920, 1088)
        );
        // On the processor that is held into 1920x1080 in its shape.
        assert_eq!(
            rung_size(&env, &[&tv], "video/avc", false, 60),
            sz(1904, 1080)
        );
    }

    #[test]
    fn a_virtual_monitor_stays_at_current() {
        let tv = horizon(json!({"video/hevc": all()}));
        assert_eq!(
            rung_size(&Aim::Virtual, &[&tv], HEVC, true, 60),
            sz(1920, 1080)
        );
    }

    #[test]
    fn a_group_takes_the_smallest_member_for_its_codec() {
        let four_k = horizon(json!({"video/hevc": all()}));
        let only_30 = horizon(json!({"video/hevc": {"max": "4096x2304", "2160p30": true}}));
        let aim = Aim::Shown(Some(sz(3840, 2160)));
        assert_eq!(rung_size(&aim, &[&four_k], HEVC, true, 60), sz(3840, 2160));
        assert_eq!(
            rung_size(&aim, &[&four_k, &only_30], HEVC, true, 60),
            sz(1920, 1080)
        );
    }
}
