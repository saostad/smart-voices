//! Latin words inside Persian text, converted to Persian spelling so the
//! Persian voice reads them instead of dropping them.
//!
//! Product spellings take priority over the indexed CMUdict readings.
//! Both ship with the offline reader. See training/english/lexicon.py.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::lang::is_arabic_script;

/// ZWNJ (U+200C), joining Persian letter names and word parts.
const ZWNJ: char = '\u{200c}';

/// Result of [`persianize`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Persianized {
    pub text: String,
    /// Latin words that fell through to the approximate rules (original spelling).
    pub approximated: Vec<String>,
    /// True when letters that are neither ASCII nor Arabic-script remain.
    pub skipped: bool,
}

fn word_list() -> &'static HashMap<String, String> {
    static LIST: OnceLock<HashMap<String, String>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut map = HashMap::new();
        for line in include_str!("../assets/latin_fa.tsv").lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut columns = line.split('\t');
            if let (Some(written), Some(persian)) = (columns.next(), columns.next()) {
                map.insert(written.to_string(), persian.to_string());
            }
        }
        map
    })
}

// Count, absolute offsets, and sorted ASCII-tab-UTF8 entries. Search the
// embedded bytes directly, keeping the large dictionary out of the heap.
const ENGLISH: &[u8] = include_bytes!("../assets/persian/english-fa.bin");

fn index_at(i: usize) -> usize {
    let chunk = &ENGLISH[i * 4..][..4];
    u32::from_le_bytes(chunk.try_into().expect("four bytes per offset")) as usize
}

fn entry(i: usize) -> (&'static str, &'static str) {
    str::from_utf8(&ENGLISH[index_at(i + 1)..index_at(i + 2)])
        .expect("valid English pronunciation record")
        .split_once('\t')
        .expect("reading after tab")
}

fn english(key: &str) -> Option<&'static str> {
    let mut low = 0;
    let mut high = index_at(0);
    while low < high {
        let mid = low + (high - low) / 2;
        let (word, reading) = entry(mid);
        match key.cmp(word) {
            std::cmp::Ordering::Less => high = mid,
            std::cmp::Ordering::Greater => low = mid + 1,
            std::cmp::Ordering::Equal => return Some(reading),
        }
    }
    None
}

/// Map from the Persian spelling (second TSV column) to its exact
/// phonemes (third column), in the v2 model's alphabet. A row whose
/// phonemes column is empty has no override (the pronunciation model
/// decides), so it is skipped here.
pub(crate) fn phoneme_overrides() -> &'static HashMap<String, String> {
    static LIST: OnceLock<HashMap<String, String>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut map = HashMap::new();
        for line in include_str!("../assets/latin_fa.tsv").lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut columns = line.split('\t');
            if let (Some(_written), Some(persian), Some(phonemes)) =
                (columns.next(), columns.next(), columns.next())
                && !phonemes.is_empty()
            {
                map.insert(persian.to_string(), phonemes.to_string());
            }
        }
        map
    })
}

fn letter_name(c: char) -> Option<&'static str> {
    Some(match c.to_ascii_uppercase() {
        'A' => "اِی",
        'B' => "بی",
        'C' => "سی",
        'D' => "دی",
        'E' => "ای",
        'F' => "اِف",
        'G' => "جی",
        'H' => "اِیچ",
        'I' => "آی",
        'J' => "جِی",
        'K' => "کی",
        'L' => "اِل",
        'M' => "اِم",
        'N' => "اِن",
        'O' => "او",
        'P' => "پی",
        'Q' => "کیو",
        'R' => "آر",
        'S' => "اِس",
        'T' => "تی",
        'U' => "یو",
        'V' => "وی",
        'W' => "دابلیو",
        'X' => "ایکس",
        'Y' => "وای",
        'Z' => "زد",
        _ => return None,
    })
}

/// True for a consonant letter: not one of the vowels `a e i o u y`.
fn is_consonant(c: char) -> bool {
    c.is_ascii_alphabetic() && !matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y')
}

