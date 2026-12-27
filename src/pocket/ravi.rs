//! Local Pokka speech data. The RV01 file holds a speaker tensor, a reading
//! profile and the context model for words Pokka can disambiguate in writing.
//! Validate the entire pack before parsing data or opening the ONNX graph.
use super::{Word, context_scores};
use crate::pocket::runtime::{extract_f32, ort_environment, tensor_i64};
use crate::pokka::{RAVI_BYTES, Reading};
use base64::{Engine, engine::general_purpose::STANDARD};
use ort::session::{Session, SessionInputValue, SessionInputs};
use ring::digest::{SHA256, digest};
use serde::Deserialize;
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
    path::Path,
    sync::Mutex,
};

const DIGEST: &str = "62c0314714ca7657ec1efe06d81046bd2dfa01809a1368cc1541f206a655197b";
const INVALID: &str = "Ravi voice data is missing or incompatible. Reinstall the local pack.";
const ERROR: &str = "Ravi pronunciation failed. Check the voice pack and ONNX Runtime.";
const WIDTH: usize = 768;

#[derive(Deserialize)]
struct Package {
    base: String,
    preset: String,
    readings: Reading,
    #[serde(flatten)]
    lex: Lexicon,
}
#[derive(Deserialize)]
struct Entry {
    #[serde(flatten)]
    word: Word,
    margin: f32,
    head: Vec<Vec<f32>>,
}
#[derive(Deserialize)]
struct Lexicon {
    tokenizer: Vocabulary,
    words: HashMap<String, Entry>,
    radius: usize,
    min_margin: f64,
    local_weight: f32,
    early_weight: f32,
    mix_margin: f32,
    kin: BTreeSet<String>,
    personal_objects: BTreeSet<String>,
    descriptors: BTreeSet<String>,
    clock_parts: BTreeSet<String>,
}

#[derive(Deserialize)]
struct Vocabulary {
    vocab: HashMap<String, i64>,
    normalization: HashMap<char, String>,
    prefix: String,
    limit: usize,
    unknown: i64,
    start: i64,
    end: i64,
    max_tokens: usize,
    threads: usize,
}

pub(crate) struct Reader {
    lex: Lexicon,
    net: Mutex<Session>,
}

fn unpack(bytes: &[u8]) -> Result<(Package, &[u8]), String> {
    if bytes.len() as u64 != RAVI_BYTES || &bytes[..4] != b"RV01" {
        return Err(INVALID.into());
    }
    let sum = digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    if sum != DIGEST {
        return Err(INVALID.into());
    }
    let size = u32::from_le_bytes(bytes[4..8].try_into().map_err(|_| INVALID)?) as usize;
    let (meta, network) = bytes[8..].split_at_checked(size).ok_or(INVALID)?;
    let package: Package = serde_json::from_slice(meta).map_err(|_| INVALID)?;
    let catalog: serde_json::Value =
        serde_json::from_str(include_str!("../../assets/persian/models.json"))
            .map_err(|_| INVALID)?;
    if catalog["pokka-mana"]["sha256"] != package.base {
        return Err(INVALID.into());
    }
    Ok((package, network))
}

impl Reader {
    pub(crate) fn load(file: &Path) -> Result<(Reading, Self, Vec<u8>), String> {
        if file.metadata().map_err(|_| INVALID)?.len() != RAVI_BYTES {
            return Err(INVALID.into());
        }
        let bytes = std::fs::read(file).map_err(|_| INVALID)?;
        let (package, network) = unpack(&bytes)?;
        let voice = STANDARD.decode(package.preset).map_err(|_| INVALID)?;
        let env = ort_environment().map_err(|_| ERROR)?;
        let session = Session::builder(env)
            .map_err(|_| ERROR)?
            .with_intra_threads(package.lex.tokenizer.threads)
            .map_err(|_| ERROR)?
            .with_inter_threads(1)
            .map_err(|_| ERROR)?
            .commit_from_memory(network)
            .map_err(|_| ERROR)?;
        Ok((
            package.readings,
            Self {
                lex: package.lex,
                net: Mutex::new(session),
            },
            voice,
        ))
    }
    pub(crate) fn family_link(&self, words: &[&str], j: usize) -> bool {
        let head = words[j];
        if j > 0
            && head == "وقت"
            && matches!(words[j - 1], "این" | "آن" | "همین" | "همان" | "اون")
            && words
                .get(j + 1)
                .is_some_and(|&w| self.lex.clock_parts.contains(w))
        {
            return true;
        }
        if !words.get(j + 1).is_some_and(|&w| self.lex.kin.contains(w)) {
            return false;
        }
        if self.lex.personal_objects.contains(head) {
            return true;
        }
        if !self.lex.descriptors.contains(head) || j == 0 {
            return false;
        }
        let stem = words[j - 1].trim_end_matches("های").trim_end_matches('‌');
        self.lex.personal_objects.contains(stem)
    }

