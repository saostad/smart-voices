//! Optional, device-free Persian auditions. Local models never enter the
//! playback settings, download catalog, or HTTP voice list.
use crate::engine::PersianVoice;
use crate::export::{self, Format};
use crate::models::{self, ModelId};
use crate::player::{Synth, SynthesizedAudio};
use crate::pocket::{PocketEngine, speech::Profile};
use crate::pronounce::Pronunciations;
use crate::settings::Settings;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone)]
enum Source {
    Installed(PersianVoice),
    Local(PathBuf),
}

#[derive(Clone)]
pub(crate) struct Voice {
    pub label: String,
    source: Source,
}

const READ_ERROR: &str = "Can't read pocket-previews. Check the model folder permissions.";

pub(crate) fn voices(root: &Path) -> Result<Vec<Voice>, String> {
    let dir = root.join("pocket-previews");
    if !dir.try_exists().map_err(|_| READ_ERROR)? {
        return Ok(Vec::new());
    }
    if !dir.symlink_metadata().map_err(|_| READ_ERROR)?.is_dir() {
        return Err("Use a regular directory for pocket-previews.".into());
    }
    let mut local = Vec::new();
    for entry in fs::read_dir(dir).map_err(|_| READ_ERROR)? {
        let entry = entry.map_err(|_| READ_ERROR)?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "onnx")
            && entry.file_type().map_err(|_| READ_ERROR)?.is_file()
        {
            let label = path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
                .ok_or("Rename the local ONNX file using a readable voice name.")?;
            local.push(Voice {
                label: label.to_owned(),
                source: Source::Local(path),
            });
        }
    }
    if local.is_empty() {
        return Ok(local);
    }
    local.sort_by(|a, b| a.label.cmp(&b.label));
    let builtins = [PersianVoice::PocketV2, PersianVoice::TinyAva]
        .into_iter()
        .filter(|&v| models::is_installed(root, ModelId::Persian(v)))
        .map(|v| Voice {
            label: v.short_label().to_owned(),
            source: Source::Installed(v),
        });
    Ok(builtins.chain(local).collect())
}

// Keep the active pronunciations and cadence. Stock PCM inserts would
// briefly switch speakers, even for a single word.
fn preview_profile(current: &Profile) -> Result<Profile, String> {
    let message = "Check the Persian speech profile and try again.";
    let mut data: serde_json::Value = serde_json::from_slice(&current.raw).map_err(|_| message)?;
    data["pocket24k"] = serde_json::json!({});
    Profile::parse(serde_json::to_vec(&data).map_err(|_| message)?).map_err(|_| message.into())
}

struct LocalEngine(PocketEngine, Profile);

impl Synth for LocalEngine {
    fn synthesize(
        &mut self,
        text: &str,
        _voice: &str,
        speed: f32,
    ) -> Result<SynthesizedAudio, String> {
        let samples = self
            .0
            .synthesize_stream(
                text,
                speed,
                &crate::pocket::settings::current_settings(),
                &self.1,
                &|| false,
                None,
            )
            .map_err(|_| "Couldn't synthesize with the local voice.")?;
        let sample_rate = self
            .0
            .sample_rate()
            .try_into()
            .map_err(|_| "Invalid voice sample rate.")?;
        Ok(SynthesizedAudio {
            samples,
            sample_rate,
        })
    }
}

impl Voice {
    fn load(&self, root: &Path) -> Result<Box<dyn Synth>, String> {
        match &self.source {
            Source::Installed(voice) => crate::player::load_persian_engine(root, *voice)
                .map_err(|_| format!("Couldn't load {}. Check installed models.", self.label)),
            Source::Local(path) => {
                let error = || format!("Check the local Pocket model for {}.", self.label);
                if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                    return Err(error());
                }
                let engine = PocketEngine::from_file(path).map_err(|_| error())?;
                let profile = preview_profile(&crate::pocket::speech_updates::current())?;
                Ok(Box::new(LocalEngine(engine, profile)))
            }
        }
    }
}

fn prepare(text: &str, dict: &Pronunciations) -> Result<Vec<crate::chunk::SpeechChunk>, String> {
    let chunks = crate::pipeline::prepare(text, &Default::default(), dict);
    if chunks.is_empty()
        || chunks
            .iter()
            .any(|c| crate::lang::chunk_language(&c.text) != crate::lang::Lang::Persian)
    {
        return Err("Copy Persian text before comparing voices.".into());
    }
    Ok(chunks)
}

