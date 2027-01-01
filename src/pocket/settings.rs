//! Pocket TTS runtime settings (`[pocket]` table).

use serde::{Deserialize, Serialize};

/// Runtime settings (`[pocket]` table).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PocketSettings {
    /// Hours between shared Persian profile checks. Zero keeps all downloads off.
    pub speech_update_hours: u16,
    pub speech_timeout_seconds: u16,
    pub speech_max_bytes: u32,
    /// Highest token budget per chunk.
    pub max_tokens: usize,
    /// Lowest token budget per chunk.
    pub min_tokens: usize,
    /// Sampling temperature for generation.
    pub temperature: f32,
    /// Sampler decode steps; 0 uses the model's own value.
    pub decode_steps: u32,
    /// EOS logit threshold above which generation ends.
    pub eos_threshold: f32,
    /// Frames to keep generating after EOS.
    pub frames_after_eos: usize,
    /// Characters per window when pronouncing a sentence with G2P.
    pub g2p_window_chars: usize,
    /// Pocket v2 declarative sentence endings.
    #[serde(flatten)]
    pub ending: EndingSettings,
    /// Speech cleanup shared with Readly and Dorna Radio.
    pub noise_db: f64,
    pub noise_floor_db: f64,
    pub presence_db: f64,
    // Pokka Ravi reader. The radio has its own independent review and mix.
    pub ravi_ezafe_confidence: usize,
    pub ravi_advice_pause_ms: usize,
    pub ravi_pitch_hz: usize,
    pub ravi_pitch_ms: usize,
    pub ravi_periodicity: usize,
    pub ravi_voiced: usize,
    pub ravi_attempts: usize,
    pub ravi_phrase_chars: usize,
    pub ravi_buffer_seconds: usize,
    pub ravi_ms_per_char: usize,
    pub ravi_mini_temperature: f32,
    pub ravi_mini_seed: u32,
    pub ravi_mini_stride: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EndingSettings {
    pub sentence_fall_semitones: f32,
    pub sentence_fall_ms: usize,
    pub pitch_floor_hz: usize,
    pub pitch_ceiling_hz: usize,
    pub voicing_threshold: f32,
}

impl Default for EndingSettings {
    fn default() -> Self {
        Self {
            sentence_fall_semitones: 3.0,
            sentence_fall_ms: 300,
            pitch_floor_hz: 100,
            pitch_ceiling_hz: 400,
            voicing_threshold: 0.63,
        }
    }
}

impl Default for PocketSettings {
    fn default() -> Self {
        Self {
            speech_update_hours: 0,
            speech_timeout_seconds: 30,
            speech_max_bytes: 8 * 1024 * 1024,
            max_tokens: 50,
            min_tokens: 8,
            temperature: 0.3,
            decode_steps: 0,
            eos_threshold: -2.0,
            frames_after_eos: 0,
            g2p_window_chars: 120,
            ending: EndingSettings::default(),
            noise_db: 8.0,
            noise_floor_db: -34.0,
            presence_db: 2.5,
            ravi_ezafe_confidence: 94,
            ravi_advice_pause_ms: 360,
            ravi_pitch_hz: 180,
            ravi_pitch_ms: 800,
            ravi_periodicity: 55,
            ravi_voiced: 32,
            ravi_attempts: 3,
            // Existing mobile hosts already split outside Dorna.
            ravi_phrase_chars: if cfg!(dorna_mobile) { 0 } else { 120 },
            ravi_buffer_seconds: 20,
            ravi_ms_per_char: 215,
            ravi_mini_temperature: 0.32,
            ravi_mini_seed: 2177,
            ravi_mini_stride: 1,
        }
    }
}

