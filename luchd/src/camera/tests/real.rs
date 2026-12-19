//! The real nodes and the real decoder: PipeWire's daemon with a session manager, GStreamer's H.264 encoder and
//! decoder, `gst-launch-1.0` with pipewiresrc and `pw-record` as the programs that open the camera and the
//! microphone. Where any of them is missing (CI's image has none of PipeWire) the test says so and passes: run it in
//! a session that has them (docs/camera.md, "Testing").

use std::process::{Command, Stdio};
use std::time::Instant as Clock;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;

use super::*;

/// `n` access units of H.264, `width`x`height`, a white picture: each with whether it is a key frame.
fn h264(width: u32, height: u32, n: u32) -> Option<Vec<(Vec<u8>, bool)>> {
    gst::init().ok()?;
    gst::ElementFactory::find("x264enc")?;
    let pipeline = gst::parse::launch(&format!(
        "videotestsrc num-buffers={n} pattern=white ! video/x-raw,format=I420,width={width},height={height},\
         framerate=30/1 ! x264enc tune=zerolatency speed-preset=ultrafast key-int-max=15 bframes=0 ! \
         video/x-h264,stream-format=byte-stream,alignment=au ! appsink name=out sync=false"
    ))
    .ok()?
    .downcast::<gst::Pipeline>()
    .ok()?;
    let sink = pipeline
        .by_name("out")?
        .downcast::<gst_app::AppSink>()
        .ok()?;
    pipeline.set_state(gst::State::Playing).ok()?;
    let mut units = Vec::new();
    while let Ok(sample) = sink.pull_sample() {
        let buffer = sample.buffer()?;
        let key = !buffer.flags().contains(gst::BufferFlags::DELTA_UNIT);
        units.push((buffer.map_readable().ok()?.to_vec(), key));
    }
    let _ = pipeline.set_state(gst::State::Null);
    (units.len() == n as usize).then_some(units)
}

struct Collects(Mutex<Vec<(Clock, Vec<u8>)>>);

impl Picture for Collects {
    fn frame(&self, i420: Vec<u8>) {
        locked(&self.0).push((Clock::now(), i420));
    }
}

/// The luma of an I420 picture at (x, y).
fn luma(i420: &[u8], width: usize, x: usize, y: usize) -> u8 {
    i420[y * width + x]
}

#[test]
fn the_decoder_turns_and_fits_a_stream_into_the_nodes_frame_without_waiting() {
    let Some((_, name)) = decode::decoders().into_iter().find(|(m, _)| *m == AVC) else {
        eprintln!("skipped: no H.264 decoder in this GStreamer");
        return;
    };
    let Some(units) = h264(320, 240, 60) else {
        eprintln!("skipped: no x264enc in this GStreamer");
        return;
    };
    // A 320x240 picture turned a quarter is 240x320: in a 640x360 frame it is 270 wide, with borders left and right.
    let out = Arc::new(Collects(Mutex::new(Vec::new())));
    let mut dec = decode::Decoder::new(AVC, &name, 640, 360, 90, out.clone()).unwrap();
    let mut pushed = Vec::new();
    for (au, _) in &units {
        pushed.push(Clock::now());
        assert!(dec.push(au));
        std::thread::sleep(Duration::from_millis(33));
    }
    std::thread::sleep(Duration::from_millis(300));
    let frames = locked(&out.0);
    assert!(
        frames.len() >= units.len() - 2,
        "{} of {} pictures",
        frames.len(),
        units.len()
    );
    let (_, last) = frames.last().unwrap();
    assert_eq!(last.len(), 640 * 360 * 3 / 2);
    assert!(luma(last, 640, 320, 180) > 200, "white in the middle");
    assert!(luma(last, 640, 20, 180) < 40, "a border on the left");
    assert!(luma(last, 640, 620, 180) < 40, "and on the right");
    // Every unit in, its picture out: how long each took (the first ones carry the decoder's start).
    if frames.len() == units.len() {
        let mut took: Vec<f64> = frames
            .iter()
            .zip(&pushed)
            .skip(10)
            .map(|((at, _), from)| at.duration_since(*from).as_secs_f64() * 1000.0)
            .collect();
        took.sort_by(f64::total_cmp);
        eprintln!(
            "decoder {name}: a picture {:.1} ms after its access unit (median), {:.1} ms at worst",
            took[took.len() / 2],
            took[took.len() - 1]
        );
        assert!(
            took[took.len() / 2] < 50.0,
            "a frame's decoding waits for nothing: {took:?}"
        );
    }
}

