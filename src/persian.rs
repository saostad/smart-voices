//! Persian G2P shared by Pocket v2 and Tiny Ava. Keep the word spelling and
//! its vowel hints separate from the plain input expected by GE2PE.
use crate::engine::EngineError;
use crate::pocket::g2p::G2p;
use crate::pocket::normalize_fa::{clock_hour, is_persian_letter, normalize, title_head};
use crate::pocket::text_v2::{
    align_words, apply_overrides, clean_sentence_for_g2p, dedupe_repeats, fa_words,
    translate_phonemes,
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::LazyLock;

/// Release builds pin the identity of the exact source, models and pronunciation data.
pub const CORE: &str = env!("DORNA_CORE_ID");
pub const FILE: &str = "persian-pronunciations.toml";
const TEMPLATE: &str = r#"# Exact readings for Pocket v2 and Tiny Ava. One phone group per word.
# Optional profile limits an entry to requests from one app. Leave it out for all apps.
# Optional example is kept locally for training.
# [[entry]]
# written = "ابی"
# phones = "?ebi"
# profile = "radio"
# example = "با صدای ابی"
# [[entry]]
# written = "سیاوش قمیشی"
# phones = "siyAvoSe1 qomeySi"
"#;
#[derive(Deserialize)]
struct Model {
    version: String,
    radius: usize,
    min_margin: f64,
    words: HashMap<String, Word>,
}
#[derive(Deserialize)]
struct Word {
    labels: Vec<String>,
    prior: Vec<f64>,
    features: HashMap<String, Vec<f64>>,
}
static MODEL: LazyLock<Model> = LazyLock::new(|| {
    serde_json::from_str(include_str!(env!("DORNA_CONTEXT_PATH")))
        .expect("validated Persian context model")
});

pub fn version() -> &'static str {
    &MODEL.version
}

#[path = "pocket/ravi.rs"]
pub(crate) mod ravi;

fn context_scores(words: &[&str], i: usize, entry: &Word, radius: usize) -> Vec<f64> {
    let mut features = BTreeSet::new();
    let lo = i.saturating_sub(radius);
    let hi = words.len().min(i + radius + 1);
    for (j, w) in words.iter().enumerate().take(hi).skip(lo) {
        if j == i {
            continue;
        }
        features.insert(format!("*{w}"));
        if i.abs_diff(j) == 1 {
            features.insert(format!("{}{w}", if j < i { '<' } else { '>' }));
        }
    }
    // Same pair features as training/persian/train.py and Readly.
    if i >= 2 {
        features.insert(format!("[{} {}", words[i - 2], words[i - 1]));
    }
    if i + 2 < words.len() {
        features.insert(format!("]{} {}", words[i + 1], words[i + 2]));
    }
    if i > 0 && i + 1 < words.len() {
        features.insert(format!("={} {}", words[i - 1], words[i + 1]));
    }
    if i == 0 {
        features.insert("^".into());
    }
    if i + 1 == words.len() {
        features.insert("$".into());
    }
    let mut scores = entry.prior.clone();
    for f in features {
        if let Some(weights) = entry.features.get(&f) {
            for (a, b) in scores.iter_mut().zip(weights) {
                *a += b;
            }
        }
    }
    scores
}

fn predict(words: &[&str], i: usize) -> Option<String> {
    let entry = MODEL.words.get(words[i])?;
    let scores = context_scores(words, i, entry, MODEL.radius);
    winner(&scores, MODEL.min_margin).map(|i| entry.labels[i].clone())
}

