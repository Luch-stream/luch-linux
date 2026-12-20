//! A photo on an AirPlay device that shows none by link (no `/photo`, or it refuses one): the photo mirrored as a
//! still picture (docs/airplay.md, "Photos").
//!
//! The original is read here (`cast::Server::read`), turned upright by its EXIF orientation and fitted into the
//! device's screen with bars (GStreamer: `decodebin`, `videoflip`, `videoscale add-borders`, as I420, at most
//! 1920x1080), and becomes an H.264 IDR picture (`Coder`): encoded by FFmpeg from memory where it can (`h264_vaapi`
//! on the GPU, the picture uploaded to a surface; else `libx264` or `libopenh264`), Main profile (openh264:
//! Constrained Baseline) at a constant quantizer of 20 for sharp text, tens to a few hundred KB at 1080p. Only where
//! no encoder opens is it made here with every macroblock `I_PCM`, the samples as they are (ITU-T H.264 7.3.5,
//! 7.4.5): exact and taken by every H.264 decoder in principle, but 384 bytes a macroblock, about 3 MB at 1080p, and
//! that is more than an Android receiver's decoder takes: its input buffer is sized for a frame's raw samples
//! (w*h*1.5, 3.11 MB at 1080p), and an I_PCM picture, the samples plus the macroblocks' headers, never fits (XGIMI's
//! `APS-VideoPlayer: doDecode: java.nio.BufferOverflowException`, a black screen, at 1080p and at 1600x900 alike,
//! 2026-12-04). A picture is encoded once, as two IDRs with different `idr_pic_id`s that take turns: it goes again
//! when the device asks for a keyframe and every 10 s, and two IDRs in a row must not share an id. The mirroring
//! session (screen.rs) carries it with heartbeats between. Turning to another photo (`media_cmd`
//! `{"do":"photo_index","index":n}`, `next`, `prev`) encodes and sends that one.

use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use super::{
    screen::{self, Frame, Options, Screen},
    session::{self, Ask as AirAsk, Fail, Link, Target},
};
use crate::tv;

/// A picture in planes: Y (`w`×`h`), then U and V (each `w/2`×`h/2`); `w` and `h` even.
#[derive(Clone, Debug, PartialEq)]
pub struct I420 {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

impl I420 {
    /// One colour all over (a test picture).
    pub fn filled(w: u32, h: u32, (y, u, v): (u8, u8, u8)) -> I420 {
        let (ys, cs) = ((w * h) as usize, (w * h / 4) as usize);
        let mut data = vec![y; ys];
        data.extend(std::iter::repeat_n(u, cs));
        data.extend(std::iter::repeat_n(v, cs));
        I420 { w, h, data }
    }

    fn at(&self, plane: usize, x: u32, y: u32) -> u8 {
        let (w, h) = (self.w, self.h);
        let (pw, ph, off) = match plane {
            0 => (w, h, 0),
            1 => (w / 2, h / 2, (w * h) as usize),
            _ => (w / 2, h / 2, (w * h + w * h / 4) as usize),
        };
        // Beyond the picture (the macroblocks' padding, cropped away): its last row or column again.
        let (x, y) = (x.min(pw - 1), y.min(ph - 1));
        self.data[off + (y * pw + x) as usize]
    }
}

// ---------- an I_PCM IDR picture ----------

struct Bits {
    out: Vec<u8>,
    acc: u8,
    n: u8,
}

impl Bits {
    fn new() -> Bits {
        Bits {
            out: Vec::new(),
            acc: 0,
            n: 0,
        }
    }

    fn bit(&mut self, b: bool) {
        self.acc = self.acc << 1 | b as u8;
        self.n += 1;
        if self.n == 8 {
            self.out.push(self.acc);
            (self.acc, self.n) = (0, 0);
        }
    }

    fn u(&mut self, v: u32, bits: u32) {
        for i in (0..bits).rev() {
            self.bit(v >> i & 1 == 1);
        }
    }

    fn ue(&mut self, v: u32) {
        let x = v as u64 + 1;
        let len = 64 - x.leading_zeros();
        self.u(0, len - 1);
        for i in (0..len).rev() {
            self.bit(x >> i & 1 == 1);
        }
    }

    fn se(&mut self, v: i32) {
        self.ue(if v > 0 {
            2 * v as u32 - 1
        } else {
            (-2 * v) as u32
        });
    }

    fn aligned(&self) -> bool {
        self.n == 0
    }

    fn align_zero(&mut self) {
        while !self.aligned() {
            self.bit(false);
        }
    }

