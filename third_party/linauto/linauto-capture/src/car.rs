//! Record of one car connection.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::format::{self, DIR_TX, KIND_BAD_FRAME, KIND_LOG, KIND_MESSAGE, KIND_META, KIND_RAW};
use crate::store;

/// Frame flag of a channel control message.
const FLAG_CONTROL: u8 = 0x04;
/// Media data and codec configuration message ids on service channels.
const MEDIA_DATA: u16 = 0x0000;
const MEDIA_CODEC_CONFIG: u16 = 0x0001;
const MEDIA_ACK: u16 = 0x8004;
/// Bytes of a media data message that are kept: id, timestamp and the
/// start of the data.
const MEDIA_KEEP: usize = 2 + 8 + 32;
/// Upper bound of the video file.
const VIDEO_MAX_BYTES: u64 = 64 << 20;
/// Upper bound of the end of the video stream held in memory.
const VIDEO_END_MAX_BYTES: u64 = 16 << 20;
const SYNC_INTERVAL_NS: u64 = 5_000_000_000;

#[derive(Debug, Clone)]
pub struct CarSettings {
    /// Seconds of the video stream sent to the car that are kept, from the
    /// start (`video.h264`) and up to the end of the connection
    /// (`video-end.h264`, from the keyframe before that span).
    pub video_seconds: u32,
    /// Size of `messages.cap` after which media data and acknowledgements
    /// are no longer recorded; at twice the size only meta records remain.
    pub max_bytes: u64,
    /// Transport bytes kept per direction from the start of the connection.
    pub raw_bytes: usize,
}

impl Default for CarSettings {
    fn default() -> Self {
        CarSettings {
            video_seconds: 10,
            max_bytes: 128 << 20,
            raw_bytes: 64 << 10,
        }
    }
}

struct Inner {
    settings: CarSettings,
    file: File,
    written: u64,
    limited: u8,
    raw_left: [usize; 2],
    video_channel: Option<u8>,
    video: Option<File>,
    video_start: Option<u64>,
    video_bytes: u64,
    video_done: bool,
    /// Units of the end of the video stream: time, keyframe or codec
    /// configuration, Annex B data. Starts with a keyframe.
    video_end: VecDeque<(u64, bool, Vec<u8>)>,
    video_end_bytes: u64,
    last_sync: u64,
}

/// The unit starts with a sequence parameter set or an IDR picture.
fn starts_keyframe(data: &[u8]) -> bool {
    let hdr = if data.starts_with(&[0, 0, 0, 1]) {
        4
    } else if data.starts_with(&[0, 0, 1]) {
        3
    } else {
        return false;
    };
    matches!(data.get(hdr).map(|b| b & 0x1f), Some(5) | Some(7))
}

impl Inner {
    fn put(&mut self, kind: u8, t: u64, parts: &[&[u8]]) {
        let rec = format::encode(kind, t, parts);
        if self.file.write_all(&rec).is_ok() {
            self.written += rec.len() as u64;
        }
    }

    fn meta(&mut self, t: u64, text: &str) {
        self.put(KIND_META, t, &[text.as_bytes()]);
    }

    /// Recording level for the current size: 0 everything, 1 without
    /// media data, 2 meta records only.
    fn level(&mut self, t: u64) -> u8 {
        let l = if self.written >= 2 * self.settings.max_bytes {
            2
        } else if self.written >= self.settings.max_bytes {
            1
        } else {
            0
        };
        if l > self.limited {
            self.limited = l;
            let what = if l == 1 {
                "media data and acknowledgements"
            } else {
                "everything but meta records"
            };
            self.meta(
                t,
                &format!(
                    "size limit reached after {} bytes: {what} no longer recorded",
                    self.written
                ),
            );
        }
        l
    }