/// Split a token into parts: a new part starts at a lower→upper change
/// and at the last capital of an upper-case run followed by a lower-case
/// letter (`ChatGPT` → `Chat`,`GPT`; `JSONParser` → `JSON`,`Parser`).
fn split_parts(token: &str) -> Vec<String> {
    let chars: Vec<char> = token.chars().collect();
    let mut parts = Vec::new();
    let mut start = 0usize;
    for i in 1..chars.len() {
        let prev = chars[i - 1];
        let cur = chars[i];
        let lower_to_upper = prev.is_ascii_lowercase() && cur.is_ascii_uppercase();
        let run_last_capital = prev.is_ascii_uppercase()
            && cur.is_ascii_uppercase()
            && chars.get(i + 1).is_some_and(char::is_ascii_lowercase);
        if lower_to_upper || run_last_capital {
            parts.push(chars[start..i].iter().collect());
            start = i;
        }
    }
    parts.push(chars[start..].iter().collect());
    parts
}

/// Letter rule: one letter, all upper-case with at most 5 letters, or no
/// `a e i o u y` in any case.
fn is_letter_spelled(part: &str) -> bool {
    let chars: Vec<char> = part.chars().collect();
    chars.len() == 1
        || (chars.iter().all(|c| c.is_ascii_uppercase()) && chars.len() <= 5)
        || !chars
            .iter()
            .any(|c| matches!(c.to_ascii_lowercase(), 'a' | 'e' | 'i' | 'o' | 'u' | 'y'))
}

fn spell_letters(part: &str) -> String {
    part.chars()
        .filter_map(letter_name)
        .collect::<Vec<_>>()
        .join(&ZWNJ.to_string())
}

/// Convert one part. Returns the Persian text and whether the
/// approximate spelling rules were used.
fn convert_part(part: &str) -> (String, bool) {
    if let Some(persian) = word_list().get(&part.to_lowercase()) {
        return (persian.clone(), false);
    }
    if is_letter_spelled(part) {
        return (spell_letters(part), false);
    }
    let key = part.to_ascii_lowercase();
    if let Some(reading) = english(&key) {
        return (reading.to_owned(), false);
    }
    (spell_by_rules(&key), true)
}

/// Convert one token, first match wins: the word list for the whole
/// token, otherwise its parts joined with ZWNJ.
fn convert_token(token: &str, approximated: &mut Vec<String>) -> String {
    let key = token.to_ascii_lowercase();
    if token.contains('\'') {
        if let Some(reading) = english(&key) {
            return reading.to_owned();
        }
        let plain = token.replace('\'', "");
        if let Some(spelling) = word_list().get(&plain.to_ascii_lowercase()) {
            return spelling.clone();
        }
        if let Some(base) = token.strip_suffix("'s")
            && !base.contains('\'')
        {
            return format!("{}ز", convert_token(base, approximated));
        }
        return convert_token(&plain, approximated);
    }
    if token == "US" {
        return "یو اِس".into();
    }
    if token == "it" || token == "It" {
        return "اِت".into();
    }
    if let Some(persian) = word_list().get(&key) {
        return persian.clone();
    }
    if let Some(base) = token.strip_suffix('s')
        && base.len() > 1
        && base.bytes().all(|c| c.is_ascii_uppercase())
    {
        return format!("{}ز", convert_part(base).0);
    }
    let parts = split_parts(token);
    let mut used_rules = false;
    let mut converted = Vec::with_capacity(parts.len());
    for part in &parts {
        let (text, by_rules) = convert_part(part);
        used_rules |= by_rules;
        converted.push(text);
    }
    if used_rules && !approximated.iter().any(|word| word == token) {
        approximated.push(token.to_string());
    }
    converted.join(&ZWNJ.to_string())
}

// Read the components of an unspaced handle or domain only if the entire
// name is covered. Never guess a word boundary in ordinary prose.
fn identifier(token: &str) -> Option<String> {
    let key = token.to_ascii_lowercase();
    let mut tail = key.as_str();
    let mut words = Vec::new();
    while !tail.is_empty() {
        let part = word_list()
            .keys()
            .filter(|w| tail.starts_with(w.as_str()))
            .max_by_key(|w| w.len())?;
        words.push(word_list()[part].as_str());
        tail = &tail[part.len()..];
    }
    Some(words.join(" "))
}

