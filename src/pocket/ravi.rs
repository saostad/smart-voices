//! Local Pokka speech data. The RV01 file holds a speaker tensor, a reading
//! profile and the context model for words Pokka can disambiguate in writing.
//! Authenticate the header before parsing it, then validate the whole pack and the deferred graph.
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
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::Mutex,
};

#[path = "ravi_context.rs"]
pub(crate) mod context;
use context::Decision;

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
    path: std::path::PathBuf,
    net: Mutex<Option<Session>>,
}

const HEADER_BYTES: usize = 1673773;
const HEADER_SHA: &str = "2ae270bfef9c15e7007e75dec4c0af350ce7b1392cf2887d59e01b114d58e5f8";
const NET_SHA: &str = "b44b49f7df56520db1f12360100de163e5a16ebe88cc11613e611005738ce8c9";

fn matches(bytes: &[u8], expected: &str) -> bool {
    digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect::<String>()
        == expected
}
fn parse_header(meta: &[u8]) -> Result<Package, String> {
    if meta.len() != HEADER_BYTES || !matches(meta, HEADER_SHA) {
        return Err(INVALID.into());
    }
    let package: Package = serde_json::from_slice(meta).map_err(|_| INVALID)?;
    let catalog: serde_json::Value =
        serde_json::from_str(include_str!("../../assets/persian/models.json"))
            .map_err(|_| INVALID)?;
    if catalog["pokka-mana"]["sha256"] != package.base {
        return Err(INVALID.into());
    }
    Ok(package)
}

impl Reader {
    pub(crate) fn load(file: &Path) -> Result<(Reading, Self, Vec<u8>), String> {
        if file.metadata().map_err(|_| INVALID)?.len() != RAVI_BYTES {
            return Err(INVALID.into());
        }
        let mut input = std::fs::File::open(file).map_err(|_| INVALID)?;
        let mut prefix = [0u8; 8];
        input.read_exact(&mut prefix).map_err(|_| INVALID)?;
        if &prefix[..4] != b"RV01"
            || u32::from_le_bytes(prefix[4..].try_into().map_err(|_| INVALID)?) as usize
                != HEADER_BYTES
        {
            return Err(INVALID.into());
        }
        let mut header = vec![0; HEADER_BYTES];
        input.read_exact(&mut header).map_err(|_| INVALID)?;
        let package = parse_header(&header)?;
        // Stream the remaining file through the original full-pack identity check.
        let mut context = ring::digest::Context::new(&SHA256);
        context.update(&prefix);
        context.update(&header);
        loop {
            let n = input.read(&mut header).map_err(|_| INVALID)?;
            if n == 0 {
                break;
            }
            context.update(&header[..n]);
        }
        let sum: String = context
            .finish()
            .as_ref()
            .iter()
            .map(|v| format!("{v:02x}"))
            .collect();
        if sum != DIGEST {
            return Err(INVALID.into());
        }
        let voice = STANDARD.decode(package.preset).map_err(|_| INVALID)?;
        Ok((
            package.readings,
            Self {
                path: file.to_path_buf(),
                lex: package.lex,
                net: Mutex::new(None),
            },
            voice,
        ))
    }
    fn context_session(&self) -> Result<Session, String> {
        let mut file = std::fs::File::open(&self.path).map_err(|_| INVALID)?;
        let start = 8 + HEADER_BYTES as u64;
        if file.metadata().map_err(|_| INVALID)?.len() != RAVI_BYTES {
            return Err(INVALID.into());
        }
        file.seek(SeekFrom::Start(start)).map_err(|_| INVALID)?;
        let mut network = vec![0; (RAVI_BYTES - start) as usize];
        file.read_exact(&mut network).map_err(|_| INVALID)?;
        if !matches(&network, NET_SHA) {
            return Err(INVALID.into());
        }
        let env = ort_environment().map_err(|_| ERROR)?;
        Session::builder(env)
            .map_err(|_| ERROR)?
            .with_intra_threads(self.lex.tokenizer.threads)
            .map_err(|_| ERROR)?
            .with_inter_threads(1)
            .map_err(|_| ERROR)?
            .commit_from_memory(&network)
            .map_err(|_| ERROR.to_owned())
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

    pub(crate) fn predict(
        &self,
        words: &[&str],
        confidence: Option<f32>,
    ) -> Result<Vec<Decision>, String> {
        if !(confidence.is_some()
            && (words.len() > 1 || words.iter().any(|w| context::has_head(w)))
            || words.iter().any(|w| self.lex.words.contains_key(*w)))
        {
            return Ok(vec![Decision::default(); words.len()]);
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
            let mut left = self.predict(&words[..half], confidence)?;
            left.extend(self.predict(&words[half..], confidence)?);
            return Ok(left);
        }
        let n = ids.len();
        let input: Vec<(Cow<'_, str>, SessionInputValue<'_>)> = vec![(
            Cow::Borrowed("tokens"),
            tensor_i64(vec![1, n], ids).map_err(|_| ERROR)?.into(),
        )];
        let mut slot = self.net.lock().map_err(|_| ERROR)?;
        if slot.is_none() {
            *slot = Some(self.context_session()?);
        }
        let net = slot.as_mut().ok_or(ERROR)?;
        let result = net
            .run(SessionInputs::<'_, '_, 0>::ValueMap(input))
            .map_err(|_| ERROR)?;
        let hidden = extract_f32(&result, "hidden").map_err(|_| ERROR)?;
        let last = extract_f32(&result, "last").map_err(|_| ERROR)?;
        if hidden.len() != n * WIDTH || last.len() != hidden.len() {
            return Err(ERROR.into());
        }
        let mut choices = vec![Decision::default(); words.len()];
        for (i, span) in spans.into_iter().enumerate() {
            let mut features = [0f32; WIDTH];
            let len = span.len() as f32;
            let mix = self.lex.early_weight;
            for j in span {
                for (k, value) in features.iter_mut().enumerate() {
                    let idx = j * WIDTH + k;
                    *value += (mix * hidden[idx] + (1. - mix) * last[idx]) / len;
                }
            }
            if let Some(minimum) = confidence {
                choices[i] = context::score(words, i, &features, minimum)?;
            }
            let Some(item) = self.lex.words.get(words[i]) else {
                continue;
            };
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
            choices[i].phone = winner.map(|j| item.word.labels[j].clone());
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
        assert!(parse_header(b"RV01").is_err());
        assert!(parse_header(&[]).is_err());
    }
    #[test]
    fn close_readings_defer_to_the_next_scorer() {
        assert_eq!(confident(&[0.1, 0.2, 0.15], 0.3), None);
        assert_eq!(confident(&[0.1, 1.0, 0.15], 0.3), Some(1));
    }
}