    fn video(&mut self, t: u64, id: u16, body: &[u8]) {
        let data = match id {
            MEDIA_CODEC_CONFIG => &body[2..],
            MEDIA_DATA if body.len() >= 10 => &body[10..],
            _ => return,
        };
        let key = id == MEDIA_CODEC_CONFIG || starts_keyframe(data);
        self.keep_end(t, key, data);
        if self.video_done {
            return;
        }
        let start = *self.video_start.get_or_insert(t);
        let over_time =
            t.saturating_sub(start) > self.settings.video_seconds as u64 * 1_000_000_000;
        if over_time || self.video_bytes + data.len() as u64 > VIDEO_MAX_BYTES {
            self.video_done = true;
            self.video = None;
            let (s, b) = ((t - start) as f64 / 1e9, self.video_bytes);
            self.meta(t, &format!("video record ended after {s:.3} s, {b} bytes"));
            return;
        }
        if let Some(f) = self.video.as_mut() {
            if f.write_all(data).is_ok() {
                self.video_bytes += data.len() as u64;
            }
        }
    }

    /// Holds the end of the stream: drops the oldest keyframe interval once
    /// the next keyframe lies before the kept span or the size is over the
    /// bound.
    fn keep_end(&mut self, t: u64, key: bool, data: &[u8]) {
        if self.video_end.is_empty() && !key {
            return;
        }
        self.video_end.push_back((t, key, data.to_vec()));
        self.video_end_bytes += data.len() as u64;
        let span_start = t.saturating_sub(self.settings.video_seconds as u64 * 1_000_000_000);
        loop {
            let over = self.video_end_bytes > VIDEO_END_MAX_BYTES;
            match self
                .video_end
                .iter()
                .skip(1)
                .position(|u| u.1)
                .map(|p| p + 1)
            {
                Some(next) if over || self.video_end[next].0 <= span_start => {
                    for u in self.video_end.drain(..next) {
                        self.video_end_bytes -= u.2.len() as u64;
                    }
                }
                None if over => {
                    self.video_end.clear();
                    self.video_end_bytes = 0;
                    break;
                }
                _ => break,
            }
        }
    }
}

/// Record of one car connection: a directory `car-<time>` below the
/// recording directory. Clones share the record.
#[derive(Clone)]
pub struct CarCapture {
    dir: PathBuf,
    inner: Arc<Mutex<Inner>>,
}