fn notation(text: &str) -> String {
    use regex::{Captures, Regex};
    use std::sync::LazyLock;
    static QUARTER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b[Qq]([1-4۱-۴١-٤])\b").unwrap());
    static PATH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[a-zA-Z][a-zA-Z0-9_-]*(?:/[a-zA-Z0-9_-]+)+").unwrap());
    static VS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bvs\.?\s+").unwrap());
    static AND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*&\s*").unwrap());
    static ROUTE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bATL\s+(?:to|→|به)\s+FLL\b").unwrap());
    static DAY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(january|february|march|april|may|june|july|august|september|october|november|december)\s+([0-9]{1,2})(?:st|nd|rd|th)\b").unwrap()
    });
    static SLUG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(^|[\s(])(/[-a-zA-Z0-9_]+/)").unwrap());
    static WIFI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bwi[-‑‐]fi\b").unwrap());
    let text = WIFI.replace_all(text, "WiFi");
    let slugs = SLUG.replace_all(&text, |m: &Captures<'_>| {
        format!(
            "{}اِسلَش {} اِسلَش",
            &m[1],
            m[2].trim_matches('/').replace('-', " دَش ")
        )
    });
    let route = ROUTE.replace_all(&slugs, "آتلانتا تا فورت لاتِردِیل");
    let days = DAY.replace_all(&route, "$2 $1");
    let quarters = QUARTER.replace_all(&days, |m: &Captures<'_>| match &m[1] {
        "1" | "۱" | "١" => "کیو وان",
        "2" | "۲" | "٢" => "کیو تو",
        "3" | "۳" | "٣" => "کیو تری",
        _ => "کیو فور",
    });
    let paths = PATH.replace_all(&quarters, |m: &Captures<'_>| {
        if !m[0].contains(['-', '_']) && m[0].matches('/').count() == 1 {
            return m[0].replace('/', " یا ");
        }
        m[0].replace('/', " اِسلَش ").replace('-', " دَش ")
    });
    let versus = VS.replace_all(&paths, "در برابر ");
    AND.replace_all(&versus, " اَند ").into_owned()
}

/// Convert Latin-letter words in `text` to Persian spelling. Everything
/// else is copied as is.
#[must_use]
pub fn persianize(text: &str) -> Persianized {
    convert(text, false)
}

/// A nonbreaking space inside the spoken form records a continuous English
/// phrase until Ravi has decided where to supply Persian linking vowels.
pub(crate) fn for_speech(text: &str) -> Persianized {
    if text.contains('\u{a0}') {
        convert(&text.replace('\u{a0}', " "), true)
    } else {
        convert(text, true)
    }
}