    pub(crate) fn predict(&self, words: &[&str]) -> Result<Vec<Option<String>>, String> {
        if !words.iter().any(|w| self.lex.words.contains_key(*w)) {
            return Ok(vec![None; words.len()]);
        }
        let vocab = &self.lex.tokenizer;
        let mut ids = vec![vocab.start];
        let mut spans = Vec::with_capacity(words.len());
        for w in words {
            let start = ids.len();
            encode(vocab, w, &mut ids);
            spans.push(start..ids.len());
        }
        ids.push(vocab.end);
        if ids.len() > vocab.max_tokens && words.len() > 1 {
            let half = words.len() / 2;
            let mut left = self.predict(&words[..half])?;
            left.extend(self.predict(&words[half..])?);
            return Ok(left);
        }
        let n = ids.len();
        let input: Vec<(Cow<'_, str>, SessionInputValue<'_>)> = vec![(
            Cow::Borrowed("tokens"),
            tensor_i64(vec![1, n], ids).map_err(|_| ERROR)?.into(),
        )];
        let mut net = self.net.lock().map_err(|_| ERROR)?;
        let result = net
            .run(SessionInputs::<'_, '_, 0>::ValueMap(input))
            .map_err(|_| ERROR)?;
        let hidden = extract_f32(&result, "hidden").map_err(|_| ERROR)?;
        let last = extract_f32(&result, "last").map_err(|_| ERROR)?;
        if hidden.len() != n * WIDTH || last.len() != hidden.len() {
            return Err(ERROR.into());
        }
        let mut choices = vec![None; words.len()];
        for (i, span) in spans.into_iter().enumerate() {
            let Some(item) = self.lex.words.get(words[i]) else {
                continue;
            };
            let mut features = [0f32; WIDTH];
            let len = span.len() as f32;
            let mix = self.lex.early_weight;
            for j in span {
                for (k, value) in features.iter_mut().enumerate() {
                    let idx = j * WIDTH + k;
                    *value += (mix * hidden[idx] + (1. - mix) * last[idx]) / len;
                }
            }
            let logits: Vec<f32> = item
                .head
                .iter()
                .map(|row| {
                    row[..WIDTH]
                        .iter()
                        .zip(&features)
                        .map(|(x, y)| x * y)
                        .sum::<f32>()
                        + row[WIDTH]
                })
                .collect();
            if logits.iter().any(|v| !v.is_finite()) {
                return Err(ERROR.into());
            }
            let votes = context_scores(words, i, &item.word, self.lex.radius);
            let weight = self.lex.local_weight;
            let combined: Vec<f32> = votes
                .iter()
                .zip(&logits)
                .map(|(a, b)| weight * (*a as f32) + (1. - weight) * b)
                .collect();
            let winner = confident(&combined, self.lex.mix_margin)
                .or_else(|| confident(&logits, item.margin))
                .or_else(|| super::winner(&votes, self.lex.min_margin));
            choices[i] = winner.map(|j| item.word.labels[j].clone());
        }
        Ok(choices)
    }
}
fn confident(values: &[f32], margin: f32) -> Option<usize> {
    let (mut best, mut next, mut idx) = (f32::NEG_INFINITY, f32::NEG_INFINITY, 0);
    for (i, &v) in values.iter().enumerate() {
        if v > best {
            next = best;
            best = v;
            idx = i;
        } else if v > next {
            next = v;
        }
    }
    (best - next >= margin).then_some(idx)
}
fn encode(vocab: &Vocabulary, word: &str, ids: &mut Vec<i64>) {
    let mut normalized = String::new();
    for c in word.chars() {
        if let Some(string) = vocab.normalization.get(&c) {
            normalized.push_str(string);
        } else {
            normalized.push(c);
        }
    }
    let points: Vec<usize> = normalized
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(normalized.len()))
        .collect();
    if points.len() < 2 || points.len() - 1 > vocab.limit {
        ids.push(vocab.unknown);
        return;
    }
    let mut left = 0;
    let original = ids.len();
    while left + 1 < points.len() {
        let mut matched = false;
        for right in (left + 1..points.len()).rev() {
            let piece = &normalized[points[left]..points[right]];
            let tail;
            let lookup = if left == 0 {
                piece
            } else {
                tail = format!("{}{piece}", vocab.prefix);
                &tail
            };
            if let Some(id) = vocab.vocab.get(lookup) {
                ids.push(*id);
                left = right;
                matched = true;
                break;
            }
        }
        if !matched {
            ids.truncate(original);
            ids.push(vocab.unknown);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_pack_is_rejected_before_loading_network() {
        assert!(unpack(b"RV01").is_err());
        assert!(unpack(&[]).is_err());
    }
    #[test]
    fn close_readings_defer_to_the_next_scorer() {
        assert_eq!(confident(&[0.1, 0.2, 0.15], 0.3), None);
        assert_eq!(confident(&[0.1, 1.0, 0.15], 0.3), Some(1));
    }
}
