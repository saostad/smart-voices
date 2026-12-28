//! Pokka Ravi's written readings and pre-playback voice check, shared by both readers.
use crate::pocket::{
    normalize_fa::{fold_digit, numbers_to_words},
    settings::PocketSettings,
};
use regex::{Captures, Regex};
use std::sync::LazyLock;

// Keep spelling, punctuation and explicit short vowels. The phone and desktop
// may deliver the two sides of a full stop in separate synthesis requests.
pub(super) fn prepare(input: &str, mini: bool) -> String {
    static CLOCK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\bساعتِ?\s*[،,]?\s+(یک|دو|سه|چهار|پنج|شش|هفت|هشت|نُ?ه|دَ?ه|یازده|دوازده|سیزده|چهارده|پانزده|شانزده|هفده|هجده|نوزده|بیست)(ِ?)\b"
        )
        .expect("valid Ravi clock pattern")
    });
    static HM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(ساعتِ?\s+)([01]?[0-9]|2[0-3]):([0-5][0-9])\b").unwrap());
    static MEASURE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bنُ?ه (درجه|درصد|دقیقه)\b").unwrap());
    static FRACTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bنه و (ربع|نیم)\b").unwrap());
    static EZAFE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(بیشینه|کمینه|درجه)ٔ (\S)").unwrap());
    static TEMP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(بیشینه|کمینه) (دما(?:ی)?|دمایِ)\b").unwrap());
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+([،,.!?؟؛:])").unwrap());
    static ARTIST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(صدای|شنیدید، از|ترانه‌ای از|آهنگی از) ابی\b").unwrap());
    static ROAD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(از جاده‌های آب[‌ ]?گرفته،? عبور نکنید)(?:\.|$)").unwrap());
    let raw: String = input.chars().map(fold_digit).collect();
    let mut text = if raw.contains(|c: char| c.is_ascii_digit()) {
        let t = HM.replace_all(&raw, |m: &Captures<'_>| {
            let h = m[2].trim_start_matches('0');
            let h = if h.is_empty() { "صفر" } else { h };
            let suffix = match &m[3] {
                "00" => String::new(),
                "15" => " و ربع".into(),
                "30" => " و نیم".into(),
                n => format!(" و {} دقیقه", n.trim_start_matches('0')),
            };
            format!("{}{h}{suffix}", &m[1])
        });
        let words = numbers_to_words(
            &t.replace('٬', "")
                .replace('٫', ".")
                .replace(['٪', '%'], " درصد "),
        );
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        END.replace_all(&words, "$1").into_owned()
    } else {
        raw
    };
    text = CLOCK
        .replace_all(&text, |m: &Captures<'_>| {
            let hour = match &m[1] {
                "نه" => "نُه",
                "ده" => "دَه",
                v => v,
            };
            format!("ساعتِ {hour}{}", &m[2])
        })
        .into_owned();
    text = text
        .replace("ساعتِ دوِ ", "ساعتِ دو ")
        .replace("بعدازظهر", "بعد از ظهر");
    text = if mini {
        text.replace("بعد از ظهر", "بَعْد از ظُهر")
    } else {
        text.replace("ساعتِ دو بعد از ظهر", "ساعتِ دو بَعد از ظهر")
    }
    .replace("، به وقت آتلانتا", " به وقتِ آتلانتا");
    text = FRACTION.replace_all(&text, "نُه و $1").into_owned();
    text = MEASURE.replace_all(&text, "نُهْ $1").into_owned();
    text = EZAFE.replace_all(&text, "$1‌ی $2").into_owned();
    text = TEMP.replace_all(&text, "$1‌ی $2").into_owned();
    text = text
        .replace("دمای آتلانتا، ", "دمای آتلانتا ")
        .replace("دما نُهْ درجه", "دما، نُهْ درجه")
        .replace("هشدار ", "هشدارِ ")
        .replace("صادر شده، از جاده‌های", "صادر شده. از جاده‌های")
        .replace("برقرار است، از جاده‌های", "برقرار است. از جاده‌های");
    let text = ARTIST
        .replace_all(&text, "$1 اِبّی")
        .replace("سیاوش قمیشی", "سیاوش قُمیشی");
    ROAD.replace_all(&text, "$1!")
        .replace("آب‌گرفته، عبور نکنید!", "آب‌گرفته عبور نکنید!")
}

pub(super) fn before_advice(piece: &str) -> bool {
    let t = piece.trim_end();
    t.ends_with("صادر شده.") || (t.contains("هشدارِ ") && t.ends_with("برقرار است."))
}

// Candidate selection varies punctuation, never the words. Standalone
// fragments sometimes repeat through EOS with a terminal full stop.
pub(super) fn candidate(piece: &str, index: usize) -> std::borrow::Cow<'_, str> {
    let stem = piece.trim_end_matches(['.', '!', '،', '؛']);
    match index {
        0 => piece.into(),
        1 if !piece.ends_with(['?', '؟']) => format!("{stem}؛").into(),
        _ if piece.contains(['،', ',']) => piece.replace(['،', ','], "").into(),
        _ if !piece.ends_with(['?', '؟']) => format!("{stem}!").into(),
        _ => piece.into(),
    }
}