fn convert(text: &str, speech: bool) -> Persianized {
    let prepared = if text.contains(|c: char| c.is_ascii_alphabetic()) {
        notation(text)
    } else {
        text.to_owned()
    };
    let chars: Vec<char> = prepared.chars().collect();
    let mut result = String::with_capacity(text.len());
    let mut approximated: Vec<String> = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index].is_ascii_alphabetic() {
            let start = index;
            let mut token = String::new();
            while index < chars.len() {
                if chars[index].is_ascii_alphabetic() {
                    token.push(chars[index]);
                    index += 1;
                } else if matches!(chars[index], '\'' | '\u{2019}')
                    && !token.is_empty()
                    && chars
                        .get(index + 1)
                        .is_some_and(|c| c.is_ascii_alphabetic())
                {
                    token.push('\'');
                    index += 1;
                } else {
                    break;
                }
            }
            let name = (start > 0 && matches!(chars[start - 1], '@' | '_'))
                || chars[index..].starts_with(&[' ', 'د', 'ا', 'ت', ' '])
                || chars.get(index) == Some(&'_');
            let spoken = if name { identifier(&token) } else { None };
            let converted = spoken.unwrap_or_else(|| convert_token(&token, &mut approximated));
            result.push_str(&converted);
            if speech {
                let mut next = index;
                while matches!(chars.get(next), Some(' ' | '\t')) {
                    next += 1;
                }
                // Keep compounds like text-to-speech together, but leave
                // numeric ranges, paths and punctuation to their own rules.
                if matches!(chars.get(index), Some('-' | '‐' | '‑')) {
                    next += 1;
                }
                if next > index && chars.get(next).is_some_and(char::is_ascii_alphabetic) {
                    result.push('\u{a0}');
                    index = next;
                    continue;
                }
            }
            if chars
                .get(index)
                .is_some_and(|&c| is_arabic_script(c) && c.is_alphabetic())
            {
                result.push(ZWNJ);
            }
        } else {
            match chars[index] {
                '@' if chars.get(index + 1).is_some_and(char::is_ascii_alphabetic) => {
                    result.push_str("اَت ")
                }
                '_' if index > 0 && chars[index - 1].is_ascii_alphanumeric() => {
                    result.push_str(" آندرلاین ")
                }
                '/' if index > 0
                    && !chars[index - 1].is_numeric()
                    && chars.get(index + 1).is_some_and(|c| !c.is_numeric()) =>
                {
                    if !result.ends_with(' ') {
                        result.push(' ');
                    }
                    result.push_str("یا");
                    if chars[index + 1] != ' ' {
                        result.push(' ');
                    }
                }
                _ => result.push(chars[index]),
            }
            index += 1;
        }
    }
    let skipped = result
        .chars()
        .any(|c| c.is_alphabetic() && !c.is_ascii() && !is_arabic_script(c));
    Persianized {
        text: result,
        approximated,
        skipped,
    }
}

fn consonant_text(word: &[char], at: usize) -> String {
    let c = word[at];
    match c {
        'b' => "ب".to_string(),
        'd' => "د".to_string(),
        'f' => "ف".to_string(),
        'h' => "ه".to_string(),
        'j' => "ج".to_string(),
        'k' => "ک".to_string(),
        'l' => "ل".to_string(),
        'm' => "م".to_string(),
        'n' => "ن".to_string(),
        'p' => "پ".to_string(),
        'q' => "ک".to_string(),
        'r' => "ر".to_string(),
        's' => "س".to_string(),
        't' => "ت".to_string(),
        'v' => "و".to_string(),
        'w' => "و".to_string(),
        'x' => "کس".to_string(),
        'z' => "ز".to_string(),
        'c' => {
            if word
                .get(at + 1)
                .is_some_and(|next| matches!(next, 'e' | 'i' | 'y'))
            {
                "س".to_string()
            } else {
                "ک".to_string()
            }
        }
        'g' => {
            // `g` is ج when followed by a word-final `e`, else گ.
            if word.get(at + 1) == Some(&'e') && at + 2 == word.len() {
                "ج".to_string()
            } else {
                "گ".to_string()
            }
        }
        'y' => "ی".to_string(),
        _ => String::new(),
    }
}

fn two_letter_text(pair: &str) -> Option<&'static str> {
    Some(match pair {
        "sh" => "ش",
        "ch" => "چ",
        "th" => "ت",
        "ph" => "ف",
        "ck" => "ک",
        "qu" => "کو",
        "wh" => "و",
        "gh" => "گ",
        "ee" | "ea" | "ie" | "ey" | "ai" | "ay" | "ei" => "ی",
        "oo" | "ou" | "ow" | "oa" => "و",
        "oi" | "oy" => "وی",
        "au" | "aw" => "ا",
        _ => return None,
    })
}

fn is_vowel_pair(pair: &str) -> bool {
    matches!(
        pair,
        "ee" | "ea"
            | "ie"
            | "ey"
            | "ai"
            | "ay"
            | "ei"
            | "oo"
            | "ou"
            | "ow"
            | "oa"
            | "oi"
            | "oy"
            | "au"
            | "aw"
    )
}