    /// `rbsp_trailing_bits`: a one, then zeros to the byte.
    fn trailing(mut self) -> Vec<u8> {
        self.bit(true);
        self.align_zero();
        self.out
    }
}

/// A NAL unit with its start code, its payload escaped (00 00 0x becomes 00 00 03 0x).
fn nal(header: u8, rbsp: &[u8]) -> Vec<u8> {
    let mut out = vec![0, 0, 0, 1, header];
    let mut zeros = 0;
    for &b in rbsp {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
    out
}

/// One access unit (Annex B): SPS, PPS and an IDR slice of `img` all in `I_PCM` macroblocks. Constrained Baseline,
/// level 4.2 (a 1080p I_PCM picture is 25 Mbit: within its buffer); `idr_id` must differ from the previous IDR's.
pub fn pcm_idr(img: &I420, idr_id: u32) -> Vec<u8> {
    let (mbw, mbh) = (img.w.div_ceil(16), img.h.div_ceil(16));
    let mut sps = Bits::new();
    sps.u(66, 8); // profile_idc: Baseline
    sps.u(0b1100_0000, 8); // constraint_set0 and 1: Constrained Baseline
    sps.u(42, 8); // level_idc 4.2
    sps.ue(0); // seq_parameter_set_id
    sps.ue(0); // log2_max_frame_num_minus4
    sps.ue(2); // pic_order_cnt_type: output order is decoding order
    sps.ue(1); // max_num_ref_frames
    sps.bit(false); // gaps_in_frame_num_value_allowed_flag
    sps.ue(mbw - 1);
    sps.ue(mbh - 1);
    sps.bit(true); // frame_mbs_only_flag
    sps.bit(true); // direct_8x8_inference_flag
    let (cr, cb) = ((mbw * 16 - img.w) / 2, (mbh * 16 - img.h) / 2);
    sps.bit(cr > 0 || cb > 0); // frame_cropping_flag (in 2-sample units for 4:2:0)
    if cr > 0 || cb > 0 {
        sps.ue(0);
        sps.ue(cr);
        sps.ue(0);
        sps.ue(cb);
    }
    sps.bit(false); // vui_parameters_present_flag
    let mut pps = Bits::new();
    pps.ue(0); // pic_parameter_set_id
    pps.ue(0); // seq_parameter_set_id
    pps.bit(false); // entropy_coding_mode_flag: CAVLC
    pps.bit(false); // bottom_field_pic_order_in_frame_present_flag
    pps.ue(0); // num_slice_groups_minus1
    pps.ue(0); // num_ref_idx_l0_default_active_minus1
    pps.ue(0); // num_ref_idx_l1_default_active_minus1
    pps.bit(false); // weighted_pred_flag
    pps.u(0, 2); // weighted_bipred_idc
    pps.se(0); // pic_init_qp_minus26
    pps.se(0); // pic_init_qs_minus26
    pps.se(0); // chroma_qp_index_offset
    pps.bit(true); // deblocking_filter_control_present_flag
    pps.bit(false); // constrained_intra_pred_flag
    pps.bit(false); // redundant_pic_cnt_present_flag
    let mut sl = Bits::new();
    sl.ue(0); // first_mb_in_slice
    sl.ue(7); // slice_type: I, all slices of the picture
    sl.ue(0); // pic_parameter_set_id
    sl.u(0, 4); // frame_num
    sl.ue(idr_id); // idr_pic_id
    sl.bit(false); // no_output_of_prior_pics_flag
    sl.bit(false); // long_term_reference_flag
    sl.se(0); // slice_qp_delta
    sl.ue(1); // disable_deblocking_filter_idc: off
              // Sample value 0 was not allowed in I_PCM before H.264's 2005 edition: 1 is as black.
    let s = |v: u8| v.max(1);
    for my in 0..mbh {
        for mx in 0..mbw {
            sl.ue(25); // mb_type I_PCM
            sl.align_zero(); // pcm_alignment_zero_bit
            for y in 0..16 {
                for x in 0..16 {
                    sl.out.push(s(img.at(0, mx * 16 + x, my * 16 + y)));
                }
            }
            for plane in [1, 2] {
                for y in 0..8 {
                    for x in 0..8 {
                        sl.out.push(s(img.at(plane, mx * 8 + x, my * 8 + y)));
                    }
                }
            }
        }
    }
    let mut au = nal(0x67, &sps.trailing());
    au.extend(nal(0x68, &pps.trailing()));
    au.extend(nal(0x65, &sl.trailing()));
    au
}

// ---------- another idr_pic_id for an encoder's IDR ----------

/// A NAL unit's payload with emulation prevention taken out (00 00 03 becomes 00 00).
fn unescape(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut zeros = 0;
    for &x in b {
        if zeros >= 2 && x == 3 {
            zeros = 0;
            continue;
        }
        out.push(x);
        zeros = if x == 0 { zeros + 1 } else { 0 };
    }
    out
}

struct Read<'a> {
    b: &'a [u8],
    pos: usize,
}

impl Read<'_> {
    fn bit(&mut self) -> Option<u32> {
        let v = self.b.get(self.pos / 8)? >> (7 - self.pos % 8) & 1;
        self.pos += 1;
        Some(v as u32)
    }

    fn u(&mut self, n: u32) -> Option<u32> {
        (0..n).try_fold(0, |v, _| Some(v << 1 | self.bit()?))
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u64 << zeros) as u32 - 1 + self.u(zeros)?)
    }
}

/// The bits of `ue(v)` for `v`.
fn ue_len(v: u32) -> usize {
    2 * (31 - (v + 1).leading_zeros()) as usize + 1
}

/// What of an SPS a slice header needs: log2_max_frame_num, separate_colour_plane_flag, frame_mbs_only_flag. None
/// for one with scaling lists (not parsed here).
fn sps_fields(sps_rbsp: &[u8]) -> Option<(u32, bool, bool)> {
    let mut r = Read {
        b: sps_rbsp,
        pos: 8,
    };
    let profile = r.u(8)?;
    r.u(16)?;
    r.ue()?;
    let mut separate = false;
    if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile) {
        if r.ue()? == 3 {
            separate = r.bit()? == 1;
        }
        r.ue()?;
        r.ue()?;
        r.bit()?;
        if r.bit()? == 1 {
            return None;
        }
    }
    let log2_frame_num = r.ue()? + 4;
    match r.ue()? {
        0 => {
            r.ue()?;
        }
        1 => {
            r.bit()?;
            r.ue()?;
            r.ue()?;
            for _ in 0..r.ue()? {
                r.ue()?;
            }
        }
        _ => {}
    }
    r.ue()?;
    r.bit()?;
    r.ue()?;
    r.ue()?;
    Some((log2_frame_num, separate, r.bit()? == 1))
}

/// The `idr_pic_id` of `au`'s first IDR slice.
pub fn idr_pic_id(au: &[u8]) -> Option<u32> {
    let units = screen::nal_units(au);
    let sps = units.iter().find(|u| u[0] & 0x1f == 7)?;
    let fields = sps_fields(&unescape(sps))?;
    let slice = units.iter().find(|u| u[0] & 0x1f == 5)?;
    let rbsp = unescape(&slice[1..]);
    id_bits(&rbsp, fields).map(|(_, _, id)| id)
}

/// Where a slice header's `idr_pic_id` is (its first bit, the bit after it) and what it is.
fn id_bits(
    rbsp: &[u8],
    (log2_frame_num, separate, frame_mbs_only): (u32, bool, bool),
) -> Option<(usize, usize, u32)> {
    let mut r = Read { b: rbsp, pos: 0 };
    r.ue()?;
    r.ue()?;
    r.ue()?;
    if separate {
        r.u(2)?;
    }
    r.u(log2_frame_num)?;
    if !frame_mbs_only && r.bit()? == 1 {
        r.bit()?;
    }
    let at = r.pos;
    let id = r.ue()?;
    Some((at, r.pos, id))
}