pub(crate) fn save(
    root: &Path,
    voices: &[Voice],
    text: &str,
    settings: &Settings,
    dict: &Pronunciations,
) -> Result<PathBuf, String> {
    let chunks = prepare(text, dict)?;
    Format::Mp3
        .check_encoder()
        .map_err(|_| "Install ffmpeg with libmp3lame for MP3 comparisons.")?;
    let mut files = Vec::new();
    for (i, voice) in voices.iter().enumerate() {
        let mut engine = voice.load(root)?;
        let audio = export::render_chunks(&chunks, settings, dict, None, |_, t, v, s| {
            engine.synthesize(t, v, s)
        })
        .map_err(|_| {
            format!(
                "Couldn't read this text with {}. Check the voice and settings.",
                voice.label
            )
        })?;
        let bytes = export::comparison_mp3(&audio, settings.comparison_kbps)
            .map_err(|_| format!("Couldn't encode {}. Check ffmpeg.", voice.label))?;
        files.push((format!("{:02} - AI - {}.mp3", i + 1, voice.label), bytes));
    }
    // Don't leave a partial comparison if a model fails to render.
    let base = dirs::audio_dir()
        .ok_or("Can't locate your Music folder.")?
        .join("Smart Voices");
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| "Check your system clock.")?
        .as_millis();
    let folder = base.join(format!("Comparison {stamp}"));
    let error = "Can't save MP3s. Check free space and permissions in Music/Smart Voices.";
    fs::create_dir_all(&base).map_err(|_| error)?;
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&folder)
    };
    #[cfg(not(unix))]
    let created = fs::create_dir(&folder);
    created.map_err(|_| error)?;
    for (name, bytes) in files {
        if fs::write(folder.join(name), bytes).is_err() {
            fs::remove_dir_all(&folder).map_err(
                |_| "Couldn't save or remove incomplete MP3s. Check Music/Smart Voices.",
            )?;
            return Err(error.into());
        }
    }
    Ok(folder)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_installed_local_voice_enables_comparison() {
        let root = std::env::temp_dir().join(format!("sv-audition-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                fs::remove_dir_all(&self.0).unwrap();
            }
        }
        let _cleanup = Cleanup(root.clone());
        let standard = PersianVoice::PocketV2;
        let dir = root.join(standard.dir_name());
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(standard.model_file()), []).unwrap();
        assert!(voices(&root).unwrap().is_empty());
        let local = root.join("pocket-previews");
        fs::create_dir(&local).unwrap();
        fs::write(local.join("sources.json"), []).unwrap();
        fs::create_dir(local.join("folder.onnx")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join(standard.model_file()), local.join("linked.onnx"))
            .unwrap();
        assert!(voices(&root).unwrap().is_empty());
        for name in ["ب.onnx", "الف.onnx"] {
            fs::write(local.join(name), []).unwrap();
        }
        let installed = voices(&root).unwrap();
        let labels: Vec<_> = installed.iter().map(|v| v.label.as_str()).collect();
        assert_eq!(labels, ["Pocket v2", "الف", "ب"]);
        fs::remove_file(local.join("الف.onnx")).unwrap();
        assert!(installed[1].load(&root).is_err());
    }

    #[test]
    fn custom_voice_keeps_live_dictionary_but_never_inserts_the_stock_recording() {
        let current = crate::pocket::speech_updates::current();
        let local = preview_profile(&current).unwrap();
        let raw: serde_json::Value = serde_json::from_slice(&local.raw).unwrap();
        assert_eq!(local.reading("دورنا"), current.reading("دورنا"));
        assert_eq!(local.reading("رادیودورنا"), Some("rAdiyodornA".into()));
        assert_eq!(raw["pocket24k"], serde_json::json!({}));
        let original: serde_json::Value = serde_json::from_slice(&current.raw).unwrap();
        assert!(original["pocket24k"]["dornA"].is_string());
    }

    #[test]
    fn comparison_bitrate_is_checked_and_old_settings_still_work() {
        let mut settings: Settings = toml::from_str("speed = 1.0").unwrap();
        assert_eq!(settings.comparison_kbps, 192);
        for value in crate::settings::COMPARISON_RATES {
            settings.comparison_kbps = value;
            settings.validate().unwrap();
        }
        settings.comparison_kbps = 0;
        assert!(settings.validate().unwrap_err().contains("comparison_kbps"));
    }

    #[test]
    fn comparison_requires_persian_before_opening_any_model() {
        let dict = Pronunciations::with_defaults();
        assert!(prepare(" ", &dict).is_err());
        assert!(prepare("English only.", &dict).is_err());
        assert!(prepare("سلام. حال شما چطوره؟", &dict).is_ok());
    }
}