/// Approximate Persian spelling of one lower-cased part, left to right,
/// first match at each position. This is the rule function the tests
/// call directly, bypassing the word list.
fn spell_by_rules(word: &str) -> String {
    let chars: Vec<char> = word.chars().collect();
    let n = chars.len();
    let mut out = String::new();
    let mut i = 0usize;
    while i < n {
        let rest: String = chars[i..].iter().collect();
        // Start only: `s` followed by a consonant other than `h`.
        if i == 0 && chars[i] == 's' && n > 1 && is_consonant(chars[1]) && chars[1] != 'h' {
            out.push_str("اس");
            i += 1;
            continue;
        }
        // Endings: the rest of the word is exactly this.
        if rest == "tion" {
            out.push_str("شن");
            break;
        }
        if rest == "sion" {
            out.push_str("ژن");
            break;
        }
        if rest == "ture" {
            out.push_str("چر");
            break;
        }
        if rest == "er" {
            out.push('ر');
            break;
        }
        if rest == "or" {
            out.push_str("ور");
            break;
        }
        if rest == "le" && i > 0 && is_consonant(chars[i - 1]) {
            out.push('ل');
            break;
        }
        if rest == "e" && i > 0 && is_consonant(chars[i - 1]) && n > 2 {
            break;
        }
        if rest == "y" && i > 0 {
            out.push('ی');
            break;
        }
        // Two letters.
        if i + 1 < n {
            let pair: String = chars[i..i + 2].iter().collect();
            if let Some(text) = two_letter_text(&pair) {
                if i == 0 && is_vowel_pair(&pair) && !text.starts_with('ا') {
                    out.push('ا');
                }
                out.push_str(text);
                i += 2;
                continue;
            }
        }
        // A doubled consonant is written once.
        if i + 1 < n && chars[i] == chars[i + 1] && is_consonant(chars[i]) {
            out.push_str(&consonant_text(&chars, i));
            i += 2;
            continue;
        }
        let c = chars[i];
        if is_consonant(c) || c == 'y' && i == 0 {
            out.push_str(&consonant_text(&chars, i));
            i += 1;
            continue;
        }
        // Vowels.
        match (i == 0, i + 1 == n, c) {
            (true, _, 'a') => out.push('ا'),
            (true, _, 'e') => out.push('ا'),
            (true, _, 'i') => out.push_str("ای"),
            (true, _, 'o') => out.push('ا'),
            (true, _, 'u') => out.push('ا'),
            (_, true, 'a') => out.push('ا'),
            (_, true, 'i') => out.push('ی'),
            (_, true, 'o') => out.push('و'),
            (_, true, 'u') => out.push('و'),
            (_, true, 'e') => out.push('ی'),
            (_, _, 'a') => {
                if chars.get(i + 1) == Some(&'r') {
                    out.push('ا');
                } else if i + 2 < n
                    && is_consonant(chars[i + 1])
                    && chars[i + 2] == 'e'
                    && i + 3 == n
                {
                    // Followed by one consonant then a word-final `e`.
                    out.push('ی');
                } else if i + 2 < n
                    && is_consonant(chars[i + 1])
                    && matches!(chars[i + 2], 'a' | 'e' | 'i' | 'o' | 'u' | 'y')
                {
                    out.push('ا');
                }
            }
            (_, _, 'e') => {}
            (_, _, 'i' | 'y') => out.push('ی'),
            (_, _, 'o') => out.push('و'),
            (_, _, 'u') => out.push('ا'),
            _ => {}
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_dictionary_is_sorted_and_includes_the_license() {
        let n = index_at(0);
        assert_eq!(n, 124_075);
        let mut previous = "";
        for i in 0..n {
            let (word, reading) = entry(i);
            assert!(word > previous && word.is_ascii());
            assert!(!reading.is_empty() && reading.chars().all(is_arabic_script));
            previous = word;
        }
        assert!(ENGLISH.ends_with(include_bytes!("../assets/persian/cmudict-LICENSE")));
    }

    #[test]
    fn only_english_phrases_get_a_protected_boundary() {
        for (text, expected) in [
            ("با Battery Life بخوان", "با باتری\u{a0}لایف بخوان"),
            ("یک APIها و APIs", "یک ای‌پی‌آی‌ها و ای‌پی‌آیز"),
            ("Text-to-Speech", "تِکْست\u{a0}تُو\u{a0}اِسپیچ"),
            ("it، IT", "اِت، آی‌تی"),
            ("Wi‑Fi", "وای‌فای"),
            ("we’re", "ویر"),
            ("خانه\u{a0}من", "خانه من"),
            ("AI، PDF", "ای‌آی، پی‌دی‌اف"),
            ("history", "هِستِری"),
            ("natural", "نَچِرَل"),
        ] {
            let out = for_speech(text);
            assert_eq!(out.text, expected, "{text}");
            assert!(out.approximated.is_empty());
        }
    }

    #[test]
    fn use_sounds_instead_of_guessing_from_silent_letters() {
        for (word, reading) in [
            ("Queue", "کیو"),
            ("island", "آیلَند"),
            ("receipt", "رِسیت"),
            ("knee", "نی"),
            ("enough", "اِناف"),
            ("Wi-Fi", "وای‌فای"),
            ("Settings", "سِتینگْز"),
            ("Life", "لایف"),
            ("music", "میوزیک"),
        ] {
            let out = persianize(word);
            assert_eq!(out.text, reading, "{word}");
            assert!(out.approximated.is_empty(), "{word}");
        }
    }

    #[test]
    fn financial_terms_identifiers_and_paths_in_persian() {
        for (src, expected) in [
            ("نرخ Prime و HELOC", "نرخ پِرایم و هیلاک"),
            ("J&F / Home Equity Loan", "جِی اَند اِف یا هوم اِکوئیتی لُون"),
            ("کد XAU، Q1", "کد ایکس اِی یو، کیو وان"),
            ("@goldmarket_llc", "اَت گُلد مارکت آندرلاین اِل اِل سی"),
            ("tools/demo-studio", "تولز اِسلَش دِمو دَش استودیو"),
        ] {
            let out = persianize(src);
            assert_eq!(out.text, expected, "{src}");
            assert!(out.approximated.is_empty());
            assert_eq!(persianize(&out.text).text, out.text);
        }
    }

    #[test]
    fn spelling_rules_only() {
        let cases = [
            ("chat", "چت"),
            ("smart", "اسمارت"),
            ("start", "استارت"),
            ("web", "وب"),
            ("test", "تست"),
            ("link", "لینک"),
            ("google", "گوگل"),
            ("server", "سرور"),
            ("bug", "باگ"),
            ("linux", "لیناکس"),
            ("java", "جاوا"),
            ("name", "نیم"),
            ("phone", "فون"),
            ("error", "ارور"),
            ("update", "اپدیت"),
            ("cluster", "کلاستر"),
            ("page", "پیج"),
            ("book", "بوک"),
            ("team", "تیم"),
            ("cloud", "کلود"),
            ("city", "سیتی"),
            ("each", "ایچ"),
        ];
        for (input, expected) in cases {
            assert_eq!(spell_by_rules(input), expected, "rule spelling of {input}");
        }
    }

    #[test]
    fn persianize_whole_text() {
        assert_eq!(persianize("فایل PDF را").text, "فایل پی‌دی‌اف را");
        assert_eq!(persianize("ChatGPT").text, "چت‌جی‌پی‌تی");
        assert_eq!(persianize("VS Code").text, "وی‌اس کد");
        assert_eq!(persianize("iPhone").text, "آیفون");
        assert_eq!(persianize("APIها").text, "ای‌پی‌آی‌ها");
    }

    #[test]
    fn persianize_leaves_persian_and_reports() {
        let plain = persianize("سلام دنیا، این یک متن فارسی است.");
        assert_eq!(plain.text, "سلام دنیا، این یک متن فارسی است.");
        assert!(plain.approximated.is_empty(), "{plain:?}");
        assert!(!plain.skipped, "{plain:?}");

        let skipped = persianize("سلام Привет");
        assert!(skipped.skipped, "{skipped:?}");

        // A word-list word is not approximated; a rules word is, once.
        let mixed = persianize("code clusternovax clusternovax");
        assert_eq!(
            mixed.text,
            format!("کد {0} {0}", spell_by_rules("clusternovax"))
        );
        assert_eq!(mixed.approximated, vec!["clusternovax".to_string()]);
    }

    #[test]
    fn phoneme_overrides_map_persian_to_phonemes() {
        let overrides = phoneme_overrides();
        assert_eq!(overrides.get("اکسل").map(String::as_str), Some("?eksel"));
        assert_eq!(overrides.get("گوگل").map(String::as_str), Some("gugel"));
        assert_eq!(overrides.get("فرم‌ور").map(String::as_str), Some("fermver"));
        // Spellings that are ordinary Persian words have an empty
        // phonemes column, so they get no override.
        for persian in [
            "نود",
            "شیر",
            "منو",
            "دومین",
            "گو",
            "نت",
            "ارگ",
            "ورد",
            "سرور",
            "پست",
            "رم",
            "کابل",
            "گیت",
            "پرو",
            "پلی",
            "کش",
            "راست",
        ] {
            assert!(
                !overrides.contains_key(persian),
                "{persian} must have no phoneme override"
            );
        }
    }

    #[test]
    fn word_list_table_is_well_formed() {
        let mut keys: Vec<&str> = Vec::new();
        for (line_no, line) in include_str!("../assets/latin_fa.tsv").lines().enumerate() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let columns: Vec<&str> = line.split('\t').collect();
            assert_eq!(
                columns.len(),
                3,
                "line {} must have three columns: {line}",
                line_no + 1
            );
            let (written, persian, phonemes) = (columns[0], columns[1], columns[2]);
            assert!(
                !written.is_empty()
                    && written
                        .chars()
                        .all(|c| c.is_ascii_lowercase() && c.is_ascii_alphabetic()),
                "line {} key is not lower-case ASCII letters: {written}",
                line_no + 1
            );
            assert!(
                !persian.is_empty()
                    && persian
                        .chars()
                        .all(|c| is_arabic_script(c) || c == ' ' || c == ZWNJ),
                "line {} value has a char outside Persian letters, ZWNJ and spaces: {persian}",
                line_no + 1
            );
            const ALPHABET: &str = "aeoAiubptsjChxdzrSqfkglmnvy?;";
            // The phonemes column may be empty (no override); when it
            // is present it must use only the v2 alphabet.
            assert!(
                phonemes.chars().all(|c| c != ' ' && ALPHABET.contains(c)),
                "line {} phonemes use a char outside the v2 alphabet: {phonemes}",
                line_no + 1
            );
            // No syllable starts with two consonants (except `pro`/`br`,
            // which the model knows) and no four consonants in a row.
            let is_consonant = |c: char| !matches!(c, 'a' | 'e' | 'o' | 'A' | 'i' | 'u');
            let chars: Vec<char> = phonemes.chars().collect();
            assert!(
                chars.len() < 2
                    || !is_consonant(chars[0])
                    || !is_consonant(chars[1])
                    || phonemes.starts_with("pro")
                    || phonemes.starts_with("br"),
                "line {} phonemes start with two consonants: {phonemes}",
                line_no + 1
            );
            assert!(
                !chars.windows(4).any(|w| w.iter().all(|&c| is_consonant(c))),
                "line {} phonemes have four consonants in a row: {phonemes}",
                line_no + 1
            );
            keys.push(written);
        }
        // Two rows with the same Persian spelling have the same phonemes.
        let mut by_persian: std::collections::HashMap<&str, &str> =
            std::collections::HashMap::new();
        for line in include_str!("../assets/latin_fa.tsv").lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let columns: Vec<&str> = line.split('\t').collect();
            if let Some(previous) = by_persian.insert(columns[1], columns[2]) {
                assert_eq!(previous, columns[2], "duplicate Persian spelling");
            }
        }
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        assert_eq!(keys, sorted, "word list keys are not sorted");
        sorted.dedup();
        assert_eq!(keys.len(), sorted.len(), "word list has duplicate keys");
        assert!(
            keys.len() >= 450,
            "word list lost entries, has {}",
            keys.len()
        );
    }
}
