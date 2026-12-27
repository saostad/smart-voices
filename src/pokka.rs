//! Native CPU inference shared by the desktop and arm64 Readly.
//! Both speakers share the Q8 download. Mana is built in and Ravi is read
//! from an optional local file. Neither application distributes that preset.
#[path = "pocket/ravi_reading.rs"]
mod ravi_reading;
use crate::persian::ravi::Reader;
use crate::pocket::{audio::apply_speed, speech::Profile};
use crate::pocket::{settings::PocketSettings, studio};
use pokka_core::{GenParams, PokkaFrontend, PokkaModel, StreamSilenceTrimmer};
use std::{collections::HashMap, path::Path};

#[derive(serde::Deserialize)]
pub(crate) struct Reading {
    max_tokens: usize,
    sentence_ms: usize,
    paragraph_ms: usize,
    fade_ms: usize,
    buffer_ms: usize,
    spellings: HashMap<String, String>,
}

pub(crate) const RAVI_REJECTED: &str =
    "Ravi could not find a stable reading. Check Ravi settings or shorten the sentence.";
pub const RAVI_FILE: &str = "ravi.pokka";
pub const RAVI_BYTES: u64 = 127_630_230;

fn reading() -> Result<Reading, String> {
    serde_json::from_str(include_str!("../assets/persian/pokka-reading.json"))
        .map_err(|_| "Invalid Pokka reading profile. Update the voice engine.".into())
}
fn validate(spec: &Reading) -> Result<(), String> {
    if spec.max_tokens == 0
        || spec.max_tokens > GenParams::default().max_steps
        || spec.buffer_ms == 0
        || spec.buffer_ms > 1000 * spec.max_tokens
        || spec.sentence_ms > spec.paragraph_ms
        || spec.fade_ms > spec.sentence_ms
    {
        return Err("Invalid Pokka timing or token budget. Update the voice engine.".into());
    }
    Ok(())
}

fn shared_dir(file: &Path) -> Result<std::path::PathBuf, String> {
    let dir = file.parent().ok_or("Choose the Pokka model folder.")?;
    if file.file_name().is_some_and(|s| s == "model.safetensors") {
        return Ok(dir.to_owned());
    }
    if file.file_name().is_none_or(|s| s != RAVI_FILE) {
        return Err("Choose a Pokka model or Ravi profile.".into());
    }
    let root = dir.parent().ok_or("Choose the Pokka models directory.")?;
    let models: serde_json::Value =
        serde_json::from_str(include_str!("../assets/persian/models.json"))
            .map_err(|_| "Invalid Pokka catalog.")?;
    let base = &models["pokka-mana"];
    let sha = base["sha256"].as_str().ok_or("Missing Pokka revision.")?;
    let folder = if base["original"] == sha {
        "pokka-mana".to_owned()
    } else {
        format!("pokka-mana-{sha}")
    };
    Ok(root.join(folder))
}

pub struct Pokka {
    model: PokkaModel,
    frontend: PokkaFrontend,
    spec: Reading,
    ravi: Option<Reader>,
}

impl Pokka {
    pub fn open(file: &Path) -> Result<Self, String> {
        let dir = shared_dir(file)?;
        let local = file.file_name().is_some_and(|s| s == RAVI_FILE);
        if !dir.join("model.safetensors").is_file() {
            return Err("Download Pokka · Mana before reading.".into());
        }
        let (spec, ravi, preset) = if local {
            let (spec, reader, voice) = Reader::load(file)?;
            (spec, Some(reader), voice)
        } else {
            (
                reading()?,
                None,
                include_bytes!("../assets/persian/pokka-fa.safetensors").to_vec(),
            )
        };
        validate(&spec)?;
        // from_dir streams the large tensor file. Avoid materializing another
        // half gigabyte of weights while loading on a phone.
        let path = dir.join("config.json");
        let config = include_bytes!("../assets/persian/pokka-config.json");
        if !path.exists()
            || std::fs::read(&path).map_err(|_| "Cannot read the Pokka configuration.")? != config
        {
            std::fs::write(&path, config).map_err(
                |_| "Cannot prepare Pokka. Check free space and model folder permissions.",
            )?;
        }
        let mut model = PokkaModel::from_dir(dir, true)
            .map_err(|_| "Cannot load the Pokka Q8 weights. Download Pokka again.")?;
        model
            .add_voice_safetensors("fa", &preset)
            .map_err(|_| "Cannot load the selected Pokka profile. Check the voice files.")?;
        let frontend = PokkaFrontend::from_tokenizer_json(include_str!(
            "../assets/persian/pokka-tokenizer.json"
        ))
        .map_err(|_| "Cannot load the Pokka tokenizer. Update the voice engine.")?;
        Ok(Self {
            model,
            frontend,
            spec,
            ravi,
        })
    }