impl PocketSettings {
    pub fn validate(&self) -> Result<(), String> {
        if self.speech_timeout_seconds == 0 {
            return Err("pocket.speech_timeout_seconds must be positive".into());
        }
        if self.speech_max_bytes == 0 || self.speech_max_bytes > 8 * 1024 * 1024 {
            return Err("pocket.speech_max_bytes must be between 1 and 8388608".into());
        }
        if !(8..=50).contains(&self.max_tokens) {
            return Err("pocket.max_tokens must be between 8 and 50".into());
        }
        if self.min_tokens < 1 || self.min_tokens > self.max_tokens {
            return Err(format!(
                "pocket.min_tokens must be between 1 and {}",
                self.max_tokens
            ));
        }
        if !(0.0..=1.5).contains(&self.ravi_mini_temperature) {
            return Err("pocket.ravi_mini_temperature must be between 0 and 1.5".into());
        }
        if self.ravi_phrase_chars != 0 && !(60..=300).contains(&self.ravi_phrase_chars) {
            return Err("pocket.ravi_phrase_chars must be 0 or between 60 and 300".into());
        }
        if self.ravi_mini_stride == 0 {
            return Err("pocket.ravi_mini_stride must be positive".into());
        }
        if !self.temperature.is_finite() || !(0.0..=1.5).contains(&self.temperature) {
            return Err("pocket.temperature must be between 0 and 1.5".into());
        }
        if !(0..=4).contains(&self.decode_steps) {
            return Err("pocket.decode_steps must be between 0 and 4".into());
        }
        if !self.eos_threshold.is_finite() || !(-10.0..=10.0).contains(&self.eos_threshold) {
            return Err("pocket.eos_threshold must be between -10 and 10".into());
        }
        if !(0..=10).contains(&self.frames_after_eos) {
            return Err("pocket.frames_after_eos must be between 0 and 10".into());
        }
        if !(40..=1000).contains(&self.g2p_window_chars) {
            return Err("pocket.g2p_window_chars must be between 40 and 1000".into());
        }
        for (name, value, min, max) in [
            ("noise_db", self.noise_db, 0., 15.),
            ("noise_floor_db", self.noise_floor_db, -65., -30.),
            ("presence_db", self.presence_db, 0., 5.),
        ] {
            if !(min..=max).contains(&value) {
                return Err(format!("pocket.{name} must be between {min} and {max}"));
            }
        }
        for (key, value, low, high) in [
            ("ravi_ezafe_confidence", self.ravi_ezafe_confidence, 80, 99),
            ("ravi_advice_pause_ms", self.ravi_advice_pause_ms, 100, 700),
            ("ravi_pitch_hz", self.ravi_pitch_hz, 110, 320),
            ("ravi_pitch_ms", self.ravi_pitch_ms, 300, 3000),
            ("ravi_periodicity", self.ravi_periodicity, 20, 85),
            ("ravi_voiced", self.ravi_voiced, 10, 90),
            ("ravi_attempts", self.ravi_attempts, 1, 3),
            ("ravi_buffer_seconds", self.ravi_buffer_seconds, 0, 40),
            ("ravi_ms_per_char", self.ravi_ms_per_char, 100, 600),
        ] {
            if !(low..=high).contains(&value) {
                return Err(format!("pocket.{key} must be between {low} and {high}"));
            }
        }
        let ending = &self.ending;
        if !(0.0..=6.0).contains(&ending.sentence_fall_semitones) {
            return Err("pocket.sentence_fall_semitones must be between 0 and 6".into());
        }
        if !(100..=600).contains(&ending.sentence_fall_ms) {
            return Err("pocket.sentence_fall_ms must be between 100 and 600".into());
        }
        if !(60..=180).contains(&ending.pitch_floor_hz) {
            return Err("pocket.pitch_floor_hz must be between 60 and 180".into());
        }
        if !(200..=600).contains(&ending.pitch_ceiling_hz) {
            return Err("pocket.pitch_ceiling_hz must be between 200 and 600".into());
        }
        if !(0.5..=1.0).contains(&ending.voicing_threshold) {
            return Err("pocket.voicing_threshold must be between 0.5 and 1".into());
        }
        Ok(())
    }
}

