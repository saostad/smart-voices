//! Readly C ABI. The implementation files are also compiled directly by Smart Voices.
#[path = "../../src/lang.rs"]
pub mod lang;
#[path = "../../src/latin_fa.rs"]
pub mod latin_fa;
#[path = "../../src/persian.rs"]
pub mod persian;
#[path = "../../src/pocket/mod.rs"]
pub mod pocket;
#[path = "../../src/pokka.rs"]
mod pokka;
#[path = "../../src/tiny_ava.rs"]
pub mod tiny_ava;

use engine::EngineError;
use pocket::{Planner, PocketEngine, settings::PocketSettings, speech::Profile};
use std::ffi::{CStr, c_char, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tiny_ava::TinyAvaEngine;

// These are the errors referenced by the shared ONNX code. Android only gets
// the category. Do not include text, phonemes, model paths or tensors in logs.
mod engine {
    use std::{fmt, path::PathBuf};
    #[allow(dead_code)]
    #[derive(Debug)]
    pub enum EngineError {
        MissingModel(PathBuf),
        PocketLoadFailed(PathBuf, String),
        TinyAvaLoadFailed(PathBuf, String),
        PocketRuntime(String),
        PocketData(String),
        G2pLoadFailed(String),
        G2pFailed { sentence: String, message: String },
        NoAudio(String),
    }
    impl fmt::Display for EngineError {
        fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("Persian speech failed")
        }
    }
}

enum Model {
    Pokka(Box<pokka::Pokka>),
    Pocket(Box<PocketEngine>),
    Ava(Box<TinyAvaEngine>),
}

pub struct Voice {
    model: Mutex<Model>,
    planner: Option<Arc<Mutex<Planner>>>,
    tuning: PocketSettings,
}

type Callback = extern "C" fn(*const f32, c_int) -> c_int;

fn boundary(f: impl FnOnce() -> Result<c_int, c_int>) -> c_int {
    let code = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(code)) => return code,
        Ok(Err(code)) => code,
        Err(_) => -9,
    };
    eprintln!("error: Persian speech core, status={code}");
    code
}

fn code(error: EngineError) -> c_int {
    match error {
        EngineError::MissingModel(_) => -2,
        EngineError::PocketRuntime(_) => -3,
        EngineError::PocketLoadFailed(..) | EngineError::TinyAvaLoadFailed(..) => -4,
        EngineError::G2pLoadFailed(_) | EngineError::G2pFailed { .. } => -5,
        EngineError::PocketData(_) => -6,
        EngineError::NoAudio(_) => -7,
    }
}

unsafe fn string<'a>(ptr: *const c_char) -> Result<&'a str, c_int> {
    if ptr.is_null() {
        return Err(-1);
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().map_err(|_| -1)
}

#[unsafe(no_mangle)]
pub extern "C" fn dorna_abi() -> i32 {
    1
}

/// Returns the actual sample rate or a negative error. Family 1 is Pocket, 2 is Tiny Ava.
/// # Safety
/// Strings are NUL-terminated UTF-8, output is a writable pointer to an empty handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dorna_open(
    file: *const c_char,
    family: c_int,
    tuning: *const c_char,
    out: *mut *mut Voice,
) -> c_int {
    boundary(|| {
        if out.is_null() {
            return Err(-1);
        }
        let path = Path::new(unsafe { string(file)? });
        let tuning: PocketSettings =
            serde_json::from_str(unsafe { string(tuning)? }).map_err(|_| -1)?;
        tuning.validate().map_err(|_| -1)?;
        let (model, planner, rate) = match family {
            1 => {
                let engine = PocketEngine::from_file(path).map_err(code)?;
                let rate = engine.sample_rate();
                let planner = engine.planner();
                (Model::Pocket(Box::new(engine)), planner, rate)
            }
            2 => {
                let engine = TinyAvaEngine::from_file(path).map_err(code)?;
                let rate = engine.sample_rate();
                (Model::Ava(Box::new(engine)), None, rate)
            }
            3 => {
                let engine = pokka::Pokka::open(path).map_err(|_| -4)?;
                let rate = engine.rate() as i32;
                (Model::Pokka(Box::new(engine)), None, rate)
            }
            _ => return Err(-1),
        };
        unsafe {
            *out = Box::into_raw(Box::new(Voice {
                model: Mutex::new(model),
                planner,
                tuning,
            }));
        }
        Ok(rate)
    })
}

/// The synchronous callback borrows mono PCM for one call. A null pointer polls cancellation.
/// # Safety
/// Keep the handle and both UTF-8 strings alive through the call. Callback returns nonzero to stop.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dorna_speak(
    handle: *const Voice,
    text: *const c_char,
    profile: *const c_char,
    speed: f32,
    prepare: c_int,
    callback: Option<Callback>,
) -> c_int {
    boundary(|| {
        let voice = unsafe { handle.as_ref() }.ok_or(-1)?;
        let callback = callback.ok_or(-1)?;
        let text = unsafe { string(text)? };
        let profile =
            Profile::for_reader(unsafe { string(profile)? }.as_bytes().to_vec()).map_err(|_| -8)?;
        let cancelled = std::cell::Cell::new(false);
        let stopped = || {
            if !cancelled.get() {
                cancelled.set(callback(std::ptr::null(), 0) != 0);
            }
            cancelled.get()
        };
        if stopped() {
            return Ok(1);
        }
        if prepare == 1 {
            if let Some(planner) = &voice.planner {
                planner
                    .lock()
                    .map_err(|_| -9)?
                    .prepare(text, &voice.tuning, &profile, &stopped)
                    .map_err(code)?;
            }
            return Ok(i32::from(cancelled.get()));
        }
        if prepare != 0 {
            return Err(-1);
        }
        let mut emit = |piece: &[f32]| {
            if !piece.is_empty() && !cancelled.get() {
                cancelled.set(
                    callback(
                        piece.as_ptr(),
                        piece.len().try_into().expect("PCM exceeds ABI"),
                    ) != 0,
                );
            }
        };
        let result = match &mut *voice.model.lock().map_err(|_| -9)? {
            Model::Pokka(m) => {
                let result = m.speak(text, speed, &profile, &voice.tuning, &stopped, &mut emit);
                if cancelled.get() {
                    return Ok(1);
                }
                return result
                    .map(|_| 0)
                    .map_err(|e| if e == pokka::RAVI_REJECTED { -10 } else { -7 });
            }
            Model::Pocket(m) => m.synthesize_stream(
                text,
                speed,
                &voice.tuning,
                &profile,
                &stopped,
                Some(&mut emit),
            ),
            Model::Ava(m) => m.synthesize_stream(
                text,
                speed,
                &voice.tuning,
                &profile,
                &stopped,
                Some(&mut emit),
            ),
        };
        if cancelled.get() {
            return Ok(1);
        }
        result.map(|_| 0).map_err(code)
    })
}

/// # Safety
/// Pass a live handle exactly once, after synthesis and prefetch have joined.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dorna_close(handle: *mut Voice) -> c_int {
    boundary(|| {
        if handle.is_null() {
            return Err(-1);
        }
        unsafe {
            drop(Box::from_raw(handle));
        }
        Ok(0)
    })
}

/// Return the same immutable build identifier exposed by the desktop API.
#[unsafe(no_mangle)]
pub extern "C" fn dorna_revision() -> *const c_char {
    static ID: std::sync::LazyLock<std::ffi::CString> = std::sync::LazyLock::new(|| {
        std::ffi::CString::new(persian::CORE).expect("ASCII build revision")
    });
    ID.as_ptr()
}
