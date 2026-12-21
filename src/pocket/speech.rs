//! The same versioned Persian speech data ships in Readly. Only Pocket v2
//! uses the recorded words; other voices retain their own timbre.
use super::text::PieceEnd;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::{collections::HashMap, sync::LazyLock};

pub(crate) const DATA: &[u8] = include_bytes!("../../assets/persian/speech.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Cadence {
    pub local_fall: f32,
    pub release: f32,
    pub entrance: f32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Speech {
    schema: u8,
    version: String,
    words: HashMap<String, String>,
    cadence: Cadence,
    pocket24k: HashMap<String, String>,
}

static PROFILE: LazyLock<Speech> = LazyLock::new(|| {
    let data: Speech = serde_json::from_slice(DATA).expect("bundled Persian speech data");
    assert_eq!(data.schema, 1);
    assert!(!data.version.is_empty());
    data
});

static TAKES: LazyLock<HashMap<String, Vec<f32>>> = LazyLock::new(|| {
    PROFILE
        .pocket24k
        .iter()
        .map(|(key, value)| {
            let raw = STANDARD.decode(value).expect("bundled Pocket PCM");
            assert!(!raw.is_empty() && raw.len() % 2 == 0);
            let pcm = raw
                .as_chunks::<2>()
                .0
                .iter()
                .map(|v| f32::from(i16::from_le_bytes(*v)) / 32768.)
                .collect();
            (key.clone(), pcm)
        })
        .collect()
});

pub(crate) fn version() -> &'static str {
    &PROFILE.version
}
pub(crate) fn reading(word: &str) -> Option<String> {
    PROFILE.words.get(word).cloned()
}
pub(super) fn cadence() -> &'static Cadence {
    &PROFILE.cadence
}
pub(super) fn take(word: &str) -> Option<&'static [f32]> {
    TAKES.get(word).map(Vec::as_slice)
}

// Split only at whole phone groups, keeping punctuation on the final piece.
// Mid boundaries use the engine's normal short overlap without a pause.
pub(super) fn pieces(text: &str, end: PieceEnd) -> Vec<(&str, PieceEnd)> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut next = 0;
    for word in text.split(' ') {
        let at = next;
        next += word.len() + 1;
        if !TAKES.contains_key(word) {
            continue;
        }
        let before = text[start..at].trim();
        if !before.is_empty() {
            pieces.push((before, PieceEnd::Mid));
        }
        pieces.push((word, PieceEnd::Mid));
        start = at + word.len();
    }
    let rest = text[start..].trim();
    if !rest.is_empty() {
        pieces.push((rest, PieceEnd::Mid));
    }
    if let Some(last) = pieces.last_mut() {
        last.1 = end;
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_data_matches_the_mobile_contract() {
        let data = &*PROFILE;
        assert!(
            data.version
                .split('.')
                .all(|s| !s.is_empty() && s.len() <= 6 && s.bytes().all(|c| c.is_ascii_digit()))
        );
        let cadence = &data.cadence;
        for factor in [cadence.local_fall, cadence.release, cadence.entrance] {
            assert!((0.0..=1.0).contains(&factor));
        }
        for (phones, pcm) in TAKES.iter() {
            assert!(data.words.values().any(|p| p == phones));
            assert!(!phones.ends_with('1') && pcm.len() <= 24_000 && pcm.iter().any(|v| *v != 0.));
        }
    }

    #[test]
    fn word_boundaries_and_sentence_end_survive_recorded_words() {
        use PieceEnd::{FullStop, Mid};
        assert_eq!(
            pieces("rAdio dornA xabar", FullStop),
            [("rAdio", Mid), ("dornA", Mid), ("xabar", FullStop)]
        );
        assert_eq!(
            pieces("dornA dornA", FullStop),
            [("dornA", Mid), ("dornA", FullStop)]
        );
        assert_eq!(pieces("dornAye na", FullStop), [("dornAye na", FullStop)]);
        let pcm = take("dornA").unwrap();
        assert!(pcm.len() > 2400 && pcm.iter().any(|v| v.abs() > 0.1));
        assert_eq!(reading("هلوی").as_deref(), Some("holuye1"));
        assert_eq!(reading("هلو").as_deref(), Some("holu"));
    }
}