    pub fn rate(&self) -> u32 {
        self.model.config.defaults.sample_rate as u32
    }

    pub(crate) fn speak(
        &self,
        text: &str,
        speed: f32,
        profile: &Profile,
        settings: &PocketSettings,
        stopped: &dyn Fn() -> bool,
        emit: &mut dyn FnMut(&[f32]),
    ) -> Result<(), String> {
        if !speed.is_finite() || speed <= 0.0 {
            return Err("Choose a positive speech speed.".into());
        }
        // Dorna requests dry performances and already handles its own
        // sentence boundaries, cleanup and independent acoustic review.
        let reviewed = self.ravi.is_some() && !crate::persian::radio_request();
        let written;
        let text = if reviewed {
            written = ravi_reading::prepare(text);
            written.as_str()
        } else {
            text
        };
        let text =
            crate::persian::pokka_text(text, profile, &self.spec.spellings, self.ravi.as_ref())?;
        let split = |line: &str| {
            self.frontend
                .split_text_for_tts(line, "fa", None, self.spec.max_tokens)
        };
        let pieces = if reviewed {
            // Pokka normally merges short follow-up phrases. Start a separate
            // take at full stops even when both sentences arrive in one call.
            let mut pieces = Vec::new();
            for line in text.split_inclusive(['.', '!', '؟', '?', '\n']) {
                if !line.chars().any(char::is_alphanumeric) {
                    continue;
                }
                pieces.extend(split(line.trim()));
                if line.ends_with('\n')
                    && let Some(last) = pieces.last_mut()
                {
                    last.1 = true;
                }
            }
            pieces
        } else {
            split(&text)
        };
        let (frames, voice) = self
            .model
            .resolve_voice("fa", None)
            .map_err(|_| "The selected Pokka profile is unavailable.")?;
        let samples = |ms: usize| ms * self.rate() as usize / 1000;
        if pieces.is_empty() {
            return Err("Pokka needs readable Persian text.".into());
        }
        let mut params = GenParams::default();
        for (index, (piece, paragraph)) in pieces.iter().enumerate() {
            if stopped() {
                return Ok(());
            }
            let budget =
                samples(self.spec.buffer_ms + piece.chars().count() * settings.ravi_ms_per_char);
            // Keep the original streaming path for Mana and radio. In reader
            // mode, no part of a rejected take can escape via the callback.
            let mut accepted = None;
            let count = if reviewed { settings.ravi_attempts } else { 1 };
            for attempt in 0..count {
                let candidate = ravi_reading::candidate(piece, attempt);
                if reviewed {
                    params.seed = GenParams::default().seed;
                    if attempt != 0 && candidate == *piece {
                        params.seed = params.seed.wrapping_add(attempt as u64);
                    }
                }
                let ids = self.frontend.encode("fa", &candidate, None);
                if ids.is_empty() {
                    return Err("Pokka could not encode the Persian text.".into());
                }
                let mut trimmer = StreamSilenceTrimmer::new(samples(self.spec.fade_ms));
                let mut wave = Vec::new();
                let mut started = false;
                let mut invalid = false;
                let stats = self
                    .model
                    .stream_until(&ids, voice, frames, &params, None, |chunk| {
                        if stopped() {
                            return false;
                        }
                        if !chunk.iter().all(|x| x.is_finite()) {
                            invalid = true;
                            return false;
                        }
                        if let Some(audio) = trimmer.push(chunk) {
                            wave.extend_from_slice(&audio);
                            if reviewed && wave.len() > budget {
                                return false;
                            }
                            if !reviewed && (started || wave.len() >= samples(self.spec.buffer_ms))
                            {
                                emit(&apply_speed(&wave, speed));
                                wave.clear();
                                started = true;
                            }
                        }
                        !stopped()
                    });
                if stopped() {
                    return Ok(());
                }
                if let Some(tail) = trimmer.finish() {
                    wave.extend_from_slice(&tail);
                }
                if invalid || (!started && !wave.iter().any(|x| *x != 0.0)) {
                    return Err("Pokka returned no usable speech. Check the Persian text.".into());
                }
                if stats.steps >= params.max_steps || (reviewed && wave.len() > budget) {
                    if !reviewed {
                        return Err(
                            "Pokka reached the sentence limit. Split this sentence and retry."
                                .into(),
                        );
                    }
                    eprintln!("warn: Ravi discarded an overlong candidate before playback");
                    continue;
                }
                if reviewed {
                    wave = studio::process(wave, self.rate(), settings);
                    if ravi_reading::pitch_outlier(&wave, self.rate() as usize, settings) {
                        eprintln!("warn: Ravi rejected a sustained pitch change before playback");
                        continue;
                    }
                }
                accepted = Some(wave);
                break;
            }
            let mut wave = accepted.ok_or(RAVI_REJECTED)?;
            if stopped() {
                return Ok(());
            }
            let pause = if reviewed && ravi_reading::before_advice(piece) {
                settings.ravi_advice_pause_ms
            } else if index + 1 == pieces.len() {
                0
            } else if *paragraph {
                self.spec.paragraph_ms
            } else {
                self.spec.sentence_ms
            };
            if !reviewed {
                wave.resize(wave.len() + samples(pause), 0.);
                if !wave.is_empty() {
                    emit(&apply_speed(&wave, speed));
                }
            } else {
                let mut audio = apply_speed(&wave, speed);
                audio.resize(audio.len() + samples(pause), 0.);
                for chunk in audio.chunks(samples(self.spec.buffer_ms).max(1)) {
                    if stopped() {
                        return Ok(());
                    }
                    emit(chunk);
                }
            }
            params.seed = params.seed.wrapping_add(1);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_hints_preserve_punctuation_explicit_vowels_and_word_boundaries() {
        let profile =
            Profile::parse(include_bytes!("../assets/persian/speech.json").to_vec()).unwrap();
        let spec = reading().unwrap();
        crate::persian::with_request(Default::default(), "", "", || {
            let rendered =
                crate::persian::pokka_text("«ابی»،  اَبی! کتابی؟", &profile, &spec.spellings, None)
                    .unwrap();
            assert_eq!(rendered, "«اِبی»،  اَبی! کتابی؟");
        });
    }

    #[test]
    fn local_profile_resolves_the_shared_download() {
        let base = Path::new("voices/pokka-mana/model.safetensors");
        let preset = Path::new("voices/pokka-ravi/ravi.pokka");
        assert_eq!(shared_dir(preset).unwrap(), shared_dir(base).unwrap());
        assert!(shared_dir(Path::new("voices/pokka-ravi/unknown.bin")).is_err());
        validate(&reading().unwrap()).unwrap();
    }

    #[test]
    fn preset_and_tokenizer_match_the_persian_model() {
        let fe = PokkaFrontend::from_tokenizer_json(include_str!(
            "../assets/persian/pokka-tokenizer.json"
        ))
        .unwrap();
        let text = "شب شما بخیر. شما دارین به رادیو دُرنا گوش می‌دین. حالا ترانه‌ی «شب‌زده» رو با صدای اِبی می‌شنوین. امیدواریم روز خوبی داشته باشین.";
        assert_eq!(fe.encode("fa", text, None).len(), 59);
        assert_ne!(fe.encode("fa", "اِبی", None), fe.encode("fa", "اَبی", None));
        assert!(
            !fe.split_text_for_tts(text, "fa", None, reading().unwrap().max_tokens)
                .is_empty()
        );
    }
}