/// `au` (Annex B: SPS, PPS, IDR slices) with every IDR slice's `idr_pic_id` made `id`; and the id it had. Only an id
/// whose code is as long as the old one's or a whole number of bytes longer (0 becomes 15: 1 bit, then 9) is put in,
/// so the rest of the slice keeps its place within the byte (CABAC's data is byte-aligned) and nothing else moves.
/// None when the stream is not one read here.
pub fn with_idr_pic_id(au: &[u8], id: u32) -> Option<(Vec<u8>, u32)> {
    let units = screen::nal_units(au);
    let sps = units.iter().find(|u| u[0] & 0x1f == 7)?;
    let fields = sps_fields(&unescape(sps))?;
    let mut out = Vec::with_capacity(au.len() + 8);
    let mut old = None;
    for u in units {
        if u[0] & 0x1f != 5 {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(u);
            continue;
        }
        let rbsp = unescape(&u[1..]);
        let (at, end, was) = id_bits(&rbsp, fields)?;
        if old.is_some_and(|o| o != was)
            || (ue_len(id) as isize - (end - at) as isize).rem_euclid(8) != 0
        {
            return None;
        }
        old = Some(was);
        let mut w = Bits::new();
        let mut rd = Read { b: &rbsp, pos: 0 };
        for _ in 0..at {
            w.bit(rd.bit()? == 1);
        }
        w.ue(id);
        rd.pos = end;
        while let Some(b) = rd.bit() {
            w.bit(b == 1);
        }
        // The old rbsp ended on a byte; the new one is whole bytes longer.
        if !w.aligned() {
            return None;
        }
        out.extend(nal(u[0], &w.out));
    }
    Some((out, old?))
}

/// An `idr_pic_id` other than `old` that `with_idr_pic_id` can put in its place.
fn other_idr_pic_id(old: u32) -> u32 {
    (0..)
        .find(|&v| v != old && (ue_len(v) as isize - ue_len(old) as isize).rem_euclid(8) == 0)
        .expect("there is one")
}

// ---------- an encoded IDR picture ----------

/// How a still becomes H.264.
#[derive(Clone, Debug, PartialEq)]
pub enum Coder {
    /// An FFmpeg encoder: `h264_vaapi` on a render node, or a software one (`node` None).
    Ffmpeg {
        node: Option<String>,
        codec: &'static str,
    },
    /// Every macroblock I_PCM, made here (`pcm_idr`): no encoder needed, but too large for some receivers.
    Pcm,
}

/// The constant quantizer of an encoded still: sharp text on a slide, a few hundred KB at most at 1080p.
const QP: u32 = 20;

impl Coder {
    /// The first that encodes here, tried once in this order on a small picture: `h264_vaapi` on the GPU that shows
    /// the screen (else the first render node), `libx264`, `libopenh264`, else I_PCM. `LUCH_STILLS` (one of those
    /// names, or `pcm`) asks for one. Said once in the log.
    pub fn best() -> Coder {
        static BEST: std::sync::OnceLock<Coder> = std::sync::OnceLock::new();
        BEST.get_or_init(|| {
            let only = std::env::var("LUCH_STILLS").ok().filter(|s| !s.is_empty());
            let node = crate::enc::display_render_node().unwrap_or_else(crate::mirror::render_node);
            let tries = [
                Coder::Ffmpeg {
                    node: Some(node),
                    codec: "h264_vaapi",
                },
                Coder::Ffmpeg {
                    node: None,
                    codec: "libx264",
                },
                Coder::Ffmpeg {
                    node: None,
                    codec: "libopenh264",
                },
            ];
            let test = I420::filled(64, 64, (128, 128, 128));
            let c = tries
                .into_iter()
                .filter(|c| only.as_deref().is_none_or(|o| o == c.name()))
                .find(|c| match c.pictures(&test) {
                    Ok(_) => true,
                    Err(e) => {
                        eprintln!("[luchd] stills: no {} ({e})", c.name());
                        false
                    }
                })
                .unwrap_or(Coder::Pcm);
            eprintln!("[luchd] stills: {}", c.name());
            c
        })
        .clone()
    }

    pub fn name(&self) -> &'static str {
        match self {
            Coder::Ffmpeg { codec, .. } => codec,
            Coder::Pcm => "I_PCM",
        }
    }

    /// `img` as two IDR access units (Annex B, SPS and PPS in each) with different `idr_pic_id`s: the encoder's, and
    /// the same with another id (encoders give every IDR the same id, VA-API's always 0).
    pub fn pictures(&self, img: &I420) -> Result<[Vec<u8>; 2], String> {
        self.pictures_as(img, false)
    }

    /// `pictures`, in Constrained Baseline when `baseline` (a Miracast sink that agreed on CBP; and CAVLC, so that
    /// `Skips` can follow it), else Main.
    pub fn pictures_as(&self, img: &I420, baseline: bool) -> Result<[Vec<u8>; 2], String> {
        match self {
            Coder::Pcm => Ok([pcm_idr(img, 0), pcm_idr(img, 1)]),
            Coder::Ffmpeg { node, codec } => {
                // openh264 makes Constrained Baseline only; x264's "baseline" is constrained (no FMO, ASO).
                let profile = match (*codec, baseline) {
                    ("libopenh264", _) => None,
                    ("h264_vaapi", true) => Some("constrained_baseline"),
                    (_, true) => Some("baseline"),
                    (_, false) => Some("main"),
                };
                let a = crate::enc::encode_still(
                    node.as_deref(),
                    codec,
                    (img.w, img.h),
                    &img.data,
                    QP,
                    profile,
                    1,
                )?
                .pop()
                .ok_or("no picture")?;
                let old = idr_pic_id(&a).ok_or("not an IDR read here")?;
                let b = with_idr_pic_id(&a, other_idr_pic_id(old))
                    .ok_or("not an IDR read here")?
                    .0;
                Ok([a, b])
            }
        }
    }

    /// `pictures`, falling back to I_PCM (said in the log) when the encoder fails on this one.
    fn pictures_or_pcm(&self, img: &I420) -> [Vec<u8>; 2] {
        self.pictures_or_pcm_as(img, false)
    }

    /// `pictures_as`, falling back to I_PCM (said in the log) when the encoder fails on this one.
    pub fn pictures_or_pcm_as(&self, img: &I420, baseline: bool) -> [Vec<u8>; 2] {
        self.pictures_as(img, baseline).unwrap_or_else(|e| {
            eprintln!(
                "[luchd] stills: {} failed ({e}), I_PCM for this one",
                self.name()
            );
            Coder::Pcm.pictures(img).expect("I_PCM always makes one")
        })
    }
}

