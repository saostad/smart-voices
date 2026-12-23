//! Native CPU inference shared by the desktop and arm64 Readly.
//! Only the Q8 weights are downloaded. The tokenizer, Persian preset and
//! decoding profile are pinned together in the versioned Dorna core.
use crate::pocket::{audio::apply_speed, speech::Profile};
use pokka_core::{GenParams, PokkaFrontend, PokkaModel, StreamSilenceTrimmer};
use std::{collections::HashMap, path::Path};

#[derive(serde::Deserialize)]
struct Reading {
    max_tokens: usize,
    sentence_ms: usize,
    paragraph_ms: usize,
    fade_ms: usize,
    buffer_ms: usize,
    spellings: HashMap<String, String>,
}

fn reading() -> Result<Reading, String> {
    let spec: Reading = serde_json::from_str(include_str!("../assets/persian/pokka-reading.json"))
        .map_err(|_| "Invalid Pokka reading profile. Update the voice engine.")?;
    if spec.max_tokens == 0
        || spec.max_tokens > GenParams::default().max_steps
        || spec.buffer_ms == 0
        || spec.buffer_ms > 1000 * spec.max_tokens
        || spec.sentence_ms > spec.paragraph_ms
        || spec.fade_ms > spec.sentence_ms
    {
        return Err("Invalid Pokka timing or token budget. Update the voice engine.".into());
    }
    Ok(spec)
}

pub struct Pokka {
    model: PokkaModel,
    frontend: PokkaFrontend,
    spec: Reading,
}

impl Pokka {
    pub fn open(file: &Path) -> Result<Self, String> {
        let dir = file.parent().ok_or("Choose the Pokka model folder.")?;
        if file.file_name().is_none_or(|f| f != "model.safetensors") || !file.is_file() {
            return Err("Download Pokka · Mana before reading.".into());
        }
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
            .add_voice_safetensors(
                "fa",
                include_bytes!("../assets/persian/pokka-fa.safetensors"),
            )
            .map_err(|_| "Cannot load the Mana preset. Update the voice engine.")?;
        let frontend = PokkaFrontend::from_tokenizer_json(include_str!(
            "../assets/persian/pokka-tokenizer.json"
        ))
        .map_err(|_| "Cannot load the Pokka tokenizer. Update the voice engine.")?;
        Ok(Self {
            model,
            frontend,
            spec: reading()?,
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
        stopped: &dyn Fn() -> bool,
        emit: &mut dyn FnMut(&[f32]),
    ) -> Result<(), String> {
        if !speed.is_finite() || speed <= 0.0 {
            return Err("Choose a positive speech speed.".into());
        }
        let text = crate::persian::pokka_text(text, profile, &self.spec.spellings)?;
        let pieces = self
            .frontend
            .split_text_for_tts(&text, "fa", None, self.spec.max_tokens);
        let (frames, voice) = self
            .model
            .resolve_voice("fa", None)
            .map_err(|_| "The Mana preset is unavailable.")?;
        let samples = |ms: usize| ms * self.rate() as usize / 1000;
        if pieces.is_empty() {
            return Err("Pokka needs readable Persian text.".into());
        }
        let mut params = GenParams::default();
        for (index, (piece, paragraph)) in pieces.iter().enumerate() {
            if stopped() {
                return Ok(());
            }
            let ids = self.frontend.encode("fa", piece, None);
            if ids.is_empty() {
                return Err("Pokka could not encode the Persian text.".into());
            }
            // Hold a little audio in reserve on slower phones. Keep one trimmer
            // across all decoder frames so words are not faded at frame edges.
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
                        if started || wave.len() >= samples(self.spec.buffer_ms) {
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
            if stats.steps >= params.max_steps {
                return Err(
                    "Pokka reached the sentence limit. Split this sentence and retry.".into(),
                );
            }
            if let Some(tail) = trimmer.finish() {
                wave.extend_from_slice(&tail);
            }
            if invalid || (!started && !wave.iter().any(|x| *x != 0.0)) {
                return Err("Pokka returned no usable speech. Check the Persian text.".into());
            }
            if index + 1 < pieces.len() {
                wave.resize(
                    wave.len()
                        + samples(if *paragraph {
                            self.spec.paragraph_ms
                        } else {
                            self.spec.sentence_ms
                        }),
                    0.,
                );
            }
            if !wave.is_empty() {
                emit(&apply_speed(&wave, speed));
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
                crate::persian::pokka_text("«ابی»،  اَبی! کتابی؟", &profile, &spec.spellings)
                    .unwrap();
            assert_eq!(rendered, "«اِبی»،  اَبی! کتابی؟");
        });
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
