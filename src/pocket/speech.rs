//! The same versioned Persian speech data ships in Readly. Only Pocket v2
//! uses the recorded words; other voices retain their own timbre.
use super::text::PieceEnd;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::collections::HashMap;

pub(super) const DATA: &[u8] = include_bytes!("../../assets/persian/speech.json");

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

/// One immutable snapshot per synthesis, even if a download finishes mid-sentence.
pub(crate) struct Profile {
    pub(crate) raw: Vec<u8>,
    pub(super) number: [u32; 8],
    data: Speech,
    takes: HashMap<String, Vec<f32>>,
}

impl Profile {
    pub(crate) fn parse(raw: Vec<u8>) -> Result<Self, &'static str> {
        let data: Speech = serde_json::from_slice(&raw).map_err(|_| "invalid speech file")?;
        if data.schema != 1 || data.words.is_empty() {
            return Err("unsupported or empty speech data");
        }
        let mut number = [0; 8];
        for (i, part) in data.version.split('.').enumerate() {
            if i >= number.len() || part.len() > 6 || !part.bytes().all(|c| c.is_ascii_digit()) {
                return Err("invalid version");
            }
            number[i] = part.parse().map_err(|_| "invalid version")?;
        }
        for (word, phones) in &data.words {
            if word.is_empty()
                || !word
                    .chars()
                    .all(|c| super::normalize_fa::is_persian_letter(c) || c == '\u{200c}')
                || !crate::persian::valid_phones(phones)
            {
                return Err("invalid word or pronunciation");
            }
        }
        let cadence = &data.cadence;
        if ![cadence.local_fall, cadence.release, cadence.entrance]
            .into_iter()
            .all(|v| (0.0..=1.0).contains(&v))
        {
            return Err("invalid speech contour");
        }
        let mut takes = HashMap::new();
        for (phones, value) in &data.pocket24k {
            if !data.words.values().any(|p| p == phones) || phones.ends_with('1') {
                return Err("unmatched recording");
            }
            let bytes = STANDARD.decode(value).map_err(|_| "invalid recording")?;
            // Format v1: mono PCM16 at 24 kHz, at most one second per take.
            if bytes.len() > 24_000 * 2
                || !bytes.len().is_multiple_of(2)
                || bytes.iter().all(|b| *b == 0)
            {
                return Err("invalid PCM16 recording");
            }
            let pcm = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|v| f32::from(i16::from_le_bytes(*v)) / 32768.)
                .collect();
            takes.insert(phones.clone(), pcm);
        }
        Ok(Self {
            raw,
            number,
            data,
            takes,
        })
    }

    #[cfg(dorna_mobile)]
    pub(crate) fn for_reader(raw: Vec<u8>) -> Result<Self, &'static str> {
        static BASE: std::sync::LazyLock<Profile> = std::sync::LazyLock::new(|| {
            Profile::parse(DATA.to_vec()).expect("checked baseline speech profile")
        });
        let profile = Profile::parse(raw)?;
        if profile.number < BASE.number
            || (profile.number == BASE.number
                && (profile.version() != BASE.version() || profile.raw != BASE.raw))
        {
            return Err("outdated or conflicting phone profile");
        }
        Ok(profile)
    }

    pub(crate) fn version(&self) -> &str {
        &self.data.version
    }
    pub(crate) fn reading(&self, word: &str) -> Option<String> {
        self.data.words.get(word).cloned()
    }
    pub(super) fn cadence(&self) -> &Cadence {
        &self.data.cadence
    }
    pub(super) fn take(&self, word: &str) -> Option<&[f32]> {
        self.takes.get(word).map(Vec::as_slice)
    }

    /// Pocket v2 reads the station in context. Join after alignment, within
    /// each clause and before token budgeting, so even a short chunk cannot
    /// separate the name or trigger the standalone recorded word.
    pub(super) fn join_station(&self, clause: &mut String) {
        if !clause.contains("rAdio dornA") {
            return;
        }
        let Some(reading) = self.data.words.get("رادیودورنا") else {
            return;
        };
        let mut words = clause.split_whitespace().peekable();
        let mut joined = Vec::new();
        while let Some(word) = words.next() {
            if word == "rAdio" && words.next_if_eq(&"dornA").is_some() {
                joined.push(reading.as_str());
            } else {
                joined.push(word);
            }
        }
        *clause = joined.join(" ");
    }

    // Split only at whole phone groups, keeping punctuation on the final piece.
    // Mid boundaries use the engine's normal short overlap without a pause.
    pub(super) fn pieces<'a>(&self, text: &'a str, end: PieceEnd) -> Vec<(&'a str, PieceEnd)> {
        let mut pieces = Vec::new();
        let mut start = 0;
        let mut next = 0;
        for word in text.split(' ') {
            let at = next;
            next += word.len() + 1;
            if !self.takes.contains_key(word) {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_data_matches_the_mobile_contract() {
        assert!(
            !DATA.contains(&b'\r'),
            "bundled data must match the LF-only feed"
        );
        let profile = Profile::parse(DATA.to_vec()).unwrap();
        assert!(!profile.version().is_empty());
        let mut bad: serde_json::Value = serde_json::from_slice(DATA).unwrap();
        for (path, value) in [
            ("/version", serde_json::json!("1.2.3.4.5.6.7.8.9")),
            ("/version", serde_json::json!("2.x")),
            ("/schema", serde_json::json!(2)),
            ("/words/هلو", serde_json::json!("bad word")),
            ("/cadence/release", serde_json::json!(1.1)),
            ("/pocket24k/dornA", serde_json::json!("AAA=")),
            ("/pocket24k/dornA", serde_json::json!("AQ==")),
            (
                "/pocket24k/dornA",
                serde_json::json!(STANDARD.encode(vec![1; 48_002])),
            ),
        ] {
            let saved = bad.pointer(path).unwrap().clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(
                Profile::parse(serde_json::to_vec(&bad).unwrap()).is_err(),
                "{path}"
            );
            *bad.pointer_mut(path).unwrap() = saved;
        }
    }

    #[test]
    fn station_uses_a_single_live_reading_in_each_clause() {
        let profile = Profile::parse(DATA.to_vec()).unwrap();
        for (source, expected) in [
            (
                "SomA be rAdio dornA guS midin",
                "SomA be rAdiyodornA guS midin",
            ),
            ("?az rAdio dornA", "?az rAdiyodornA"),
            ("rAdio dornA rAdio dornA", "rAdiyodornA rAdiyodornA"),
            ("rAdio dornAye na", "rAdio dornAye na"),
            ("xarAdio dornA", "xarAdio dornA"),
            ("rAdio", "rAdio"),
            ("dornA", "dornA"),
        ] {
            let mut clause = source.to_owned();
            profile.join_station(&mut clause);
            assert_eq!(clause, expected);
        }
        assert_eq!(
            profile.pieces("rAdiyodornA guS midin", PieceEnd::FullStop),
            [("rAdiyodornA guS midin", PieceEnd::FullStop)]
        );
    }

    #[test]
    fn word_boundaries_and_sentence_end_survive_recorded_words() {
        use PieceEnd::{FullStop, Mid};
        let profile = Profile::parse(DATA.to_vec()).unwrap();
        assert_eq!(
            profile.pieces("rAdio dornA xabar", FullStop),
            [("rAdio", Mid), ("dornA", Mid), ("xabar", FullStop)]
        );
        assert_eq!(
            profile.pieces("dornA dornA", FullStop),
            [("dornA", Mid), ("dornA", FullStop)]
        );
        assert_eq!(
            profile.pieces("dornAye na", FullStop),
            [("dornAye na", FullStop)]
        );
        let pcm = profile.take("dornA").unwrap();
        assert!(pcm.len() > 2400 && pcm.iter().any(|v| v.abs() > 0.1));
        assert_eq!(profile.reading("هلوی").as_deref(), Some("holuye1"));
        assert_eq!(profile.reading("هلو").as_deref(), Some("holu"));
        assert_eq!(profile.reading("جورجیا").as_deref(), Some("jorjiyA"));
        assert_eq!(profile.reading("بریم").as_deref(), Some("berim"));
    }
}
