//! The link scorer shares the word vectors from Ravi's existing encoder.
//! It supplies written vowels, never a second pass through the speech model.
use super::{ERROR, WIDTH, confident};
use serde::Deserialize;
use std::{
    collections::{BTreeSet, HashMap},
    sync::LazyLock,
};

#[derive(Default, Clone)]
pub(crate) struct Decision {
    pub(crate) phone: Option<String>,
    pub(crate) spelling: Option<&'static str>,
    pub(crate) link: bool,
    pub(crate) separate: bool,
}

#[derive(Deserialize)]
struct Head {
    offset: usize,
    spellings: Vec<String>,
}

#[derive(Deserialize)]
struct Spec {
    hidden: usize,
    epsilon: f32,
    margin: f32,
    negative: BTreeSet<String>,
    pairs: HashMap<String, BTreeSet<String>>,
    solid_h: BTreeSet<String>,
    classes: HashMap<String, Head>,
    readings: HashMap<String, HashMap<String, String>>,
}
static SPEC: LazyLock<Spec> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../assets/persian/ravi-context.json"))
        .expect("checked Ravi reading parameters")
});
static VALUES: LazyLock<Vec<f32>> = LazyLock::new(|| {
    include_bytes!("../../assets/persian/ravi-context.bin")
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&b| f32::from_le_bytes(b))
        .collect()
});

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

// Layer normalization, affine projection, GELU and binary logistic output.
// The serialized rows are in training order, followed by the lexical heads.
fn link_probability(features: &[f32; WIDTH]) -> f32 {
    let n = SPEC.hidden;
    let params = &*VALUES;
    let mean = features.iter().sum::<f32>() / WIDTH as f32;
    let variance = features.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / WIDTH as f32;
    let scale = (variance + SPEC.epsilon).sqrt().recip();
    let mut layer = [0.; WIDTH];
    for (i, x) in features.iter().enumerate() {
        layer[i] = (x - mean) * scale * params[i] + params[WIDTH + i];
    }
    let biases = 2 * WIDTH + n * WIDTH;
    let mut logit = params[biases + 2 * n];
    for (j, row) in params[2 * WIDTH..biases]
        .as_chunks::<WIDTH>()
        .0
        .iter()
        .enumerate()
    {
        let x = dot(row, &layer) + params[biases + j];
        let value = 0.5
            * x
            * (1. + (std::f32::consts::FRAC_2_PI.sqrt() * (x + 0.044715 * x.powi(3))).tanh());
        logit += params[biases + n + j] * value;
    }
    1. / (1. + (-logit).exp())
}

pub(super) fn has_head(word: &str) -> bool {
    SPEC.classes.contains_key(word)
}

pub(super) fn score(
    words: &[&str],
    i: usize,
    features: &[f32; WIDTH],
    confidence: f32,
) -> Result<Decision, String> {
    let word = words[i];
    let mut result = Decision::default();
    if let Some(head) = SPEC.classes.get(word) {
        let weights = &VALUES[head.offset..head.offset + head.spellings.len() * (WIDTH + 1)];
        let logits: Vec<_> = weights
            .as_chunks::<{ WIDTH + 1 }>()
            .0
            .iter()
            .map(|row| dot(&row[..WIDTH], features) + row[WIDTH])
            .collect();
        if logits.iter().any(|x| !x.is_finite()) {
            return Err(ERROR.into());
        }
        result.spelling = confident(&logits, SPEC.margin).map(|j| head.spellings[j].as_str());
    }
    if let Some(&next) = words.get(i + 1)
        && eligible(word, next)
    {
        let p = link_probability(features);
        if !p.is_finite() {
            return Err(ERROR.into());
        }
        (result.link, result.separate) = boundary(words, i, p, confidence);
    }
    Ok(result)
}

fn time_adverb(w: &str) -> bool {
    matches!(
        w,
        "امروز" | "دیروز" | "فردا" | "امشب" | "دیشب" | "اکنون" | "حالا" | "هنوز"
    )
}