// ---------- pictures that repeat the one before ----------

/// What a P slice that skips every macroblock needs of the SPS and PPS of the IDR it follows (H.264 7.3.3): a still
/// is sent as its IDR, then as such pictures at the session's rate, a few bytes each, so the sink gets a picture every
/// frame (as from a capture) and shows a turn as soon as it decodes it, without an IDR a frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Skips {
    log2_frame_num: u32,
    /// pic_order_cnt_type 0: the bits of pic_order_cnt_lsb; type 1: whether delta_pic_order_cnt[0] is sent.
    poc: Poc,
    pps_id: u32,
    bottom_field_poc: bool,
    weighted: bool,
    deblocking: bool,
    redundant: bool,
    /// The picture's macroblocks.
    mbs: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Poc {
    Lsb(u32),
    Deltas(bool),
    Frames,
}

impl Skips {
    /// The `n`th picture after the IDR (from 1): a reference P picture of skipped macroblocks only, one slice.
    pub fn picture(&self, n: u32) -> Vec<u8> {
        let mut sl = Bits::new();
        sl.ue(0); // first_mb_in_slice
        sl.ue(5); // slice_type: P, all slices of the picture
        sl.ue(self.pps_id);
        sl.u(n % (1 << self.log2_frame_num), self.log2_frame_num); // frame_num: one more for each reference
        match self.poc {
            Poc::Lsb(bits) => {
                sl.u((2 * n) % (1 << bits), bits); // pic_order_cnt_lsb: two a frame, as encoders count
                if self.bottom_field_poc {
                    sl.se(0); // delta_pic_order_cnt_bottom
                }
            }
            Poc::Deltas(sent) if sent => {
                sl.se(0);
                if self.bottom_field_poc {
                    sl.se(0);
                }
            }
            Poc::Deltas(_) | Poc::Frames => {}
        }
        if self.redundant {
            sl.ue(0); // redundant_pic_cnt
        }
        sl.bit(true); // num_ref_idx_active_override_flag: one reference, whatever the PPS says
        sl.ue(0);
        sl.bit(false); // ref_pic_list_modification_flag_l0
        if self.weighted {
            sl.ue(0); // luma_log2_weight_denom
            sl.ue(0); // chroma_log2_weight_denom
            sl.bit(false); // luma_weight_l0_flag
            sl.bit(false); // chroma_weight_l0_flag
        }
        sl.bit(false); // adaptive_ref_pic_marking_mode_flag: the sliding window
        sl.se(0); // slice_qp_delta
        if self.deblocking {
            sl.ue(1); // disable_deblocking_filter_idc: nothing changes, nothing to filter
        }
        sl.ue(self.mbs); // mb_skip_run: all of them
        nal(0x21, &sl.trailing())
    }
}

/// The bit after an rbsp's last data bit: where its rbsp_stop_one_bit is.
fn stop_bit(rbsp: &[u8]) -> Option<usize> {
    let last = rbsp.iter().rposition(|&b| b != 0)?;
    Some(last * 8 + 7 - rbsp[last].trailing_zeros() as usize)
}

/// An encoded still made ready to be followed by `Skips` pictures: its SPS given room for one reference picture
/// (an intra-only encoder says none: VA-API's max_num_ref_frames is 0 at a GOP of 1), and what the skips need. None
/// for a stream they cannot follow (CABAC, fields, slice groups, separate colour planes, scaling lists): the IDR
/// is then sent again instead.
pub fn skips(au: &[u8]) -> Option<(Vec<u8>, Skips)> {
    let units = screen::nal_units(au);
    let sps = unescape(units.iter().find(|u| u[0] & 0x1f == 7)?);
    let pps = unescape(units.iter().find(|u| u[0] & 0x1f == 8)?);
    // The SPS (7.3.2.1.1), as far as the slice header needs, and where max_num_ref_frames is.
    let mut r = Read { b: &sps, pos: 8 };
    let profile = r.u(8)?;
    r.u(16)?;
    r.ue()?;
    if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile) {
        let chroma = r.ue()?;
        if chroma != 1 {
            return None;
        }
        r.ue()?;
        r.ue()?;
        r.bit()?;
        if r.bit()? == 1 {
            return None;
        }
    }
    let log2_frame_num = r.ue()? + 4;
    let poc = match r.ue()? {
        0 => Poc::Lsb(r.ue()? + 4),
        1 => {
            let always_zero = r.bit()? == 1;
            r.ue()?;
            r.ue()?;
            for _ in 0..r.ue()? {
                r.ue()?;
            }
            Poc::Deltas(!always_zero)
        }
        _ => Poc::Frames,
    };
    let (at, refs) = (r.pos, r.ue()?);
    let end = r.pos;
    r.bit()?;
    let (w, h) = (r.ue()? + 1, r.ue()? + 1);
    if r.bit()? != 1 {
        return None; // fields
    }
    // The PPS (7.3.2.2).
    let mut p = Read { b: &pps, pos: 8 };
    let pps_id = p.ue()?;
    p.ue()?;
    if p.bit()? == 1 {
        return None; // CABAC
    }
    let bottom_field_poc = p.bit()? == 1;
    if p.ue()? != 0 {
        return None; // slice groups
    }
    p.ue()?;
    p.ue()?;
    let weighted = p.bit()? == 1;
    p.u(2)?;
    p.ue()?;
    p.ue()?;
    p.ue()?;
    let deblocking = p.bit()? == 1;
    p.bit()?;
    let redundant = p.bit()? == 1;
    let skips = Skips {
        log2_frame_num,
        poc,
        pps_id,
        bottom_field_poc,
        weighted,
        deblocking,
        redundant,
        mbs: w * h,
    };
    if refs > 0 {
        return Some((au.to_vec(), skips));
    }
    // max_num_ref_frames 0 made 1, the rest of the SPS as it was.
    let stop = stop_bit(&sps)?;
    let mut b = Bits::new();
    let mut rd = Read { b: &sps, pos: 8 };
    for _ in 8..at {
        b.bit(rd.bit()? == 1);
    }
    b.ue(1);
    rd.pos = end;
    while rd.pos < stop {
        b.bit(rd.bit()? == 1);
    }
    let fixed = b.trailing();
    let mut out = Vec::with_capacity(au.len() + 4);
    for u in units {
        out.extend_from_slice(&[0, 0, 0, 1]);
        if u[0] & 0x1f == 7 {
            out.extend_from_slice(&nal(u[0], &fixed)[4..]);
        } else {
            out.extend_from_slice(u);
        }
    }
    Some((out, skips))
}