// Dorna's 50 ms autocorrelation frame, 10 ms hop. Only sustained voiced
// changes count. Keep this analysis off the playback stream.
pub(super) fn pitch_outlier(pcm: &[f32], rate: usize, s: &PocketSettings) -> bool {
    let stride = (rate as f64 / 8000.).round().max(1.) as usize;
    let sr = rate as f64 / stride as f64;
    let low = (sr / 360.).round() as usize;
    let high = (sr / 60.).round() as usize;
    let hop = (sr / 100.).round() as usize;
    let width = 3 * high;
    if low == 0 || hop == 0 || pcm.len() < width * stride {
        return false;
    }
    let span = (s.ravi_pitch_ms as f64 * sr / (1000. * hop as f64)).round() as usize;
    let mono: Vec<_> = pcm
        .chunks_exact(stride)
        .map(|v| v.iter().sum::<f32>() / stride as f32)
        .collect();
    if span == 0 || mono.len() < width + hop * (span - 1) {
        return false;
    }
    let mut frame = vec![0f32; width];
    let mut corr = vec![0f32; high + 1];
    let mut window = vec![0i8; span];
    let (mut voiced, mut elevated) = (0usize, 0usize);
    for (i, chunk) in mono.windows(width).step_by(hop).enumerate() {
        let mean = chunk.iter().sum::<f32>() / width as f32;
        for (dst, v) in frame.iter_mut().zip(chunk) {
            *dst = *v - mean;
        }
        for lag in std::iter::once(0).chain(low - 1..=high) {
            corr[lag] = frame[..width - lag]
                .iter()
                .zip(&frame[lag..])
                .map(|(a, b)| a * b)
                .sum();
        }
        let mut best = 0;
        let mut peak = corr[0] * s.ravi_periodicity as f32 / 100.;
        for j in low..high {
            if corr[j] >= corr[j - 1] && corr[j] > corr[j + 1] && corr[j] > peak {
                peak = corr[j];
                best = j;
            }
        }
        let sample = if best == 0 {
            0
        } else if sr / best as f64 > s.ravi_pitch_hz as f64 {
            1
        } else {
            -1
        };
        let old = std::mem::replace(&mut window[i % span], sample);
        voiced = voiced + usize::from(sample != 0) - usize::from(old != 0);
        elevated = elevated + usize::from(sample > 0) - usize::from(old > 0);
        if i + 1 >= span && voiced * 100 >= s.ravi_voiced * span && elevated * 2 > voiced {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn linking_and_numbers_keep_their_meaning() {
        for (raw, marked) in [
            ("ساعت، دوِ بعدازظهر", "ساعتِ دو بَعد از ظهر"),
            (
                "خبرهای ساعت ۹:۳۰ به وقت آتلانتا.",
                "خبرهای ساعتِ نُه و نیم به وقت آتلانتا.",
            ),
            ("ساعت ٠٢:٠٥", "ساعتِ دو و پنج دقیقه"),
            ("ساعت نهِ شب", "ساعتِ نُهِ شب"),
            (
                "بیشینهٔ دما ۴۵ درجهٔ فارنهایت است.",
                "بیشینه‌ی دما چهل و پنج درجه‌ی فارنهایت است.",
            ),
            (
                "امروز بیشینه دما، نه درجه کمتر است.",
                "امروز بیشینه‌ی دما، نُهْ درجه کمتر است.",
            ),
            ("کمینهٔ دما ۹ درجه است.", "کمینه‌ی دما، نُهْ درجه است."),
            ("۵۹ درصد", "پنجاه و نُهْ درصد"),
            (
                "نه، ساعت دیواری نه. نَه درجه.",
                "نه، ساعت دیواری نه. نَه درجه.",
            ),
            (
                "هشدار سیل صادر شده. از جاده‌های آب‌گرفته عبور نکنید.",
                "هشدارِ سیل صادر شده. از جاده‌های آب‌گرفته عبور نکنید!",
            ),
        ] {
            assert_eq!(prepare(raw, false), marked);
            assert_eq!(prepare(marked, false), marked);
        }
        assert_eq!(prepare("ساعت ۲ بعدازظهر", true), "ساعتِ دو بَعْد از ظُهر");
        assert_eq!(prepare("ساعت ۳ بعد از ظهر", true), "ساعتِ سه بَعْد از ظُهر");
        assert!(before_advice("هشدارِ سیل صادر شده."));
        assert!(!before_advice("هشدارِ سیل صادر شده،"));
    }
    #[test]
    fn alternate_takes_do_not_join_sentences_or_drop_words() {
        assert_eq!(candidate("سلام.", 1), "سلام؛");
        assert_eq!(candidate("آیا رفت؟", 1), "آیا رفت؟");
        assert_eq!(candidate("صبر کن، می‌رسم.", 2), "صبر کن می‌رسم.");
        assert_eq!(
            prepare("از جاده‌های آب‌گرفته، عبور نکنید.", false),
            "از جاده‌های آب‌گرفته عبور نکنید!"
        );
        assert_eq!(
            prepare("با صدای ابی و سیاوش قمیشی", false),
            "با صدای اِبّی و سیاوش قُمیشی"
        );
    }

    #[test]
    fn detects_a_late_pitch_jump_but_not_a_short_accent() {
        let rate = 24000usize;
        let tone = |hz: f32| {
            (0..rate)
                .map(|i| (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin())
                .collect::<Vec<_>>()
        };
        let (low, high) = (tone(115.), tone(220.));
        let s = PocketSettings::default();
        assert!(!pitch_outlier(&vec![0.; rate], rate, &s));
        assert!(!pitch_outlier(
            &[&low[..], &high[..rate / 10], &low[..]].concat(),
            rate,
            &s
        ));
        assert!(pitch_outlier(&[low, high].concat(), rate, &s));
    }
}