fn winner(scores: &[f64], minimum: f64) -> Option<usize> {
    let best = (0..scores.len()).max_by(|&a, &b| scores[a].total_cmp(&scores[b]))?;
    let second = scores
        .iter()
        .enumerate()
        .filter(|(j, _)| *j != best)
        .map(|(_, x)| *x)
        .fold(f64::NEG_INFINITY, f64::max);
    (scores[best] - second >= minimum).then_some(best)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dictionary {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entry: Vec<Entry>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    written: String,
    phones: String,
    #[serde(default)]
    profile: String,
    #[serde(default)]
    example: String,
}
pub(crate) fn valid_phones(p: &str) -> bool {
    let stem = p.strip_suffix('1').unwrap_or(p);
    !stem.is_empty()
        && stem
            .chars()
            .all(|c| "aAeoiubptjsCxdrz;Sftqkglmnvhy?Z".contains(c))
        && (!p.ends_with('1') || stem.ends_with('e'))
}

impl Dictionary {
    pub fn validate(&self) -> Result<(), String> {
        let mut keys = BTreeSet::new();
        for (i, e) in self.entry.iter().enumerate() {
            let k = normalize(&e.written);
            if k.is_empty()
                || k != e.written
                || !k
                    .chars()
                    .all(|c| is_persian_letter(c) || c == ' ' || c == '\u{200c}')
                || k.split_whitespace().count() != e.phones.split_whitespace().count()
                || !e.phones.split_whitespace().all(valid_phones)
                || !keys.insert((&e.profile, k))
            {
                return Err(format!(
                    "Check Persian entry {}: use distinct unmarked words and one valid phone group per word.",
                    i + 1
                ));
            }
        }
        Ok(())
    }
    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = match std::fs::read_to_string(path) {
            Ok(x) => x,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                eprintln!("error: Persian dictionary read failed ({:?})", e.kind());
                return Err("Cannot read the Persian dictionary. Check its permissions.".into());
            }
        };
        let parsed: Self = toml::from_str(&raw).map_err(|_| {
            eprintln!("error: invalid Persian dictionary TOML");
            "Fix the syntax in persian-pronunciations.toml."
        })?;
        parsed
            .validate()
            .inspect_err(|_| eprintln!("error: invalid Persian dictionary entry"))?;
        Ok(parsed)
    }
    pub fn save(&self, path: &Path) -> Result<(), String> {
        static SAVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = SAVE
            .lock()
            .map_err(|_| "Restart Smart Voices to edit pronunciations.")?;
        self.validate()?;
        let raw = toml::to_string(self).map_err(|_| "Cannot encode Persian pronunciations.")?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, format!("{TEMPLATE}\n{raw}"))
            .and_then(|()| std::fs::rename(&tmp, path))
            .map_err(|e| {
                eprintln!("error: saving Persian dictionary failed ({:?})", e.kind());
                "Cannot save the Persian dictionary. Check the settings folder.".into()
            })
    }
    #[cfg(not(dorna_mobile))]
    pub fn revision(&self, replacements: &[u8]) -> String {
        self.revision_with_speech(replacements, &crate::pocket::speech_updates::current().raw)
    }
    #[cfg(not(dorna_mobile))]
    pub(crate) fn revision_with_speech(&self, replacements: &[u8], raw: &[u8]) -> String {
        let mut h = ring::digest::Context::new(&ring::digest::SHA256);
        h.update(include_bytes!(env!("DORNA_CONTEXT_PATH")));
        h.update(CORE.as_bytes());
        h.update(replacements);
        h.update(raw);
        h.update(include_bytes!("../assets/persian/artists.tsv"));
        h.update(include_bytes!("../assets/persian/phrases.tsv"));
        h.update(include_bytes!("../assets/persian/marked.tsv"));
        for e in &self.entry {
            for s in [&e.written, &e.phones, &e.profile] {
                h.update(s.as_bytes());
                h.update(&[0]);
            }
        }
        h.finish()
            .as_ref()
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect()
    }
}
#[derive(Default)]
struct Request {
    profile: String,
    artist: String,
    dict: Dictionary,
}
thread_local! {
    static REQUEST:RefCell<Option<Request>>=const {RefCell::new(None)};
}
pub(crate) fn radio_request() -> bool {
    REQUEST.with(|req| req.borrow().as_ref().is_some_and(|r| r.profile == "radio"))
}

pub fn with_request<T>(dict: Dictionary, profile: &str, artist: &str, f: impl FnOnce() -> T) -> T {
    struct Reset(Option<Request>);
    impl Drop for Reset {
        fn drop(&mut self) {
            REQUEST.with(|s| *s.borrow_mut() = self.0.take());
        }
    }
    let _reset = Reset(REQUEST.with(|s| {
        s.replace(Some(Request {
            dict,
            profile: profile.into(),
            artist: normalize(artist),
        }))
    }));
    f()
}

type Lexicon = Vec<(&'static str, &'static str)>;
fn lexicon(tsv: &'static str) -> Lexicon {
    let mut pairs: Vec<_> = tsv
        .lines()
        .map(|l| l.split_once('\t').expect("two columns"))
        .collect();
    pairs.sort_by_key(|(k, _)| std::cmp::Reverse(k.split_whitespace().count()));
    pairs
}
static ARTISTS: LazyLock<Lexicon> =
    LazyLock::new(|| lexicon(include_str!("../assets/persian/artists.tsv")));
static PHRASES: LazyLock<Lexicon> =
    LazyLock::new(|| lexicon(include_str!("../assets/persian/phrases.tsv")));
#[derive(Deserialize)]
struct NameCue {
    word: String,
    cue: String,
    initial: Option<String>,
    #[serde(default)]
    after: HashMap<String, String>,
    #[serde(default)]
    before: HashMap<String, String>,
}
// Key by the selected phone reading so personal overrides still take precedence.
static NAME_CUES: LazyLock<HashMap<String, NameCue>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../assets/persian/pokka-names.json"))
        .expect("checked Pokka names")
});
static MARKED: LazyLock<Lexicon> =
    LazyLock::new(|| lexicon(include_str!("../assets/persian/marked.tsv")));

