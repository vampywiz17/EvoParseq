//! Explicit video-reference-tests feature only. No account, host or network.
use crate::{
    video_android::{Choices, NativeWindow, Pipeline as Video},
    video_clips::{Clip, CLIPS},
    video_stream::Inspector,
};
use jni::{
    objects::{JIntArray, JObject, JString},
    sys::{jint, jstring},
    JNIEnv,
};
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
const TIMEOUT: Duration = Duration::from_secs(10);
struct Run {
    video: Arc<Video>,
    clip: Clip,
    inspector: Inspector,
    next: usize,
    pending: Option<(usize, Instant)>,
}
static RUN: Mutex<Option<Run>> = Mutex::new(None);
fn reply(env: &mut JNIEnv<'_>, value: Value) -> jstring {
    env.new_string(value.to_string())
        .map_or(std::ptr::null_mut(), |s| s.into_raw())
}
fn choices(env: &mut JNIEnv<'_>, text: JString<'_>) -> anyhow::Result<Choices> {
    Ok(serde_json::from_str(&String::from(env.get_string(&text)?))?)
}
fn clip(index: jint) -> anyhow::Result<Clip> {
    CLIPS
        .get(usize::try_from(index)?)
        .copied()
        .ok_or_else(|| anyhow::anyhow!("Unknown fixture"))
}
fn unsupported(clip: Clip, choices: &Choices) -> Option<&'static str> {
    if clip.full_chroma {
        Some("Android TV adapter does not expose HEVC 4:4:4")
    } else if choices.hevc.is_none() {
        Some("No selected HEVC decoder")
    } else if clip.ten_bit && !choices.main10 {
        Some("Selected decoder does not advertise Main10")
    } else {
        None
    }
}
#[no_mangle]
pub extern "system" fn Java_app_evoparseq_tv_VideoReferenceNative_describe(
    mut env: JNIEnv,
    _object: JObject,
    index: jint,
    text: JString,
) -> jstring {
    let result = (|| -> anyhow::Result<Value> {
        let clip = clip(index)?;
        let selected = choices(&mut env, text)?;
        Ok(
            json!({"name":clip.name,"width":clip.width,"height":clip.height,"frames":3,
            "source_depth":if clip.ten_bit{10}else{8},"capture_bits":8,"ten_bit_precision_verified":false,
            "timeout_ms":TIMEOUT.as_millis(),"unsupported":unsupported(clip,&selected)}),
        )
    })();
    reply(
        &mut env,
        result.unwrap_or_else(|e| json!({"error":e.to_string()})),
    )
}
#[no_mangle]
pub extern "system" fn Java_app_evoparseq_tv_VideoReferenceNative_start(
    mut env: JNIEnv,
    _object: JObject,
    index: jint,
    surface: JObject,
    text: JString,
) -> jstring {
    let result = (|| -> anyhow::Result<Value> {
        let clip = clip(index)?;
        let choices = choices(&mut env, text)?;
        anyhow::ensure!(
            unsupported(clip, &choices).is_none(),
            "Unsupported reference profile"
        );
        let mut state = RUN.lock().unwrap_or_else(|e| e.into_inner());
        anyhow::ensure!(state.is_none(), "Reference already running");
        // Same NDK Surface acquisition and production asynchronous decoder as live playback.
        let raw = unsafe {
            ndk_sys::ANativeWindow_fromSurface(env.get_raw().cast(), surface.as_raw().cast())
        };
        anyhow::ensure!(!raw.is_null(), "Reference Surface unavailable");
        let video = Video::start(NativeWindow(raw), choices)?;
        let mut inspector = Inspector::default();
        inspector.enable_hevc(true);
        *state = Some(Run {
            video,
            clip,
            inspector,
            next: 0,
            pending: None,
        });
        Ok(json!({"started":true}))
    })();
    reply(
        &mut env,
        result.unwrap_or_else(|e| json!({"error":e.to_string()})),
    )
}
#[no_mangle]
pub extern "system" fn Java_app_evoparseq_tv_VideoReferenceNative_submit(
    mut env: JNIEnv,
    _object: JObject,
    frame: jint,
) -> jstring {
    let result = (|| -> anyhow::Result<Value> {
        let mut state = RUN.lock().unwrap_or_else(|e| e.into_inner());
        let run = state
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("No fixture"))?;
        let frame = usize::try_from(frame)?;
        anyhow::ensure!(
            run.pending.is_none() && frame == run.next,
            "Frame order mismatch"
        );
        let unit = *run
            .clip
            .units()
            .map_err(anyhow::Error::msg)?
            .get(frame)
            .ok_or_else(|| anyhow::anyhow!("Invalid frame"))?;
        let info = run
            .inspector
            .receive(unit)
            .ok_or_else(|| anyhow::anyhow!("Fixture metadata rejected"))?;
        anyhow::ensure!(
            run.video.submit(unit, info),
            "Production decoder rejected fixture"
        );
        run.next += 1;
        if frame == 2 {
            run.pending = Some((frame, Instant::now()));
            run.video.reference_eos();
        }
        Ok(json!({"submitted":frame,"capture":frame==2}))
    })();
    reply(
        &mut env,
        result.unwrap_or_else(|e| json!({"error":e.to_string()})),
    )
}
#[no_mangle]
pub extern "system" fn Java_app_evoparseq_tv_VideoReferenceNative_poll(
    mut env: JNIEnv,
    _object: JObject,
) -> jstring {
    let result = (|| -> anyhow::Result<Value> {
        let state = RUN.lock().unwrap_or_else(|e| e.into_inner());
        let run = state
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("No fixture"))?;
        let (frame, started) = run
            .pending
            .ok_or_else(|| anyhow::anyhow!("No pending frame"))?;
        let snapshot = run.video.snapshot();
        anyhow::ensure!(snapshot.error.is_none(), "Decoder: {:?}", snapshot.error);
        anyhow::ensure!(
            started.elapsed() < TIMEOUT,
            "Timed out waiting for actual decoded pixels"
        );
        Ok(
            json!({"ready":snapshot.submitted + snapshot.skipped > frame as u64,"decoder":snapshot.decoder,"remaining_ms":TIMEOUT.saturating_sub(started.elapsed()).as_millis()}),
        )
    })();
    reply(
        &mut env,
        result.unwrap_or_else(|e| json!({"error":e.to_string()})),
    )
}
#[no_mangle]
pub extern "system" fn Java_app_evoparseq_tv_VideoReferenceNative_check(
    mut env: JNIEnv,
    _object: JObject,
    pixels: JIntArray,
) -> jstring {
    let result = (|| -> anyhow::Result<Value> {
        let mut state = RUN.lock().unwrap_or_else(|e| e.into_inner());
        let run = state
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("No fixture"))?;
        let (frame, started) = run
            .pending
            .ok_or_else(|| anyhow::anyhow!("No pending frame"))?;
        anyhow::ensure!(
            started.elapsed() < TIMEOUT,
            "Pixel reference deadline exceeded"
        );
        let count = (run.clip.width * run.clip.height) as usize;
        anyhow::ensure!(
            env.get_array_length(&pixels)? as usize == count,
            "Capture geometry mismatch"
        );
        let mut argb = vec![0; count];
        env.get_int_array_region(&pixels, 0, &mut argb)?;
        let report = run
            .clip
            .check(frame, |x, y| {
                let p = *argb.get(y * run.clip.width as usize + x)? as u32;
                Some([(p >> 16) as u8, (p >> 8) as u8, p as u8, (p >> 24) as u8])
            })
            .map_err(anyhow::Error::msg)?;
        let matched = report.mismatches == 0;
        if matched {
            run.pending = None;
        }
        Ok(
            json!({"matched":matched,"sampled_pixels":report.pixels,"mismatches":report.mismatches,"max_error":report.max_error,
            "capture_bits":8,"ten_bit_precision_verified":false}),
        )
    })();
    reply(
        &mut env,
        result.unwrap_or_else(|e| json!({"error":e.to_string()})),
    )
}
#[no_mangle]
pub extern "system" fn Java_app_evoparseq_tv_VideoReferenceNative_stop(
    mut env: JNIEnv,
    _object: JObject,
) -> jstring {
    if let Some(run) = RUN.lock().unwrap_or_else(|e| e.into_inner()).take() {
        run.video.stop();
    }
    let start = Instant::now();
    while !crate::video_android::reference_codec::idle() && start.elapsed() < TIMEOUT {
        std::thread::sleep(Duration::from_millis(10));
    }
    reply(
        &mut env,
        if crate::video_android::reference_codec::idle() {
            json!({"stopped":true})
        } else {
            json!({"error":"Decoder did not retire"})
        },
    )
}