fn has(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn programs_read_the_phones_camera_and_microphone_from_pipewire() {
    if !pw::available() {
        eprintln!("skipped: no libpipewire here");
        return;
    }
    let probe = pw::Named {
        name: "luch.camera.probe".into(),
        description: "probe".into(),
    };
    if let Err(e) = pw::Node::camera(&probe, 320, 240, 30, Box::new(|_| {})) {
        eprintln!("skipped: {e}");
        return;
    }
    let Some(units) = h264(320, 240, 30) else {
        eprintln!("skipped: no x264enc in this GStreamer");
        return;
    };
    if !Real.video_codecs().contains(&AVC.to_string())
        || !has("gst-launch-1.0")
        || !has("pw-record")
    {
        eprintln!("skipped: no H.264 decoder, gst-launch-1.0 or pw-record");
        return;
    }
    let timing = Timing {
        grace: Duration::from_secs(1),
        ..Timing::default()
    };
    let mut rig = Rig::with(Fake::new(), Arc::new(Real), None, timing);
    rig.manager
        .enable(PHONE, &json!({"width": 640, "height": 360}))
        .await
        .unwrap();
    let dir = std::env::temp_dir().join(format!("luch-camera-real-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    // The session manager sees the nodes a moment after they are made.
    tokio::time::sleep(Duration::from_millis(500)).await;
    rig.hears_nothing(100).await;

    // A program opens the camera: 20 pictures of it, as they are.
    let raw = dir.join("camera.i420");
    let mut reader = Command::new("gst-launch-1.0")
        .args([
            "-q",
            "pipewiresrc",
            &format!("target-object=luch.camera.{PHONE}"),
            "num-buffers=20",
            "!",
        ])
        .args([
            "video/x-raw,format=I420,width=640,height=360",
            "!",
            "filesink",
        ])
        .arg(format!("location={}", raw.display()))
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = rig.hears().await;
    assert!(start["audio"].is_null(), "only the camera is open: {start}");
    assert_eq!(start["video"]["width"], 640);
    let mut on = example("camera_state/on-front-turned");
    on["video"]["width"] = json!(320);
    on["video"]["height"] = json!(240);
    rig.says(&on);
    rig.becomes("on", None).await;
    let mut media = Media::of(&start);
    let mut pts = 0u32;
    let began = Clock::now();
    let status = loop {
        for (au, key) in &units {
            media.video(au, *key, pts);
            pts += 33_333;
            tokio::time::sleep(Duration::from_millis(33)).await;
        }
        if let Some(status) = reader.try_wait().unwrap() {
            break status;
        }
        assert!(
            began.elapsed() < Duration::from_secs(30),
            "the program got no pictures"
        );
    };
    assert!(status.success(), "gst-launch-1.0: {status}");
    let pictures = std::fs::read(&raw).unwrap();
    let size = 640 * 360 * 3 / 2;
    assert_eq!(pictures.len(), 20 * size);
    let last = &pictures[19 * size..];
    assert!(
        luma(last, 640, 320, 180) > 200,
        "the phone's white picture in the middle"
    );
    assert!(
        luma(last, 640, 20, 180) < 40,
        "turned upright, with a border beside it"
    );

    // The program left: the phone is told to stop, after the grace.
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let v = rig.hears().await;
                if v["t"] != "keyframe" {
                    break v;
                }
            }
        })
        .await
        .expect("camera_stop once the node is left"),
        json!({"t": "camera_stop"})
    );
    rig.becomes("off", Some("idle")).await;

    // A program records the microphone: only the microphone is asked for.
    let wav = dir.join("microphone.wav");
    let mut recorder = Command::new("pw-record")
        .args(["--target", &format!("luch.microphone.{PHONE}")])
        .args(["--rate", "48000", "--channels", "1", "--format", "s16"])
        .arg(&wav)
        .spawn()
        .unwrap();
    let start = rig.hears().await;
    assert!(
        start["video"].is_null(),
        "only the microphone is open: {start}"
    );
    let mut on = example("camera_state/on-microphone-only");
    on["audio"] = example("camera_state/on")["audio"].clone();
    rig.says(&on);
    rig.becomes("on", None).await;
    let mut media = Media::of(&start);
    let began = Clock::now();
    for n in 0..400u32 {
        let pcm: Vec<u8> = (0..240)
            .flat_map(|i| {
                let t = (n * 240 + i) as f64 / 48_000.0;
                (((t * 440.0 * std::f64::consts::TAU).sin() * 8000.0) as i16).to_le_bytes()
            })
            .collect();
        media.audio(&pcm, n * 5_000);
        // 5 ms a packet by the clock, whatever the sleeps add up to.
        let due = began + Duration::from_millis(5 * (n as u64 + 1));
        tokio::time::sleep(due.saturating_duration_since(Clock::now())).await;
    }
    // SAFETY: a signal to our own child.
    unsafe { libc::kill(recorder.id() as i32, libc::SIGINT) };
    let _ = recorder.wait();
    let bytes = std::fs::read(&wav).unwrap();
    let samples: Vec<i16> = bytes[bytes.len().min(44)..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b))
        .collect();
    assert!(
        samples.len() > 48_000,
        "over a second recorded: {}",
        samples.len()
    );
    let loud = samples.iter().filter(|s| s.unsigned_abs() > 4000).count();
    assert!(
        loud > samples.len() / 4,
        "the phone's tone is in the recording: {loud} of {}",
        samples.len()
    );
    let _ = std::fs::remove_dir_all(&dir);
}