/// Current Pocket settings: the scoped invocation's, else the settings file.
/// A missing or invalid file falls back to the defaults (logged; the app
/// already warned about the file at startup).
#[cfg(not(dorna_mobile))]
pub fn current_settings() -> PocketSettings {
    if let Some(settings) = crate::settings::invocation_settings() {
        return settings.pocket;
    }
    let Some(path) = crate::settings::settings_path() else {
        eprintln!(
            "warn: fallback: true, attempted=settings_file, reason=settings_directory_unavailable, taken=default_pocket_settings"
        );
        return PocketSettings::default();
    };
    let (settings, error) = crate::settings::Settings::load(&path);
    if let Some(error) = error {
        eprintln!(
            "warn: fallback: true, attempted=settings_file, reason={error}, taken=default_pocket_settings"
        );
    }
    settings.pocket
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_enables_speech_updates_without_enabling_network_by_default() {
        let mut settings = crate::settings::Settings::default();
        let key = "pocket.speech_update_hours";
        assert_eq!(
            crate::cli::values(&settings).unwrap().get(key),
            Some(&serde_json::json!(0))
        );
        crate::cli::set(&mut settings, key, "24").unwrap();
        assert_eq!(crate::cli::values(&settings).unwrap()[key], 24);
        assert!(crate::cli::set(&mut settings, "pocket.speech_timeout_seconds", "0").is_err());
    }

    #[test]
    fn ravi_phrases_and_reserve_are_bounded() {
        let mut s = PocketSettings {
            ravi_phrase_chars: 0,
            ravi_buffer_seconds: 0,
            ..Default::default()
        };
        assert!(s.validate().is_ok());
        s.ravi_buffer_seconds = 41;
        assert!(s.validate().unwrap_err().contains("ravi_buffer_seconds"));
        s.ravi_buffer_seconds = 40;
        s.ravi_phrase_chars = 59;
        assert!(s.validate().unwrap_err().contains("ravi_phrase_chars"));
    }
    #[test]
    fn ravi_link_confidence_is_bounded() {
        let mut s = PocketSettings::default();
        assert_eq!(s.ravi_ezafe_confidence, 94);
        for v in [79, 100] {
            s.ravi_ezafe_confidence = v;
            assert!(s.validate().unwrap_err().contains("ravi_ezafe_confidence"));
        }
    }

    #[test]
    fn defaults_validate_with_longer_chunks() {
        let settings = PocketSettings::default();
        assert_eq!(settings.max_tokens, 50);
        assert_eq!(settings.min_tokens, 8);
        assert_eq!(settings.temperature, 0.3);
        assert_eq!(settings.decode_steps, 0);
        assert_eq!(settings.eos_threshold, -2.0);
        assert_eq!(settings.frames_after_eos, 0);
        assert_eq!(settings.g2p_window_chars, 120);
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn mini_sampling_is_separate_and_validated() {
        let mut s: PocketSettings = serde_json::from_str(r#"{"temperature":0.75}"#).unwrap();
        assert_eq!(
            (
                s.ravi_mini_seed,
                s.ravi_mini_temperature,
                s.ravi_mini_stride
            ),
            (2177, 0.32, 1)
        );
        s.ravi_mini_temperature = f32::NAN;
        assert!(s.validate().unwrap_err().contains("ravi_mini_temperature"));
        s.ravi_mini_temperature = 0.5;
        s.ravi_mini_stride = 0;
        assert!(s.validate().unwrap_err().contains("ravi_mini_stride"));
    }
    #[test]
    fn out_of_range_values_fail_with_their_key() {
        let cases: Vec<(PocketSettings, &str)> = vec![
            (
                PocketSettings {
                    max_tokens: 7,
                    ..Default::default()
                },
                "pocket.max_tokens",
            ),
            (
                PocketSettings {
                    max_tokens: 51,
                    ..Default::default()
                },
                "pocket.max_tokens",
            ),
            (
                PocketSettings {
                    min_tokens: 0,
                    ..Default::default()
                },
                "pocket.min_tokens",
            ),
            (
                PocketSettings {
                    temperature: 1.6,
                    ..Default::default()
                },
                "pocket.temperature",
            ),
            (
                PocketSettings {
                    temperature: f32::NAN,
                    ..Default::default()
                },
                "pocket.temperature",
            ),
            (
                PocketSettings {
                    decode_steps: 5,
                    ..Default::default()
                },
                "pocket.decode_steps",
            ),
            (
                PocketSettings {
                    eos_threshold: -10.1,
                    ..Default::default()
                },
                "pocket.eos_threshold",
            ),
            (
                PocketSettings {
                    eos_threshold: f32::INFINITY,
                    ..Default::default()
                },
                "pocket.eos_threshold",
            ),
            (
                PocketSettings {
                    frames_after_eos: 11,
                    ..Default::default()
                },
                "pocket.frames_after_eos",
            ),
            (
                PocketSettings {
                    g2p_window_chars: 39,
                    ..Default::default()
                },
                "pocket.g2p_window_chars",
            ),
            (
                PocketSettings {
                    g2p_window_chars: 1001,
                    ..Default::default()
                },
                "pocket.g2p_window_chars",
            ),
        ];
        for (settings, key) in cases {
            let message = settings.validate().unwrap_err();
            assert!(message.contains(key), "{message}");
        }
    }

    #[test]
    fn min_tokens_above_max_tokens_fails() {
        let settings = PocketSettings {
            max_tokens: 18,
            min_tokens: 19,
            ..Default::default()
        };
        let message = settings.validate().unwrap_err();
        assert!(message.contains("pocket.min_tokens"), "{message}");
    }
}