impl CarCapture {
    pub fn create(root: &Path, settings: CarSettings) -> io::Result<Self> {
        store::ensure_root(root)?;
        let dir = store::new_path(root, "car", "");
        store::create_dir(&dir)?;
        let mut file = store::create_new(&dir.join("messages.cap"), 0o600)?;
        file.write_all(format::MAGIC)?;
        let raw = settings.raw_bytes;
        let mut inner = Inner {
            settings,
            file,
            written: format::MAGIC.len() as u64,
            limited: 0,
            raw_left: [raw, raw],
            video_channel: None,
            video: None,
            video_start: None,
            video_bytes: 0,
            video_done: false,
            video_end: VecDeque::new(),
            video_end_bytes: 0,
            last_sync: crate::mono_ns(),
        };
        inner.meta(crate::mono_ns(), &crate::clock_line());
        Ok(CarCapture {
            dir,
            inner: Arc::new(Mutex::new(inner)),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// A text record (connection details, results).
    pub fn meta(&self, text: &str) {
        let t = crate::mono_ns();
        self.inner.lock().unwrap().meta(t, text);
    }

    /// A log line of the process (see [`crate::logtee`]).
    pub fn log_line(&self, t: u64, text: &str) {
        // Called from the logger, possibly while this thread holds the lock.
        if let Ok(mut i) = self.inner.try_lock() {
            if i.level(t) < 2 {
                i.put(KIND_LOG, t, &[text.as_bytes()]);
            }
        }
    }

    /// Bytes as read from or written to the transport.
    pub fn raw(&self, dir: u8, data: &[u8]) {
        let t = crate::mono_ns();
        let mut i = self.inner.lock().unwrap();
        let left = &mut i.raw_left[(dir & 1) as usize];
        let n = data.len().min(*left);
        if n == 0 {
            return;
        }
        *left -= n;
        if i.level(t) == 0 {
            i.put(KIND_RAW, t, &[&[dir], &data[..n]]);
        }
    }

    /// A complete plaintext message (`body` starts with the id).
    pub fn message(&self, dir: u8, channel: u8, flags: u8, body: &[u8]) {
        let t = crate::mono_ns();
        let mut i = self.inner.lock().unwrap();
        let id = if body.len() >= 2 {
            u16::from_be_bytes([body[0], body[1]])
        } else {
            u16::MAX
        };
        let service = channel != 0 && flags & FLAG_CONTROL == 0;
        if dir == DIR_TX && service && i.video_channel == Some(channel) {
            i.video(t, id, body);
        }
        let media = service && (id == MEDIA_DATA || id == MEDIA_ACK);
        let level = i.level(t);
        if level == 2 || (level == 1 && media) {
            return;
        }
        let keep = if service && id == MEDIA_DATA {
            body.len().min(MEDIA_KEEP)
        } else {
            body.len()
        };
        i.put(
            KIND_MESSAGE,
            t,
            &[
                &[dir, channel, flags],
                &(body.len() as u32).to_le_bytes(),
                &body[..keep],
            ],
        );
    }

    /// A frame that could not be decrypted or reassembled.
    pub fn bad_frame(&self, channel: u8, flags: u8, body: &[u8], error: &str) {
        let t = crate::mono_ns();
        let mut i = self.inner.lock().unwrap();
        let e = &error.as_bytes()[..error.len().min(1024)];
        let b = &body[..body.len().min(64 << 10)];
        i.put(
            KIND_BAD_FRAME,
            t,
            &[&[channel, flags], &(e.len() as u16).to_le_bytes(), e, b],
        );
    }

    /// Records the start of the video stream sent on `channel` into
    /// `video.h264` (H.264 Annex B as sent).
    pub fn set_video_channel(&self, channel: u8) {
        let mut i = self.inner.lock().unwrap();
        if i.video_channel.is_some() {
            return;
        }
        i.video_channel = Some(channel);
        match store::create_new(&self.dir.join("video.h264"), 0o600) {
            Ok(f) => i.video = Some(f),
            Err(e) => {
                let t = crate::mono_ns();
                i.meta(t, &format!("video record not possible: {e}"));
            }
        }
    }

    /// Stores `data` as file `name` in the directory of the connection.
    pub fn save(&self, name: &str, data: &[u8]) {
        let p = self.dir.join(name);
        let r = store::create_new(&p, 0o600).and_then(|mut f| f.write_all(data));
        if let Err(e) = r {
            self.meta(&format!("{name} not written: {e}"));
        }
    }

    /// Writes the record to the storage device every few seconds.
    pub fn tick(&self) {
        let t = crate::mono_ns();
        let mut i = self.inner.lock().unwrap();
        if t.saturating_sub(i.last_sync) >= SYNC_INTERVAL_NS {
            i.last_sync = t;
            let _ = i.file.sync_data();
            if let Some(v) = i.video.as_ref() {
                let _ = v.sync_data();
            }
        }
    }

    /// Final meta record; everything goes to the storage device. When the
    /// start of the video stream did not cover the whole connection, its end
    /// goes to `video-end.h264`.
    pub fn finish(&self, text: &str) {
        let t = crate::mono_ns();
        let mut i = self.inner.lock().unwrap();
        if i.video_done && !i.video_end.is_empty() {
            let first = i.video_end.front().map(|u| u.0).unwrap_or(t);
            let since = first.saturating_sub(i.video_start.unwrap_or(first)) as f64 / 1e9;
            let bytes = i.video_end_bytes;
            let r = store::create_new(&self.dir.join("video-end.h264"), 0o600).and_then(|mut f| {
                for u in &i.video_end {
                    f.write_all(&u.2)?;
                }
                f.sync_all()
            });
            let line = match r {
                Ok(()) => format!(
                    "video end record from {since:.3} s after the start of the stream, {bytes} bytes"
                ),
                Err(e) => format!("video end record not written: {e}"),
            };
            i.meta(t, &line);
            i.video_end.clear();
        }
        i.meta(t, text);
        let _ = i.file.sync_all();
        if let Some(v) = i.video.take() {
            let _ = v.sync_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{DIR_RX, Record, read_records};

    #[test]
    fn media_cut_and_video_file() {
        let root = std::env::temp_dir().join(format!("linauto-car-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let c = CarCapture::create(
            &root,
            CarSettings {
                raw_bytes: 4,
                ..Default::default()
            },
        )
        .unwrap();
        c.raw(DIR_RX, &[1, 2, 3, 4, 5, 6]);
        c.raw(DIR_RX, &[7]);
        c.set_video_channel(3);
        c.message(DIR_TX, 3, 0x08, &[0, 1, 0, 0, 0, 1, 0x67]);
        let mut data = vec![0, 0];
        data.extend_from_slice(&42u64.to_be_bytes());
        data.extend(std::iter::repeat_n(0xaa, 100));
        c.message(DIR_TX, 3, 0x08, &data);
        c.message(DIR_RX, 0, 0x08, &[0, 6, 1, 2, 3]);
        c.finish("end");
        let (recs, err) = read_records(&std::fs::read(c.dir().join("messages.cap")).unwrap());
        assert!(err.is_none());
        let raws: Vec<_> = recs
            .iter()
            .filter_map(|r| {
                if let Record::Raw { data, .. } = r {
                    Some(data.clone())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(raws, vec![vec![1, 2, 3, 4]]);
        let msgs: Vec<_> = recs
            .iter()
            .filter_map(|r| {
                if let Record::Message { len, body, .. } = r {
                    Some((*len, body.len()))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(msgs, vec![(7, 7), (110, MEDIA_KEEP), (5, 5)]);
        let v = std::fs::read(c.dir().join("video.h264")).unwrap();
        assert_eq!(v.len(), 5 + 100);
        assert!(!c.dir().join("video-end.h264").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn end_of_the_video_stream() {
        let root =
            std::env::temp_dir().join(format!("linauto-car-end-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let c = CarCapture::create(
            &root,
            CarSettings {
                video_seconds: 1,
                ..Default::default()
            },
        )
        .unwrap();
        c.set_video_channel(3);
        let unit = |c: &CarCapture, nal: u8, fill: u8| {
            let mut b = vec![0, 0];
            b.extend_from_slice(&0u64.to_be_bytes());
            b.extend_from_slice(&[0, 0, 0, 1, nal, fill]);
            c.message(DIR_TX, 3, 0x08, &b);
        };
        {
            // Units at given times (milliseconds), the start record over.
            let mut i = c.inner.lock().unwrap();
            i.video_start = Some(0);
            i.video_done = true;
            for (t, nal, fill) in [
                (0u64, 0x67, 1u8),
                (500, 0x41, 2),
                (1_200, 0x67, 3),
                (1_700, 0x41, 4),
                (2_100, 0x41, 5),
                (2_500, 0x41, 6),
            ] {
                let mut d = vec![0, 0, 0, 1, nal, fill];
                if nal == 0x67 {
                    d.extend_from_slice(&[0, 0, 0, 1, 0x65, fill]);
                }
                let key = starts_keyframe(&d);
                i.keep_end(t * 1_000_000, key, &d);
            }
        }
        unit(&c, 0x41, 7);
        c.finish("end");
        let v = std::fs::read(c.dir().join("video-end.h264")).unwrap();
        // The unit at 1.2 s is the last keyframe before the kept second.
        assert_eq!(&v[..6], &[0, 0, 0, 1, 0x67, 3]);
        assert_eq!(v.len(), 12 + 6 * 4);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