// ---------- the photo upright and fitted ----------

/// The EXIF orientation of a JPEG (1 upright .. 8), 1 when it says none.
pub fn exif_orientation(jpeg: &[u8]) -> u8 {
    let mut i = 2;
    if !jpeg.starts_with(&[0xff, 0xd8]) {
        return 1;
    }
    while i + 4 <= jpeg.len() && jpeg[i] == 0xff {
        let marker = jpeg[i + 1];
        let len = u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]) as usize;
        if marker == 0xda || len < 2 {
            break;
        }
        let seg = &jpeg[(i + 4).min(jpeg.len())..(i + 2 + len).min(jpeg.len())];
        if marker == 0xe1 && seg.starts_with(b"Exif\0\0") {
            return tiff_orientation(&seg[6..]).unwrap_or(1);
        }
        i += 2 + len;
    }
    1
}

fn tiff_orientation(t: &[u8]) -> Option<u8> {
    let le = match t.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |o: usize| -> Option<u16> {
        let b = t.get(o..o + 2)?;
        Some(if le {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        })
    };
    let u32_at = |o: usize| -> Option<u32> {
        let b = t.get(o..o + 4)?;
        let a = [b[0], b[1], b[2], b[3]];
        Some(if le {
            u32::from_le_bytes(a)
        } else {
            u32::from_be_bytes(a)
        })
    };
    let ifd = u32_at(4)? as usize;
    for k in 0..u16_at(ifd)? as usize {
        let e = ifd + 2 + 12 * k;
        if u16_at(e)? == 0x0112 {
            return u16_at(e + 8)
                .map(|v| v as u8)
                .filter(|v| (1..=8).contains(v));
        }
    }
    None
}

/// `videoflip`'s method that makes an EXIF orientation upright.
pub fn flip_method(orientation: u8) -> &'static str {
    match orientation {
        2 => "horizontal-flip",
        3 => "rotate-180",
        4 => "vertical-flip",
        5 => "upper-left-diagonal",
        6 => "clockwise",
        7 => "upper-right-diagonal",
        8 => "counterclockwise",
        _ => "none",
    }
}

/// The GStreamer pipeline that makes `file` upright and fits it into `w`×`h` with bars, as I420.
pub fn pipeline(file: &str, orientation: u8, (w, h): (u32, u32)) -> String {
    format!(
        "filesrc location=\"{}\" ! decodebin ! videoconvert ! videoflip method={} ! videoscale add-borders=true \
         ! videoconvert ! video/x-raw,format=I420,width={w},height={h},pixel-aspect-ratio=1/1 \
         ! appsink name=s sync=false max-buffers=1",
        file.replace('"', "\\\""),
        flip_method(orientation)
    )
}

/// Decodes `bytes` (any picture GStreamer reads) upright into `size`, as I420.
pub fn decode(bytes: &[u8], size: (u32, u32)) -> Result<I420, String> {
    use gstreamer as gst;
    use gstreamer::prelude::*;
    gst::init().map_err(|e| format!("GStreamer: {e}"))?;
    for e in [
        "decodebin",
        "videoflip",
        "videoscale",
        "videoconvert",
        "appsink",
    ] {
        if gst::ElementFactory::find(e).is_none() {
            return Err(format!(
                "GStreamer's {e} is missing: install the GStreamer base and good plugins to show photos over AirPlay"
            ));
        }
    }
    let path = std::env::temp_dir().join(format!("luch-still-{}", uuid::Uuid::new_v4().simple()));
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    let out = (|| {
        let p = gst::parse::launch(&pipeline(
            &path.to_string_lossy(),
            exif_orientation(bytes),
            size,
        ))
        .map_err(|e| format!("the photo: {e}"))?
        .downcast::<gst::Pipeline>()
        .map_err(|_| "the photo: not a pipeline".to_string())?;
        let sink = p
            .by_name("s")
            .and_then(|e| e.downcast::<gstreamer_app::AppSink>().ok())
            .ok_or("the photo: no sink")?;
        p.set_state(gst::State::Playing)
            .map_err(|e| format!("the photo: {e}"))?;
        let sample = sink.try_pull_sample(gst::ClockTime::from_seconds(10));
        let _ = p.set_state(gst::State::Null);
        let sample =
            sample.ok_or("the photo could not be read (not a picture GStreamer decodes?)")?;
        let buf = sample.buffer().ok_or("the photo: no picture")?;
        let map = buf.map_readable().map_err(|e| e.to_string())?;
        let want = (size.0 * size.1 * 3 / 2) as usize;
        if map.len() < want {
            return Err(format!(
                "the photo: {} bytes for {}x{}",
                map.len(),
                size.0,
                size.1
            ));
        }
        Ok(I420 {
            w: size.0,
            h: size.1,
            data: map[..want].to_vec(),
        })
    })();
    let _ = std::fs::remove_file(&path);
    out
}

// ---------- the session ----------

/// Reads photo `n`'s bytes.
pub type Load = Arc<
    dyn Fn(usize) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send>> + Send + Sync,
>;
/// Makes a photo's bytes a picture of a size (`decode`; a test gives its own).
pub type Render = Arc<dyn Fn(Vec<u8>, (u32, u32)) -> Result<I420, String> + Send + Sync>;

/// Every how long the picture goes again (a device that lost it, a decoder that wants one now and then).
const AGAIN: Duration = Duration::from_secs(10);

/// Photo `n` fitted into `size` and encoded (`Coder::pictures`).
async fn picture(
    load: &Load,
    render: &Render,
    coder: &Coder,
    n: usize,
    size: (u32, u32),
) -> Result<[Vec<u8>; 2], String> {
    let bytes = load(n).await?;
    let (render, coder) = (render.clone(), coder.clone());
    tokio::task::spawn_blocking(move || render(bytes, size).map(|img| coder.pictures_or_pcm(&img)))
        .await
        .map_err(|e| e.to_string())?
}