// A time adverb modifying the predicate starts a new group. Compare
// "قیمت امروز کاهش یافت" with "قیمت امروز طلا را بخوان".
fn boundary(words: &[&str], i: usize, probability: f32, confidence: f32) -> (bool, bool) {
    let word = words[i];
    let next = words[i + 1];
    let verb = matches!(
        &words[i + 2..],
        [
            "اجرا"
                | "برگزار"
                | "منتشر"
                | "لغو"
                | "اعلام"
                | "انجام"
                | "تغییر"
                | "افزایش"
                | "کاهش"
                | "شروع"
                | "تمام"
                | "آغاز"
                | "پایان",
            "شد" | "شدند"
                | "شده"
                | "داد"
                | "یافت"
                | "کرد"
                | "کردند"
                | "نشده"
                | "نشد"
                | "نکرد"
                | "نکردند"
                | "نیافت"
                | "می‌شود"
                | "نمی‌شود"
                | "می‌کند"
                | "می‌یابد"
                | "خواهد"
                | "کرده"
                | "یافته",
            ..
        ] | ["رسید" | "آمد" | "رفت" | "شد" | "بود" | "گفت", ..]
    );
    let role = matches!(
        word,
        "مدیر" | "رئیس" | "وزیر" | "معلم" | "پزشک" | "خبرنگار" | "فرماندار"
    );
    if time_adverb(next) && (verb || role && probability < confidence) {
        return (false, true);
    }
    let pair = SPEC.pairs.get(word).is_some_and(|n| n.contains(next))
        && (!time_adverb(word)
            || i > 0 && matches!(words[i - 1], "قیمت" | "نرخ" | "بازار" | "ارزش"));
    let linked = pair || probability >= confidence;
    (linked, !linked && probability <= 1. - confidence)
}

fn eligible(word: &str, next: &str) -> bool {
    !word.is_empty()
        && !next.is_empty()
        && !SPEC.negative.contains(word)
        && !matches!((word, next), ("فریم", "ریت") | ("های", "های"))
        && !word.ends_with("‌ی")
        && !word.ends_with("های")
        && !matches!(
            next,
            "اش" | "ام"
                | "ات"
                | "اند"
                | "ایم"
                | "اید"
                | "از"
                | "به"
                | "با"
                | "در"
                | "بر"
                | "که"
                | "را"
                | "رو"
                | "و"
                | "یا"
                | "ولی"
                | "باشد"
                | "اما"
                | "برای"
                | "نیز"
                | "هم"
                | "است"
                | "بود"
                | "شد"
                | "نیست"
                | "کرد"
                | "داد"
        )
        && !next.starts_with("می‌")
        && !next.starts_with("نمی‌")
}

pub(crate) fn separate(words: &[&str], decisions: &[Decision], i: usize) -> bool {
    if !decisions[i].separate {
        return false;
    }
    let Some(next) = words.get(i + 1) else {
        return false;
    };
    // Only split the location from the next object if the context model
    // also rejects a link ("از ایران، بنادر این کشور را ..."). Keep
    // "بخشی از منابعِ آبِ این کشور را" together.
    if i > 0
        && words[i - 1] == "از"
        && matches!(
            &words[i + 1..],
            [
                _,
                "این" | "آن",
                "کشور" | "منطقه" | "شهر" | "استان",
                "را",
                ..
            ]
        )
    {
        return true;
    }
    let previous_link = i > 0 && decisions[i - 1].link;
    let next_link = decisions[i + 1].link;
    // A subject followed by a separate object is a common false link.
    // Require an object marker before the next conjunction or preposition.
    let object = words[i + 1..]
        .iter()
        .take_while(|&&w| !matches!(w, "که" | "و" | "اما" | "از" | "به" | "برای" | "در" | "با"))
        .any(|&w| w == "را");
    let temporal = time_adverb(next);
    (temporal && (previous_link || i == 0 || words[i] == "برنامه" || words[i] == "قیمت"))
        || (previous_link && next_link && object)
}

pub(crate) fn alternative(word: &str, phone: &str) -> Option<&'static str> {
    SPEC.readings.get(word)?.get(phone).map(String::as_str)
}