fn matches(words: &[&str], key: &str) -> bool {
    let mut iter = words.iter();
    key.split_whitespace()
        .all(|part| iter.next() == Some(&part))
}
fn hints(req: &Request, words: &[&str]) -> Vec<Option<String>> {
    let mut result = vec![None; words.len()];
    let artist: Vec<_> = req.artist.split_whitespace().collect();
    let mut i = 0;
    while i < words.len() {
        let tail = &words[i..];
        let singer = ARTISTS
            .iter()
            .find(|(k, _)| {
                !artist.is_empty()
                    && matches(tail, k)
                    && (0..artist.len()).any(|p| matches(&artist[p..], k))
            })
            .map(|(_, p)| *p);
        let common = PHRASES
            .iter()
            .find(|(k, _)| matches(tail, k))
            .map(|(_, p)| *p);
        if let Some(p) = singer.or(common) {
            for ph in p.split_whitespace() {
                result[i] = Some(ph.to_owned());
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    // Even the second word of a stock phrase can have a personal correction.
    let mut i = 0;
    while i < words.len() {
        let tail = &words[i..];
        let custom = req
            .dict
            .entry
            .iter()
            .filter(|e| {
                (e.profile.is_empty() || e.profile == req.profile) && matches(tail, &e.written)
            })
            .max_by_key(|e| (e.written.split_whitespace().count(), !e.profile.is_empty()))
            .map(|e| e.phones.as_str());
        if let Some(p) = custom {
            for ph in p.split_whitespace() {
                result[i] = Some(ph.to_owned());
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    result
}

fn with_dictionary<T>(collect: impl FnOnce(&Request) -> T) -> Result<T, EngineError> {
    REQUEST.with(|req| -> Result<_, EngineError> {
        if let Some(r) = req.borrow().as_ref() {
            return Ok(collect(r));
        }
        #[cfg(dorna_mobile)]
        return Ok(collect(&Request::default()));
        #[cfg(not(dorna_mobile))]
        {
            let path = crate::settings::settings_path()
                .ok_or_else(|| {
                    EngineError::PocketData("Cannot locate the settings folder.".into())
                })?
                .with_file_name(FILE);
            let dict = Dictionary::load(&path).map_err(EngineError::PocketData)?;
            Ok(collect(&Request {
                dict,
                ..Default::default()
            }))
        }
    })
}

// Pokka takes Persian spelling rather than Pocket phonemes. Apply a hint only
// when its reading has a matching written form, preserving explicit vowels.
pub(crate) fn pokka_text(
    text: &str,
    profile: &crate::pocket::speech::Profile,
    spellings: &HashMap<String, String>,
    ravi: Option<&ravi::Reader>,
    settings: &crate::pocket::settings::PocketSettings,
) -> Result<String, String> {
    let converted;
    let text = if text.bytes().any(|c| c.is_ascii_alphabetic()) {
        converted = crate::latin_fa::for_speech(text).text;
        &converted
    } else {
        text
    };
    let mut rendered = String::new();
    with_dictionary(|req| -> Result<(), String> {
        for clause in text.split_inclusive(['،', '؛', ':', ',', '.', '!', '؟', '?', '\n']) {
            let parts: Vec<_> = clause.split_whitespace().collect();
            let words: Vec<_> = parts
                .iter()
                .map(|w| w.trim_matches(|c| !is_persian_letter(c) && !diacritic(c)))
                .collect();
            let clean: Vec<_> = words.iter().map(|s| basic(s)).collect();
            let keys: Vec<_> = clean.iter().map(String::as_str).collect();
            let choices = hints(req, &keys);
            let contextual = req.profile != "radio" && ravi.is_some();
            let confidence = contextual.then_some(settings.ravi_ezafe_confidence as f32 / 100.);
            let readings = ravi.map(|r| r.predict(&keys, confidence)).transpose()?;
            let mut tail = clause;
            for (i, part) in parts.iter().enumerate() {
                let (space, rest) = tail.split_once(part).expect("word came from this clause");
                rendered.push_str(space);
                tail = rest;
                let word = words[i];
                let decision = readings.as_ref().map(|r| &r[i]);
                let ph = choices[i].clone().or_else(|| profile.reading(word));
                let replacement = if let Some(v) = ph.as_ref() {
                    spellings.get(v).map(String::as_str).or_else(|| {
                        MARKED
                            .iter()
                            .find(|(w, p)| *p == v && basic(w) == word)
                            .map(|p| p.0)
                    })
                } else if let Some(v) = decision.and_then(|d| d.phone.as_deref()) {
                    spellings.get(v).map(String::as_str).or_else(|| {
                        if contextual {
                            ravi::context::alternative(word, v)
                        } else {
                            None
                        }
                    })
                } else {
                    decision.and_then(|d| d.spelling)
                };
                // Names have a separate, exact spelling check. These cues are
                // for synthesis only, including on already installed Ravi packs.
                let name = ph
                    .as_ref()
                    .and_then(|v| NAME_CUES.get(v))
                    .filter(|n| n.word == word);
                let written = if let Some(name) = name {
                    if i == 0 {
                        name.initial.as_deref().unwrap_or(&name.cue)
                    } else {
                        name.after
                            .get(keys[i - 1])
                            .or_else(|| keys.get(i + 1).and_then(|next| name.before.get(*next)))
                            .unwrap_or(&name.cue)
                    }
                } else {
                    replacement
                        .filter(|v| {
                            !word.is_empty()
                                && !word.chars().any(diacritic)
                                && basic(v).replace('و', "") == word.replace('و', "")
                        })
                        .unwrap_or(word)
                };
                let can_change = !word.is_empty() && ph.is_none() && *part == word;
                let family = !word.chars().any(diacritic)
                    && !word.ends_with('ه')
                    && ravi.is_some_and(|r| r.family_link(&keys, i));
                // A foreign phrase keeps its consonant endings. Without
                // this cue Ravi can still *say* an unwritten ezafe.
                if can_change && contextual && tail.starts_with('\u{a0}') {
                    rendered.push_str(written);
                    if written.ends_with(is_persian_letter)
                        && !written.ends_with(['ا', 'ی', 'و', 'ه'])
                    {
                        rendered.push('ْ');
                    }
                } else if can_change && contextual && (family || decision.is_some_and(|d| d.link)) {
                    rendered.push_str(&ravi::context::linked(&clean[i], written));
                } else if !contextual && family && choices[i].is_none() && replacement.is_none() {
                    rendered.push_str(&part.replacen(word, &format!("{word}ِ"), 1));
                } else if can_change
                    && !word.chars().any(diacritic)
                    && contextual
                    && readings
                        .as_ref()
                        .is_some_and(|r| ravi::context::separate(&keys, r, i))
                {
                    rendered.push_str(written);
                    rendered.push('،');
                } else if written != word {
                    rendered.push_str(&part.replacen(word, written, 1));
                } else {
                    rendered.push_str(part);
                }
            }
            rendered.push_str(tail);
        }
        Ok(())
    })
    .map_err(|e| e.to_string())??;
    Ok(rendered.replace('\u{a0}', " "))
}

fn diacritic(c: char) -> bool {
    matches!(c, 'َ' | 'ِ' | 'ُ' | 'ّ' | 'ْ')
}
fn basic(w: &str) -> String {
    w.chars().filter(|c| !diacritic(*c)).collect()
}
fn bind(mut p: String) -> String {
    if !p.ends_with('1') {
        p.push_str(if p.ends_with(['a', 'A', 'e', 'o', 'u', 'i']) {
            "ye1"
        } else {
            "e1"
        });
    }
    p
}

// GE2PE can supply the linking vowel without its trailing '1'. In that
// case only restore the stress marker. A silent final ه already supplies
// a stem vowel (خانه, سایه), so it still needs a glide and a second vowel.
fn bind_written(word: &str, mut p: String) -> String {
    if p.ends_with('e') && (!word.ends_with('ه') || p.ends_with("eye") || p.ends_with("he")) {
        p.push('1');
        p
    } else {
        bind(p)
    }
}

// "از ساعتِ هشت گذشته" is an elapsed time. In "هشتِ شب"
// or "در هشت ساعتِ گذشته" the link really does belong there.
fn elapsed_time(clause: &[&str], i: usize) -> bool {
    if clause.get(i + 1) != Some(&"گذشته") {
        return false;
    }
    let time = match &clause[..=i] {
        [time @ .., "و", "نیم" | "ربع"] => time,
        time => time,
    };
    matches!(time, [.., "از", "ساعت", hour] | [.., "از", hour] if clock_hour(hour))
}

fn clock_link(clause: &[&str], i: usize) -> bool {
    match &clause[i..] {
        ["ساعت", hour, rest @ ..] if clock_hour(hour) => {
            matches!(&clause[..i], [] | [.., "از" | "به"])
                && matches!(
                    rest,
                    [] | ["گذشته" | "است" | "صبح" | "عصر" | "شب" | "بعدازظهر", ..]
                        | ["و", "نیم" | "ربع", ..]
                )
        }
        ["ربع" | "نیم", "صبح" | "عصر" | "شب" | "بعدازظهر", ..] => {
            matches!(&clause[..i], [.., hour, "و"] if clock_hour(hour))
        }
        _ => false,
    }
}

// GE2PE sometimes emits an entire extra -ye after a consonant plus
// ezafe (kenAreye1). Only repair model output, never a dictionary entry.
// Keep the stem vowel in خانه‌ی, سایه‌ی and vowel-final names.
fn repair_link(word: &str, phones: &str, elapsed: bool) -> Option<String> {
    if elapsed {
        return phones
            .strip_suffix("ye1")
            .or_else(|| phones.strip_suffix("e1"))
            .map(str::to_owned);
    }
    if !word.ends_with(['ه', 'ا', 'آ', 'و', 'ی'])
        && let Some(stem) = phones.strip_suffix("eye1")
    {
        return Some(format!("{stem}e1"));
    }
    None
}

// Only infer unwritten links in a single clause with a clear syntactic
// cue. In particular, "هر شب شما را ..." does not introduce a greeting.
fn implicit_ezafe(tail: &[&str]) -> bool {
    let [head, next, rest @ ..] = tail else {
        return false;
    };
    if matches!(
        *head,
        "شب" | "صبح" | "ظهر" | "عصر" | "روز" | "وقت" | "بعدازظهر" | "شامگاه" | "لحظه‌های"
    ) {
        return matches!(*next, "شما" | "همگی" | "همه")
            && matches!(
                rest,
                ["به", "خیر", ..] | ["بخیر" | "به‌خیر" | "خوش" | "خوشی", ..]
            );
    }
    if !title_head(head) {
        return false;
    }
    if matches!(
        *next,
        "بعدی"
            | "قبلی"
            | "جدید"
            | "امشب"
            | "امروز"
            | "فردا"
            | "من"
            | "تو"
            | "ما"
            | "شما"
    ) {
        return true;
    }
    // An unquoted song title followed by an attribution or an introduction.
    // Stop at a grammatical boundary rather than searching the entire sentence.
    if !matches!(*head, "ترانه" | "آهنگ" | "قطعه" | "آلبوم") {
        return false;
    }
    for (i, &word) in tail.iter().enumerate().skip(1) {
        let after = &tail[i + 1..];
        match word {
            "از" => return i > 1 && !after.is_empty(),
            "با" => return i > 1 && after.starts_with(&["صدای"]),
            "را" | "رو" => {
                return i > 1
                    && matches!(after, ["می‌شنویم" | "می‌شنوید" | "بشنوید" | "برایتان", ..]);
            }
            "و" | "هم" | "در" | "که" | "به" | "برای" | "است" | "بود" | "شد" | "آمد" | "خواند"
            | "نیست" => return false,
            _ => {}
        }
    }
    false
}

fn vowel_hint(word: &str, base: &str, inferred: bool) -> String {
    let ezafe = inferred || word.ends_with('ِ') || base.ends_with('1');
    let raw = word.strip_suffix('ِ').unwrap_or(word);
    let result = if let Some((_, p)) = MARKED.iter().find(|(w, _)| *w == raw) {
        p.to_string()
    } else {
        let stem = base
            .strip_suffix("ye1")
            .or_else(|| base.strip_suffix("e1"))
            .unwrap_or(base);
        let mut chars: Vec<_> = stem.chars().collect();
        let mut pos = 0;
        let mut aligned = false;
        for c in raw.chars() {
            if diacritic(c) {
                if !aligned {
                    continue;
                }
                if c == 'ّ' {
                    if pos > 0 && chars.get(pos) != chars.get(pos - 1) {
                        chars.insert(pos, chars[pos - 1]);
                        pos += 1;
                    }
                    continue;
                }
                if chars.get(pos).is_some_and(|a| "aAoe".contains(*a)) {
                    chars.remove(pos);
                }
                if c != 'ْ' {
                    chars.insert(
                        pos,
                        match c {
                            'َ' => 'a',
                            'ِ' => 'e',
                            _ => 'o',
                        },
                    );
                }
            } else {
                let phones = match c {
                    'ا' => "?A",
                    'آ' => "A",
                    'ب' => "b",
                    'پ' => "p",
                    'ت' | 'ط' => "t",
                    'ث' | 'س' | 'ص' => "s",
                    'ج' => "j",
                    'چ' => "C",
                    'ح' | 'ه' => "h",
                    'خ' => "x",
                    'د' => "d",
                    'ر' => "r",
                    'ذ' | 'ز' | 'ض' | 'ظ' => "z",
                    'ژ' => ";Z",
                    'ش' => "S",
                    'ع' | 'ئ' => "?",
                    'غ' | 'ق' => "q",
                    'ف' => "f",
                    'ک' => "k",
                    'گ' => "g",
                    'ل' => "l",
                    'م' => "m",
                    'ن' => "n",
                    'و' => "vuo",
                    'ی' => "yi",
                    _ => "",
                };
                let at = chars[pos..].iter().position(|a| phones.contains(*a));
                aligned = at.is_some();
                if let Some(offset) = at {
                    pos += offset + 1;
                }
            }
        }
        chars.into_iter().collect()
    };
    if ezafe {
        bind_written(raw, result)
    } else {
        result
    }
}

// GE2PE sometimes returns "bisto" for two written words. Recover the
// conjunction in place only if it fully explains the word count. Re-running
// half a sentence here used to turn the country mesr into moserr.
fn separate_numbers(fa: &[&str], ph: &mut Vec<String>) {
    if ph.len() >= fa.len() {
        return;
    }
    let mut repaired = Vec::with_capacity(fa.len());
    for word in ph.iter() {
        let i = repaired.len();
        if fa.get(i + 1) == Some(&"و")
            && crate::pocket::normalize_fa::number_prefix(fa[i])
            && let Some(stem) = word.strip_suffix('o')
            && !stem.is_empty()
            && stem != "?"
        {
            repaired.push(stem.trim_end_matches('?').to_owned());
            repaired.push("?o".into());
        } else {
            repaired.push(word.clone());
        }
    }
    if repaired.len() == fa.len() {
        *ph = repaired;
    }
}

fn aligned(g: &mut G2p, s: &str) -> Result<(Vec<String>, Vec<usize>), EngineError> {
    let plain = basic(s);
    let fa = fa_words(&plain);
    if fa.is_empty() {
        return Ok((vec![], vec![]));
    }
    let clean = clean_sentence_for_g2p(&plain);
    let text = translate_phonemes(&g.phonemise(&clean)?);
    let mut ph = dedupe_repeats(&fa, text.split_whitespace().map(str::to_owned).collect());
    separate_numbers(&fa, &mut ph);
    if let Some(counts) = align_words(&fa, &ph) {
        return Ok(apply_overrides(&fa, &ph, &counts, &|word| {
            crate::latin_fa::phoneme_overrides().get(word).cloned()
        }));
    }
    // A suffix written with a space may own no separate phones. Isolate
    // that span, so it cannot shift a later singer's pronunciation.
    if fa.len() == 1 {
        if ph.is_empty() {
            return Err(EngineError::NoAudio("Persian word".into()));
        }
        return Ok((vec![ph.join("")], vec![1]));
    }
    let cut = fa
        .iter()
        .position(|w| w.ends_with('،'))
        .map(|n| n + 1)
        .filter(|&n| n < fa.len())
        .unwrap_or(fa.len() / 2);
    let (mut a, mut ca) = aligned(g, &fa[..cut].join(" "))?;
    let (b, cb) = aligned(g, &fa[cut..].join(" "))?;
    a.extend(b);
    ca.extend(cb);
    Ok((a, ca))
}

type Reading = (Vec<String>, Vec<usize>);

#[cfg(not(dorna_mobile))]
pub fn pronounce(g: &mut G2p, window: &str) -> Result<Reading, EngineError> {
    pronounce_windows(
        g,
        &[window.to_owned()],
        &crate::pocket::speech_updates::current(),
    )?
    .pop()
    .ok_or_else(|| EngineError::PocketData("Missing Persian pronunciation window.".into()))
}

// Keep the model's bounded input, but resolve names and homographs once
// for the whole sentence, even when a window cuts through a name.
pub(crate) fn pronounce_windows(
    g: &mut G2p,
    windows: &[String],
    speech: &crate::pocket::speech::Profile,
) -> Result<Vec<Reading>, EngineError> {
    let parts: Vec<_> = windows.iter().map(|w| fa_words(w)).collect();
    let marked: Vec<_> = parts
        .iter()
        .flatten()
        .map(|w| w.trim_matches(|c| !is_persian_letter(c) && !diacritic(c)))
        .collect();
    let clean: Vec<_> = marked.iter().map(|w| basic(w)).collect();
    let words: Vec<_> = clean.iter().map(String::as_str).collect();
    // Window boundaries are artificial. Actual clause boundaries still
    // separate phrases ("برد، کوپر" need not be the person's name).
    let collect = |request: &Request| {
        let mut result = Vec::new();
        for (i, word) in parts.iter().flatten().enumerate() {
            if word.ends_with(['،', '؛', ':', ',', '.', '!', '؟', '?']) || i + 1 == words.len() {
                let clause = &words[result.len()..=i];
                result.extend(
                    hints(request, clause)
                        .into_iter()
                        .enumerate()
                        .map(|(j, ph)| {
                            let link = ph.is_none()
                                && (implicit_ezafe(&clause[j..]) || clock_link(clause, j));
                            (ph, link, elapsed_time(clause, j))
                        }),
                );
            }
        }
        result
    };
    let fixed = with_dictionary(collect)?;
    let mut readings = Vec::with_capacity(windows.len());
    let mut offset = 0;
    for (window, part) in windows.iter().zip(parts) {
        let (ph, counts) = aligned(g, window)?;
        if counts.len() != part.len() || counts.iter().sum::<usize>() != ph.len() {
            eprintln!("error: Persian G2P returned incompatible word boundaries");
            return Err(EngineError::PocketData(
                "Cannot align this Persian sentence. Check its spacing.".into(),
            ));
        }
        let mut out = Vec::new();
        let mut sizes = Vec::new();
        let mut at = 0;
        for (local, &n) in counts.iter().enumerate() {
            let i = offset + local;
            let group = &ph[at..at + n];
            at += n;
            let (reading, inferred, elapsed) = &fixed[i];
            let elapsed = *elapsed && !marked[i].ends_with('ِ');
            let prediction = reading
                .clone()
                .or_else(|| {
                    speech
                        .reading(words[i])
                        .or_else(|| predict(&words, i))
                        .map(|p| {
                            if !elapsed && group.last().is_some_and(|q| q.ends_with('1')) {
                                bind_written(words[i], p)
                            } else {
                                p
                            }
                        })
                })
                .or_else(|| match group {
                    [p] => repair_link(words[i], p, elapsed),
                    _ => None,
                });
            if *inferred || marked[i].chars().any(diacritic) {
                out.push(vowel_hint(
                    marked[i],
                    &prediction.unwrap_or_else(|| group.join("")),
                    *inferred,
                ));
            } else if let Some(p) = prediction {
                out.push(p)
            } else {
                out.extend_from_slice(group);
                sizes.push(n);
                continue;
            }
            sizes.push(1);
        }
        offset += part.len();
        readings.push((out, sizes));
    }
    Ok(readings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pocket::normalize_fa::marked;

    #[test]
    fn model_links_respect_the_written_stem_and_clock_context() {
        assert_eq!(bind_written("مثل", "mesle".into()), "mesle1");
        assert_eq!(bind_written("روی", "ruye".into()), "ruye1");
        assert_eq!(
            repair_link("کنار", "kenAreye1", false).as_deref(),
            Some("kenAre1")
        );
        for (word, phones) in [
            ("سایه", "sAyeye1"),
            ("ترانه", "tarAneye1"),
            ("کنار", "kenAre1"),
        ] {
            assert_eq!(repair_link(word, phones, false), None);
        }
        assert!(!elapsed_time(&["در", "هشت", "ساعت", "گذشته"], 2));
        assert!(!elapsed_time(&["از", "ماه", "گذشته"], 1));
        assert!(!clock_link(&["نیم", "شب"], 0));
        assert!(!clock_link(&["ساعت", "یک", "وسیله", "است"], 0));
    }

    #[test]
    fn ezafe_follows_context_without_linking_unrelated_words() {
        for (sentence, raw, expected) in [
            ("شب شما بخیر", "Sab", "Sabe1"),
            ("شب شما به خیر", "Sab", "Sabe1"),
            ("صبح شما به‌خیر", "sobh", "sobhe1"),
            ("عصر شما بخیر", "?asre", "?asre1"),
            ("ترانه پنجره از ابی", "tarAne", "tarAneye1"),
            ("ترانه نگران منی را می‌شنویم", "tarAne", "tarAneye1"),
            ("ترانه بعدی", "tarAne", "tarAneye1"),
            ("ترانه روزهای سخت با صدای مرتضی", "tarAne", "tarAneye1"),
            ("ترانه را از رادیو شنیدم", "tarAne", "tarAne"),
            ("ترانه برای شما", "tarAne", "tarAne"),
            ("ترانه خواند", "tarAne", "tarAne"),
            ("شب شما را دیدم", "Sab", "Sab"),
            ("شب بخیر", "Sab", "Sab"),
        ] {
            let words = fa_words(sentence);
            assert_eq!(
                vowel_hint(words[0], raw, implicit_ezafe(&words)),
                expected,
                "{sentence}"
            );
        }
    }

    #[test]
    fn ezafe_spelling_survives_before_names_and_titles() {
        for word in ["ترانهٔ", "ترانۀ", "ترانه‌ی", "ترانه‌یِ", "ترانه"]
        {
            let s = marked(&format!("{word} «پنجره» از ابی."));
            assert_eq!(s, "ترانهِ پنجره از ابی.");
            assert_eq!(vowel_hint(fa_words(&s)[0], "tarAne", false), "tarAneye1");
        }
        assert_eq!(
            marked("خانهٔ من، نامۀ تو و حرف‌های او."),
            "خانهِ من، نامهِ تو و حرف‌های او."
        );
        assert_eq!(
            marked("ترانه‌ای از ابی. ترانه‌سرا، پایه‌یادگیری."),
            "ترانه‌ای از ابی. ترانه‌سرا، پایه‌یادگیری."
        );
        assert_eq!(marked("ترانه، «پنجره»"), "ترانه، پنجره");
        assert_eq!(normalize("خانهٔ من"), "خانه من");
    }

    #[test]
    fn ezafe_is_realized_once_even_when_the_model_omits_its_marker() {
        for (word, raw, expected) in [
            ("شبِ", "Sab", "Sabe1"),
            ("عصرِ", "?asre", "?asre1"),
            ("ساعتِ", "sA?ate", "sA?ate1"),
            ("خانهِ", "xAneye1", "xAneye1"),
            ("ترانهِ", "tarAneye", "tarAneye1"),
            ("سایهِ", "sAye", "sAyeye1"),
            ("قصه‌هایِ", "qessehAye", "qessehAye1"),
            ("موسیقیِ", "musiqi", "musiqiye1"),
            ("خانهِ", "xAne", "xAneye1"),
            ("ماهِ", "mAh", "mAhe1"),
        ] {
            assert_eq!(vowel_hint(word, raw, false), expected, "{word}");
        }
    }

    #[test]
    fn explicit_vowels_win_and_preserve_boundaries() {
        assert_eq!(
            marked("گُل،گِل مَرد مُرد کَرَم کِرِم مُعین مُعَیَّن"),
            "گُل، گِل مَرد مُرد کَرَم کِرِم مُعین مُعَیَّن"
        );
        for (word, reading) in MARKED.iter() {
            assert_eq!(vowel_hint(&marked(word), "xxx", false), *reading);
        }
        assert_eq!(vowel_hint("گُلِ", "gel", false), "gole1");
        assert_eq!(vowel_hint("دِل", "dal", false), "del");
        assert_eq!(vowel_hint("سَدّ", "sod", false), "sadd");
        assert_eq!(vowel_hint("دَرْس", "doros", false), "dars");
    }

    #[test]
    fn station_uses_the_approved_short_vowel() {
        let radio = Request {
            profile: "radio".into(),
            ..Default::default()
        };
        let intro = hints(&radio, &["اینجا", "رادیو", "دورنا", "است"]);
        assert_eq!(intro[2].as_deref(), Some("dornA"));
        assert_eq!(
            hints(&radio, &["رادیو", "درنا"])[1].as_deref(),
            Some("dornA")
        );
    }

    #[test]
    fn joined_number_preserves_following_phones() {
        let mut phones = vec!["bisto".into(), "SeS".into(), "mesr".into()];
        separate_numbers(&["بیست", "و", "شش", "مصر"], &mut phones);
        assert_eq!(phones, ["bist", "?o", "SeS", "mesr"]);
        let mut unrelated = vec!["to".into(), "man".into()];
        separate_numbers(&["تو", "و", "من"], &mut unrelated);
        assert_eq!(unrelated, ["to", "man"]);
    }

    #[test]
    fn two_readings_of_shekar_in_one_sentence() {
        let words: Vec<_> = "شکر خدا برای پخت این کیک شکر کافی داریم"
            .split_whitespace()
            .collect();
        assert_eq!(predict(&words, 0).as_deref(), Some("Sokr"));
        assert_eq!(predict(&words, 6).as_deref(), Some("Sekar"));
    }

    #[test]
    fn disambiguates_news_without_changing_other_meanings() {
        for (sentence, key, expected) in [
            ("پایان جنگ فرسایشی", "جنگ", "jang"),
            ("جنگ شادی برای کودکان", "جنگ", "jong"),
            ("گفتگو با مصر برای صلح", "مصر", "mesr"),
            ("بر نظر خود مصر است", "مصر", "moserr"),
            ("کار را از سر خواهد گرفت", "سر", "sar"),
        ] {
            let words: Vec<_> = sentence.split_whitespace().collect();
            let i = words.iter().position(|w| *w == key).unwrap();
            assert_eq!(predict(&words, i).as_deref(), Some(expected), "{sentence}");
        }
        assert_eq!(
            hints(
                &Request::default(),
                &["برد", "کوپر", "در", "گرو", "آیزنکوت"]
            ),
            ["brad", "kuper", "dar", "gerove1", "?Ayzenkut"].map(|v| Some(v.into()))
        );
        assert_eq!(
            hints(&Request::default(), &["بازی", "را", "برد"]),
            [None, None, None]
        );
    }

    #[test]
    fn war_keeps_the_linking_vowel_before_its_adjective() {
        let req = Request::default();
        let fixed = hints(&req, &["پس", "از", "جنگ", "فرسایشی"]);
        assert_eq!(fixed[2].as_deref(), Some("jange1"));
        assert_eq!(fixed[3].as_deref(), Some("farsAyeSi"));
        assert_eq!(hints(&req, &["جنگ", "شادی"]), [None, None]);
    }

    #[test]
    fn stock_names_and_user_priorities() {
        for (phone, n) in NAME_CUES.iter() {
            assert!(PHRASES.contains(&(n.word.as_str(), phone.as_str())));
            assert!(!n.cue.trim().is_empty());
        }
        for &(k, p) in ARTISTS.iter().chain(PHRASES.iter()) {
            assert_eq!(
                k.split_whitespace().count(),
                p.split_whitespace().count(),
                "{k}"
            );
            assert_eq!(normalize(k), k);
        }
        let mut r = Request::default();
        assert_eq!(hints(&r, &["جورجیا"]), [Some("jorjiyA".into())]);
        assert_eq!(hints(&r, &["معین"]), [None]);
        r.artist = "معین".into();
        assert_eq!(hints(&r, &["معین"]), [Some("mo?in".into())]);
        r.dict = toml::from_str(
            r#"
        [[entry]]
        written="معین"
        phones="moin"
        profile="news"
        "#,
        )
        .unwrap();
        r.dict.validate().unwrap();
        assert_eq!(hints(&r, &["صدای", "معین"])[1].as_deref(), Some("mo?in"));
        r.profile = "news".into();
        assert_eq!(hints(&r, &["صدای", "معین"])[1].as_deref(), Some("moin"));
        assert!(toml::to_string(&Dictionary::default()).unwrap().is_empty());
    }
}