/// Shows photo `index` of `count` on the device `link` is paired with, by mirroring it encoded by `coder`
/// (`Coder::best`); turns as asked. A device that ends it at once is woken by `again` and shown it once more
/// (`screen::run_waking`).
#[allow(clippy::too_many_arguments)]
pub async fn show(
    t: &Target,
    link: Link,
    count: usize,
    index: usize,
    load: Load,
    render: Render,
    coder: Coder,
    again: Option<screen::Again>,
) -> Result<(tv::Session, mpsc::UnboundedReceiver<Value>), Fail> {
    if count == 0 {
        return Err(Fail::Other("no photo".into()));
    }
    let o = Options {
        // At most 1080p: an I_PCM picture is 384 bytes a macroblock (and over some decoders' input buffer even so).
        size: Some((1920, 1080)),
        ..Default::default()
    };
    let screen = Screen::start(t, link, &o).await?;
    let size = screen.size;
    let mut index = index.min(count - 1);
    let img = picture(&load, &render, &coder, index, size)
        .await
        .map_err(Fail::Other)?;
    let (s, mut ends, states) = tv::session();
    ends.tell.with("photos", json!(count));
    ends.tell.with("photo_index", json!(index));
    ends.tell.asked();
    ends.tell.tell("playing", 0.0, None, 0.0);
    let (name, t) = (t.name.clone(), t.clone());
    tokio::spawn(async move {
        let (frames, frx) = mpsc::channel(2);
        let (asks, arx): (AirAsks, _) = mpsc::channel(4);
        let (ktx, mut keyframes) = mpsc::unbounded_channel::<()>();
        let mut run = tokio::spawn(async move {
            screen::run_waking(
                screen,
                &t,
                &o,
                again,
                frx,
                None,
                arx,
                move || {
                    let _ = ktx.send(());
                },
                session::Stats::default(),
            )
            .await
        });
        // The picture shown now, sent by a task of its own (`resend`): a turn or a stop is answered at once however
        // slowly the device takes the pictures, and asks to send it again (the device's keyframe requests, each
        // frame the full queue dropped) that come while it is being sent are one more send, not one each.
        let (shown, sending) = watch::channel(Arc::new(img));
        let sending = tokio::spawn(resend(sending, frames));
        let (reason, detail) = loop {
            tokio::select! {
                a = ends.asks.recv() => {
                    let Some((a, reply)) = a else {
                        stop(&asks).await;
                        break ("replaced", String::new());
                    };
                    let replaced = matches!(a, tv::Ask::Leave);
                    match a {
                        tv::Ask::Stop | tv::Ask::Leave => {
                            stop(&asks).await;
                            let _ = reply.send(Ok(json!({})));
                            break (if replaced { "replaced" } else { "sender" }, String::new());
                        }
                        tv::Ask::Cmd(c) => {
                            ends.tell.asked();
                            let to = match c["do"].as_str() {
                                Some("photo_index") => c["index"].as_u64().map(|n| n as usize),
                                Some("next") => Some((index + 1).min(count - 1)),
                                Some("prev") => Some(index.saturating_sub(1)),
                                Some("state") => Some(index),
                                _ => None,
                            };
                            let r = match to {
                                Some(n) if n < count => {
                                    if n != index {
                                        match picture(&load, &render, &coder, n, size).await {
                                            Ok(p) => {
                                                index = n;
                                                shown.send_replace(Arc::new(p));
                                                ends.tell.with("photo_index", json!(index));
                                                Ok(json!({}))
                                            }
                                            Err(e) => Err(e),
                                        }
                                    } else {
                                        ends.tell.with("photo_index", json!(index));
                                        Ok(json!({}))
                                    }
                                }
                                Some(n) => Err(format!("photo {n} of {count}: there is no such")),
                                None => Err("a photo takes photo_index, next and prev".into()),
                            };
                            ends.tell.tell("playing", 0.0, None, 0.0);
                            let _ = reply.send(r);
                        }
                        tv::Ask::Volume(_) => {
                            let _ = reply.send(Err("a photo has no sound".into()));
                        }
                    }
                }
                Some(()) = keyframes.recv() => {
                    while keyframes.try_recv().is_ok() {}
                    shown.send_modify(|_| {});
                }
                end = &mut run => {
                    let end = end.unwrap_or_else(|e| screen::End::new("error", &e.to_string()));
                    eprintln!("[luchd] {name}: the photo's mirroring ended ({end})");
                    let reason = match end.reason {
                        "gone" => "gone",
                        "sender" => "sender",
                        _ => "receiver",
                    };
                    break (reason, end.detail);
                }
            }
        };
        sending.abort();
        ends.tell.stopped_because(reason, &detail);
    });
    Ok((s, states))
}

/// Sends the picture `shown` holds: at once, again each time it changes or is asked for again (a send asked for while
/// one goes is the one next), and every `AGAIN` besides.
async fn resend(mut shown: watch::Receiver<Arc<[Vec<u8>; 2]>>, frames: mpsc::Sender<Frame>) {
    // Which of the picture's two IDRs goes next: they take turns, also across pictures (every pair has the same
    // two ids, the coder's, so the one after the other always differs from the one sent before).
    let mut idr = 0usize;
    shown.mark_changed();
    loop {
        tokio::select! {
            r = shown.changed() => if r.is_err() { return },
            _ = tokio::time::sleep(AGAIN) => {}
        }
        let img = shown.borrow_and_update().clone();
        idr = 1 - idr;
        let f = Frame {
            data: img[idr].clone(),
            at: Instant::now(),
        };
        if frames.send(f).await.is_err() {
            return;
        }
    }
}

type AirAsks = mpsc::Sender<(AirAsk, tokio::sync::oneshot::Sender<Result<Value, String>>)>;