pub(crate) fn linked(word: &str, spelling: &str) -> String {
    if spelling.ends_with(['ِ', 'َ', 'ُ', 'ْ', 'ٔ', 'ۀ']) || word.ends_with("‌ی") || word.ends_with("های")
    {
        return spelling.to_owned();
    }
    if word.ends_with('ه') && !word.ends_with("گاه") && !SPEC.solid_h.contains(word) {
        format!("{spelling}‌ی")
    } else if word.ends_with("ای") && !word.ends_with("‌ای") {
        spelling.to_owned()
    } else if word.ends_with('ا') {
        format!("{spelling}ی")
    } else {
        format!("{spelling}ِ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_shape_and_output_spelling_are_consistent() {
        let mut offset = 2 * WIDTH + SPEC.hidden * (WIDTH + 2) + 1;
        let mut entries: Vec<_> = SPEC.classes.iter().collect();
        entries.sort_by_key(|(_, h)| h.offset);
        for (word, head) in entries {
            assert_eq!(head.offset, offset);
            assert!(head.spellings.len() >= 2);
            for form in &head.spellings {
                assert_eq!(crate::persian::basic(form), *word);
                offset += WIDTH + 1;
            }
        }
        assert_eq!(offset, VALUES.len());
        assert!(VALUES.iter().all(|v| v.is_finite()));
        assert!(SPEC.epsilon > 0. && SPEC.margin > 0.);
    }

    #[test]
    fn link_allomorphs_and_explicit_marks() {
        for (word, written, expected) in [
            ("هزینه", "هزینه", "هزینه‌ی"),
            ("پنجره", "پنجره", "پنجره‌ی"),
            ("ماه", "ماه", "ماهِ"),
            ("دانشگاه", "دانشگاه", "دانشگاهِ"),
            ("دما", "دما", "دمای"),
            ("صدای", "صدای", "صدای"),
            ("خانه‌ی", "خانه‌ی", "خانه‌ی"),
            ("کتاب‌های", "کتاب‌های", "کتاب‌های"),
            ("گل", "گِل", "گِلِ"),
            ("گل", "گُلِ", "گُلِ"),
            ("گل", "گُلْ", "گُلْ"),
        ] {
            assert_eq!(linked(word, written), expected);
        }
    }

    #[test]
    fn weak_evidence_does_not_become_a_forced_link() {
        for next in [
            "و",
            "اما",
            "که",
            "از",
            "را",
            "به",
            "اش",
            "می‌خورد",
            "نمی‌داند",
            "",
        ] {
            assert!(!eligible("کتاب", next));
        }
        assert!(!eligible("فریم", "ریت"));
        assert!(eligible("فریم", "بعدی"));
        let words = ["کتاب", "خواندنی"];
        assert_eq!(boundary(&words, 0, 0.91, 0.94), (false, false));
        assert_eq!(boundary(&words, 0, 0.91, 0.90), (true, false));
        assert!(!boundary(&["امروز", "نفت", "ارزان", "شد"], 0, 0.01, 0.94).0);
    }

    #[test]
    fn predicate_overrides_a_false_link_and_keeps_the_rest_of_the_chain() {
        let change = ["قیمت", "امروز", "کاهش", "یافت"];
        let quote = ["قیمت", "امروز", "طلا", "را", "بخوان"];
        assert_eq!(boundary(&change, 0, 0.99, 0.94), (false, true));
        assert!(boundary(&quote, 0, 0.99, 0.94).0);
        assert!(boundary(&quote, 1, 0.72, 0.94).0);
        let yes = Decision {
            link: true,
            ..Default::default()
        };
        let no = Decision {
            separate: true,
            ..Default::default()
        };
        let spatial = ["از", "ایران", "بنادر", "این", "کشور", "را"];
        let mut boundaries = vec![Decision::default(); spatial.len()];
        boundaries[1] = no.clone();
        assert!(separate(&spatial, &boundaries, 1));
        boundaries[1] = yes.clone();
        assert!(!separate(
            &["از", "منابع", "آب", "این", "کشور", "را"],
            &boundaries,
            1
        ));
        assert!(!eligible("ممیز", "هفت"));
        let links = [
            yes.clone(),
            no,
            yes,
            Decision::default(),
            Decision::default(),
        ];
        assert!(separate(
            &["مدیر", "شرکت", "گزارش", "مالی", "را"],
            &links,
            1
        ));
        assert!(!separate(
            &["مدیر", "شرکت", "گزارش", "مالی", "داد"],
            &links,
            1
        ));
    }
}