/// Ends the mirroring session, waiting a little for its TEARDOWN.
async fn stop(asks: &AirAsks) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    if asks.send((AirAsk::Stop, tx)).await.is_ok() {
        let _ = tokio::time::timeout(Duration::from_secs(3), rx).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_i_pcm_picture_carries_every_sample() {
        // 40x24: three macroblocks across, two down, cropped to the picture.
        let mut img = I420::filled(40, 24, (16, 128, 128));
        for (i, b) in img.data.iter_mut().enumerate().take(40 * 24) {
            *b = (i % 200) as u8 + 20;
        }
        let au = pcm_idr(&img, 1);
        let units = screen::nal_units(&au);
        assert_eq!(
            units.iter().map(|u| u[0]).collect::<Vec<_>>(),
            [0x67, 0x68, 0x65]
        );
        let sps = units[0];
        assert_eq!(&sps[1..4], &[66, 0xc0, 42]);
        // The slice: no 00 00 0x left unescaped, and its size the samples' (384 a macroblock) plus a little.
        let slice = units[2];
        assert!(slice
            .windows(3)
            .all(|w| !(w[0] == 0 && w[1] == 0 && w[2] <= 2)));
        assert!(
            slice.len() >= 6 * 384 && slice.len() < 6 * 384 + 200,
            "{}",
            slice.len()
        );
        // The first macroblock's luma follows its header: row 0 of the picture, then row 1.
        let row0: Vec<u8> = (0..16).map(|x| img.data[x]).collect();
        let at = slice
            .windows(16)
            .position(|w| w == &row0[..])
            .expect("the first row");
        assert_eq!(&slice[at + 16..at + 32], &img.data[40..56]);
        // Its id put in again, as for an encoder's IDR: 1 becomes 2 (3 bits each), the same picture.
        assert_eq!(with_idr_pic_id(&au, 1), Some((au.clone(), 1)));
        let (two, _) = with_idr_pic_id(&au, other_idr_pic_id(1)).unwrap();
        assert_eq!(idr_pic_id(&two), Some(2));
        assert_eq!(two.len(), au.len());
        // 0 becomes 15, a byte longer.
        let zero = pcm_idr(&img, 0);
        assert_eq!(other_idr_pic_id(0), 15);
        let (fifteen, was) = with_idr_pic_id(&zero, 15).unwrap();
        assert_eq!((was, fifteen.len()), (0, zero.len() + 1));
        assert_eq!(idr_pic_id(&fifteen), Some(15));
        // Turning to another IDR changes its id, nothing else of the picture.
        assert_ne!(pcm_idr(&img, 0), au);
        assert_eq!(pcm_idr(&img, 0).len(), au.len());
        // The packer takes it as any encoder's picture: one codec packet, one IDR.
        let p = screen::Packer::new(screen::Codec::H264, (40, 24))
            .pack(&au)
            .unwrap();
        assert!(p.idr && p.config.is_some());
        if let Ok(path) = std::env::var("LUCH_DUMP_STILL") {
            // For a check by a real decoder elsewhere: ffmpeg -i <path> -f rawvideo -pix_fmt yuv420p out.yuv
            std::fs::write(&path, &au).unwrap();
            std::fs::write(format!("{path}.yuv"), &img.data).unwrap();
        }
    }

    /// A 1080p slide: white, a title and lines of large dark "text" (strokes of glyph-like widths), a gradient box.
    fn slide() -> I420 {
        let (w, h) = (1920u32, 1080u32);
        let mut img = I420::filled(w, h, (235, 128, 128));
        let mut seed = 7u32;
        let mut rnd = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % n
        };
        for (top, size) in [
            (80, 96),
            (260, 56),
            (360, 56),
            (460, 56),
            (560, 56),
            (660, 56),
        ] {
            let mut x = 120;
            while x < 1300 {
                let glyph = size * 6 / 10;
                for _ in 0..3 {
                    // A stroke: vertical or horizontal, the glyph's height or width.
                    let (sx, sy, sw, sh) = if rnd(2) == 0 {
                        (x + rnd(glyph - 8), top, 8 + size / 14, size)
                    } else {
                        (x, top + rnd(size - 8), glyph, 8 + size / 14)
                    };
                    for y in sy..(sy + sh).min(h) {
                        for xx in sx..(sx + sw).min(w) {
                            img.data[(y * w + xx) as usize] = 30;
                        }
                    }
                }
                x += glyph + 10 + if rnd(6) == 0 { size / 2 } else { 0 };
            }
        }
        for y in 300..900 {
            for x in 1400..1800 {
                img.data[(y * w + x) as usize] = (16 + (x - 1400) / 2 + (y - 300) / 10) as u8;
            }
        }
        img
    }

    #[test]
    fn a_still_is_encoded_as_one_idr_a_decoder_shows() {
        let img = slide();
        let node = crate::enc::display_render_node().unwrap_or_else(crate::mirror::render_node);
        let coders = [
            Coder::Ffmpeg {
                node: Some(node),
                codec: "h264_vaapi",
            },
            Coder::Ffmpeg {
                node: None,
                codec: "libx264",
            },
            Coder::Ffmpeg {
                node: None,
                codec: "libopenh264",
            },
            Coder::Pcm,
        ];
        let decoder = crate::enc::has_h264_decoder();
        if !decoder {
            eprintln!("no H.264 decoder in this FFmpeg: the pictures are not decoded back");
        }
        for c in coders {
            let pics = match c.pictures(&img) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("{}: skipped, it does not encode here ({e})", c.name());
                    continue;
                }
            };
            for au in &pics {
                let types: Vec<u8> = screen::nal_units(au).iter().map(|u| u[0] & 0x1f).collect();
                for t in [7, 8, 5] {
                    assert!(types.contains(&t), "{}: NAL types {types:?}", c.name());
                }
                assert!(!types.contains(&1), "{}: a non-IDR slice", c.name());
                if c != Coder::Pcm {
                    assert!(au.len() < 1_000_000, "{}: {} bytes", c.name(), au.len());
                }
                let p = screen::Packer::new(screen::Codec::H264, (img.w, img.h))
                    .pack(au)
                    .unwrap();
                assert!(p.idr && p.config.is_some(), "{}", c.name());
                if !decoder {
                    continue;
                }
                // Decoded by FFmpeg: the picture, close to the original (PSNR of the luma).
                let (w, h, y) = crate::enc::decode_luma(au).expect("decodes");
                assert_eq!((w, h), (img.w, img.h), "{}", c.name());
                let mse = y
                    .iter()
                    .zip(&img.data)
                    .map(|(a, b)| (*a as f64 - *b as f64).powi(2))
                    .sum::<f64>()
                    / y.len() as f64;
                let psnr = 10.0 * (255.0f64 * 255.0 / mse.max(1e-9)).log10();
                eprintln!("{}: {} bytes, luma PSNR {psnr:.1} dB", c.name(), au.len());
                assert!(psnr > 38.0, "{}: PSNR {psnr:.1}", c.name());
            }
            let ids: Vec<u32> = pics.iter().map(|p| idr_pic_id(p).unwrap()).collect();
            assert_ne!(ids[0], ids[1], "{}: two IDRs of their own", c.name());
            if !decoder {
                continue;
            }
            assert_eq!(
                crate::enc::decode_luma(&pics[0]).unwrap(),
                crate::enc::decode_luma(&pics[1]).unwrap(),
                "{}: the same picture",
                c.name()
            );
        }
    }

    /// A still followed by pictures that skip it: the SPS given a reference where it had none, and every picture
    /// after the IDR decoded as the IDR's (by GStreamer's decoder, where there is one), for each encoder here.
    #[test]
    fn skipped_pictures_repeat_the_still_for_every_encoder() {
        let img = slide();
        let small = I420 {
            w: 320,
            h: 180,
            data: {
                let mut d = vec![0u8; 320 * 180 * 3 / 2];
                for (i, b) in d.iter_mut().enumerate().take(320 * 180) {
                    *b = (i % 320 / 2) as u8 + 30;
                }
                for b in d.iter_mut().skip(320 * 180) {
                    *b = 128;
                }
                d
            },
        };
        let node = crate::enc::display_render_node().unwrap_or_else(crate::mirror::render_node);
        let coders = [
            Coder::Pcm,
            Coder::Ffmpeg {
                node: Some(node),
                codec: "h264_vaapi",
            },
            Coder::Ffmpeg {
                node: None,
                codec: "libx264",
            },
            Coder::Ffmpeg {
                node: None,
                codec: "libopenh264",
            },
        ];
        for c in coders {
            let pics = match c.pictures_as(if c == Coder::Pcm { &small } else { &img }, true) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("{}: skipped, it does not encode here ({e})", c.name());
                    continue;
                }
            };
            // Constrained Baseline, as the session agreed.
            let sps = screen::nal_units(&pics[0])
                .into_iter()
                .find(|u| u[0] & 0x1f == 7)
                .unwrap()
                .to_vec();
            assert_eq!(sps[1], 66, "{}: profile_idc {}", c.name(), sps[1]);
            assert!(sps[2] & 0x40 != 0, "{}: constraint_set1", c.name());
            let Some((idr, skips)) = skips(&pics[0]) else {
                panic!("{}: no skips after its IDR", c.name());
            };
            assert_eq!(idr_pic_id(&idr), idr_pic_id(&pics[0]), "{}", c.name());
            let (other, _) = super::skips(&pics[1]).unwrap();
            assert_ne!(idr_pic_id(&other), idr_pic_id(&idr), "{}", c.name());
            let mut aus = vec![idr.clone()];
            for n in 1..=40 {
                let p = skips.picture(n);
                assert!(p.len() < 32, "{}: {} bytes", c.name(), p.len());
                aus.push(p);
            }
            aus.push(other);
            aus.push(skips.picture(1));
            let Some(d) = crate::tv::wfd::fake_sink::decode_h264(&aus) else {
                eprintln!("no H.264 decoder in GStreamer here: not decoded back");
                return;
            };
            let d = d.unwrap_or_else(|e| panic!("{}: {e}", c.name()));
            assert_eq!(
                d.len(),
                aus.len(),
                "{}: {} of {} pictures",
                c.name(),
                d.len(),
                aus.len()
            );
            assert!(
                d.iter().all(|p| (p.luma - d[0].luma).abs() < 0.01),
                "{}: {:?}",
                c.name(),
                d.iter().map(|p| p.luma).collect::<Vec<_>>()
            );
            eprintln!(
                "{}: IDR {} bytes, then {} pictures of {} bytes",
                c.name(),
                idr.len(),
                40,
                skips.picture(1).len()
            );
        }
    }

    #[test]
    fn photos_are_turned_upright_by_their_exif_orientation() {
        // A JPEG's start with an APP1 Exif segment, big- and little-endian, Orientation (0x0112) = 6 and 8.
        let jpeg = |le: bool, o: u16| {
            let mut tiff = Vec::new();
            type Bytes = (fn(u16) -> [u8; 2], fn(u32) -> [u8; 4]);
            let (w16, w32): Bytes = if le {
                (u16::to_le_bytes, u32::to_le_bytes)
            } else {
                (u16::to_be_bytes, u32::to_be_bytes)
            };
            tiff.extend_from_slice(if le { b"II" } else { b"MM" });
            tiff.extend_from_slice(&w16(42));
            tiff.extend_from_slice(&w32(8));
            tiff.extend_from_slice(&w16(2));
            for (tag, v) in [(0x010f_u16, 0u16), (0x0112, o)] {
                tiff.extend_from_slice(&w16(tag));
                tiff.extend_from_slice(&w16(3));
                tiff.extend_from_slice(&w32(1));
                tiff.extend_from_slice(&w16(v));
                tiff.extend_from_slice(&[0, 0]);
            }
            tiff.extend_from_slice(&w32(0));
            let mut seg = b"Exif\0\0".to_vec();
            seg.extend(tiff);
            let mut j = vec![0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xe1];
            j.extend_from_slice(&((seg.len() + 2) as u16).to_be_bytes());
            j.extend(seg);
            j.extend_from_slice(&[0xff, 0xda, 0, 2]);
            j
        };
        assert_eq!(exif_orientation(&jpeg(false, 6)), 6);
        assert_eq!(exif_orientation(&jpeg(true, 8)), 8);
        assert_eq!(exif_orientation(&[0xff, 0xd8, 0xff, 0xda, 0, 2]), 1);
        assert_eq!(exif_orientation(b"\x89PNG"), 1);
        assert_eq!(flip_method(6), "clockwise");
        assert_eq!(flip_method(8), "counterclockwise");
        let p = pipeline("/tmp/a b.jpg", 6, (1280, 720));
        assert!(p.contains("videoflip method=clockwise"), "{p}");
        assert!(p.contains("videoscale add-borders=true"), "{p}");
        assert!(
            p.contains("width=1280,height=720,pixel-aspect-ratio=1/1"),
            "{p}"
        );
    }
}
