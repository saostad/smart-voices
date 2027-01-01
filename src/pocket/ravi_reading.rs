//! Pokka Ravi's written readings and pre-playback voice check, shared by both readers.
use crate::pocket::{
    normalize_fa::{
        GREGORIAN_MONTHS, JALALI_MONTHS, fold_digit, number_to_words, numbers_to_words,
    },
    settings::PocketSettings,
};
use regex::{Captures, Regex};
use std::sync::LazyLock;

// Match calendar days before expanding arbitrary digit runs. Otherwise the
// last word of a year or a larger number can look like a day on its own.
fn calendar_dates(raw: &str) -> std::borrow::Cow<'_, str> {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        let months = JALALI_MONTHS
            .iter()
            .chain(&GREGORIAN_MONTHS)
            .copied()
            .collect::<Vec<_>>()
            .join("|");
        let days = (1..=31)
            .map(|n| number_to_words(n).replace(' ', r"\s+"))
            .collect::<Vec<_>>()
            .join("|");
        Regex::new(&format!(
            r"\b(?:(0?[1-9]|[12][0-9]|3[01])[\s‌]*|((?:{days})(?:‌?ام|م)?|اول|دوم|سوم|بیست\s+و\s+سوم|هَفت|نُه|دَه)[\s‌]+)({months}|دي|دِی|جولای|آگوست|اردی‌بهشت)((?:‌?ماه)?ِ?)\b"
        )).expect("valid calendar day and month")
    });
    DATE.replace_all(raw, |m: &Captures<'_>| {
        let found = m.get(0).unwrap();
        let before = &raw[..found.start()];
        let after = &raw[found.end()..];
        let next = after.split_whitespace().next().unwrap_or_default();
        // A decimal fraction, a count of shots or a count of stamps isn't a date.
        if before
            .strip_suffix(['.', '٫', ':', '/'])
            .is_some_and(|s| s.ends_with(|c: char| c.is_ascii_digit()))
            || (&m[3] == "تیر"
                && matches!(next, "شلیک" | "خورد" | "هوایی" | "جنگی" | "مشقی" | "پرتاب"))
            || (&m[3] == "مهر" && matches!(next, "زد" | "زدند" | "رسمی" | "لاستیکی"))
        {
            return found.as_str().to_owned();
        }
        let day = if let Some(d) = m.get(1) {
            number_to_words(d.as_str().parse().expect("one or two ASCII digits"))
        } else {
            m[2].split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let unit = day.rsplit(' ').next().expect("matched day");
        let tens = &day[..day.len() - unit.len()];
        let linked = match unit {
            "دو" | "سه" => format!("{unit}‌ی"),
            "هفت" => "هَفتِ".into(),
            "نه" => "نُهِ".into(),
            "ده" => "دَهِ".into(),
            _ => format!("{unit}ِ"),
        };
        let month = match &m[3] {
            "دي" => "دی",
            name => name,
        };
        let suffix = &m[4];
        format!("{tens}{linked} {month}{suffix}")
    })
}

fn ports(text: &str) -> std::borrow::Cow<'_, str> {
    static PORTS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\bبنادر(ِ|‌?(?:مان|تان|شان|ها(?:ی)?))?\b").expect("valid port inflections")
    });
    PORTS.replace_all(text, |m: &Captures<'_>| {
        let tail = &text[m.get(0).unwrap().end()..];
        let suffix = match m.get(1) {
            Some(s) => s.as_str(),
            None if tail.starts_with(char::is_whitespace)
                && matches!(
                    tail.split_whitespace().next(),
                    Some("این" | "آن" | "کشور" | "ایران" | "شمال" | "جنوب" | "شرق" | "غرب")
                ) =>
            {
                "ِ"
            }
            None => "",
        };
        format!("بَنادِر{suffix}")
    })
}

// A separated plural suffix belongs to its stem. If it reaches the
// boundary classifier as a second word, "خانه های" can become "خانه‌ی های".
fn join_plurals(text: &str) -> std::borrow::Cow<'_, str> {
    static PLURAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b([\p{Arabic}‌َُِّْ]+)[ \t]+(ها(?:ی(?:ی|م|ت|ش|مان|تان|شان)?)?)\b")
            .expect("valid Persian plural suffixes")
    });
    PLURAL.replace_all(text, |m: &Captures<'_>| {
        let stem = &m[1];
        if !stem.ends_with(crate::pocket::normalize_fa::is_persian_letter)
            || matches!(
                stem,
                "ها" | "های" | "و" | "با" | "در" | "از" | "به" | "که" | "یا" | "را"
            )
        {
            return m[0].to_owned();
        }
        format!("{stem}‌{}", &m[2])
    })
}

// Unpunctuated news often runs an attribution straight into its subject.
// Limit the pause to known outlets at a sentence opening. An adjoining
// preposition or conjunction can still belong to the attribution.
fn news_source(text: &str) -> std::borrow::Cow<'_, str> {
    static SOURCE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)(^|[.!؟][ \t]+)به گزارشِ? (بلومبرگ|رویترز|ایرنا|ایسنا|ایلنا|آسوشیتدپرس|یورونیوز)\b")
            .expect("valid news attribution")
    });
    SOURCE.replace_all(text, |m: &Captures<'_>| {
        let tail = &text[m.get(0).unwrap().end()..];
        let next = tail.trim_start_matches([' ', '\t']);
        let pause = next.starts_with(crate::pocket::normalize_fa::is_persian_letter)
            && !matches!(
                next.split_whitespace().next(),
                Some(
                    "و" | "از"
                        | "در"
                        | "که"
                        | "برای"
                        | "به"
                        | "درباره"
                        | "درباره‌ی"
                        | "را"
                        | "اشاره"
                )
            );
        format!(
            "{}به گزارشِ {}{}",
            &m[1],
            &m[2],
            if pause { "،" } else { "" }
        )
    })
}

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
    // A percentage in a parenthetical aside can recur in the next
    // clause of a long Ravi take. Finish that take at the closing bracket.
    static RATE_ASIDE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[ \t]*[(（]([^()（）\n]*\d\s*[٪%][^()（）\n]*)[)）][،,]?").unwrap()
    });
    let input = RATE_ASIDE.replace_all(input, |m: &Captures<'_>| {
        let tail = &input[m.get(0).unwrap().end()..];
        if tail
            .trim_start()
            .starts_with(['.', '!', '؟', '?', '؛', ':'])
            || tail.trim().is_empty()
        {
            m[0].to_owned()
        } else {
            format!(
                "، {}.{}",
                m[1].trim(),
                if tail.starts_with(char::is_whitespace) {
                    ""
                } else {
                    " "
                }
            )
        }
    });
    // A light-verb construction ("هشدار داد") is not a noun phrase.
    static WARN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\bهشدار\s+((?:ن?می‌?)?(?:داد|ده|داده|دهم|دهد|دهیم|دهید|دهند|دادم|دادی|دادیم|دادید|دادند|دادن)|بدهد|بدهند|بدهید|را|رو)\b").unwrap()
    });
    let input = join_plurals(&input);
    let input = news_source(&input);
    let input = WARN.replace_all(&input, "هُشدار $1");
    let input = crate::pocket::normalize_fa::ravi_cues(&input);
    let raw: String = input.chars().map(fold_digit).collect();
    let raw = calendar_dates(&raw);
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
        // Keep the nonbreaking spaces that protect an embedded English phrase.
        let words = words.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
        END.replace_all(&words, "$1").into_owned()
    } else {
        raw.into_owned()
    };
    text = ports(&text).into_owned();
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
        // Mini can drop the ر when this plural starts a new phrase.
        static FORCES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bنیروهای\b").unwrap());
        FORCES
            .replace_all(&text, "نیرو‌های")
            .replace("بعد از ظهر", "بَعْد از ظُهر")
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
        .replace("هشدار سیل", "هشدارِ سیل")
        .replace("صادر شده، از جاده‌های", "صادر شده. از جاده‌های")
        .replace("برقرار است، از جاده‌های", "برقرار است. از جاده‌های");
    let text = ARTIST
        .replace_all(&text, "$1 اِبّی")
        .replace("سیاوش قمیشی", "سیاوش قُمیشی");
    ROAD.replace_all(&text, "$1!")
        .replace("آب‌گرفته، عبور نکنید!", "آب‌گرفته عبور نکنید!")
}

/// Split near the midpoint, preferring punctuation to clause boundaries.
/// Never cut on a bare conjunction inside a name, date or number.
pub(super) fn phrase_break(text: &str, target: usize) -> Option<(&str, &str)> {
    if target == 0 || text.len() <= target {
        return None;
    }
    let len = text.chars().count();
    if len <= target {
        return None;
    }
    let middle = len / 2;
    let mut best = None;
    let mut before = "";
    let mut at = 0;
    let mut chars = 0;
    for word in text.split_whitespace() {
        let gap = text[at..].find(word)?;
        let start = at + gap;
        let next = chars + text[at..start].chars().count();
        if chars >= middle / 2 && len - next >= middle / 2 {
            let punct = before.ends_with(['،', ',', '؛', ';', ':', '؟', '!']);
            let clause = matches!(
                word,
                "که" | "چون"
                    | "اما"
                    | "ولی"
                    | "زیرا"
                    | "اگر"
                    | "بنابراین"
                    | "هرچند"
                    | "همچنین"
            ) || (word == "و"
                && matches!(
                    before,
                    "دارند" | "دارد" | "است" | "بود" | "شد" | "کرد" | "می‌کند" | "می‌کنند"
                ));
            if punct || clause {
                let candidate = (!punct, chars.abs_diff(middle), at, start);
                if best.is_none_or(|b| candidate < b) {
                    best = Some(candidate);
                }
            }
        }
        at = start + word.len();
        chars = next + word.chars().count();
        before = word;
    }
    best.map(|(_, _, end, start)| (&text[..end], &text[start..]))
}

// A rejected take has emitted nothing. Re-plan only that span and keep
// its neighbours in order. Every split strictly reduces the word count.
pub(super) fn shorter(piece: &str) -> Option<(&str, &str)> {
    let middle = piece.len() / 2;
    let words: Vec<_> = piece
        .split_whitespace()
        .filter(|w| w.chars().any(char::is_alphanumeric))
        .collect();
    let mut at = 0;
    let mut best = None;
    let mut distance = usize::MAX;
    for pair in words.windows(2) {
        at += piece[at..].find(pair[0])? + pair[0].len();
        let delta = at.abs_diff(middle);
        let clause = pair[0].ends_with(['،', ',', '؛', ':', '—']);
        // Prefer clause boundaries near the middle. Avoid breaking an
        // ezafe pair or leaving a conjunction alone at a cut.
        let linked = pair[0].ends_with('ِ') || matches!(pair[0], "و" | "یا" | "از" | "به" | "در");
        let score = if linked {
            delta + piece.len()
        } else if clause {
            delta / 2
        } else {
            delta
        };
        if score < distance {
            distance = score;
            best = Some(at);
        }
    }
    best.map(|i| (piece[..i].trim(), piece[i..].trim()))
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
    fn warning_verbs_and_time_adverbs_do_not_force_a_link() {
        for text in [
            "هشدار داد",
            "هشدار می‌دهد",
            "هشدار دادند",
            "هشدار داده بود",
            "هشدار را بخوان",
        ] {
            let result = prepare(text, false);
            assert_eq!(result, text.replacen("هشدار", "هُشدار", 1));
            assert_eq!(prepare(&result, false), result);
        }
        for text in [
            "قیمت امروز تغییر کرد",
            "هشدارِ تو",
            "هُشدارِ سیل",
            "هشدار، سپس توضیح",
        ] {
            assert_eq!(prepare(text, false), text);
        }
    }

    #[test]
    fn rate_asides_end_before_an_unrelated_clause() {
        let spoken = prepare("وام (الان ۷.۲۱٪)، سپس بازار را بررسی کن.", false);
        assert_eq!(
            spoken,
            "وام، الان هفت مُمَیِّز بیست و یک دَرصَد. سپس بازار را بررسی کن."
        );
        assert_eq!(
            prepare("وام (۷.۲۱٪).", false),
            "وام، هفت مُمَیِّز بیست و یک دَرصَد."
        );
    }

    #[test]
    fn phrases_preserve_quotes_compound_numbers_and_names() {
        let lead = "خبرنگار از برنامه‌های بلندمدت این شرکت برای معرفی یک محصول تازه گفت:";
        let quote = "«هنوز اطلاعات دقیقی از هزینه‌ها و زمان عرضه در اختیار ما قرار نگرفته است.»";
        let text = format!("{lead} {quote}");
        assert_eq!(phrase_break(&text, 120), Some((lead, quote)));
        assert_eq!(phrase_break(&text, 0), None);
        assert_eq!(phrase_break(&text, text.chars().count()), None);
        let a = "بازدیدکنندگان امسال فرصت بیشتری برای دیدن نمایشگاه دارند";
        let b = "و بسیاری برای نخستین بار به این شهر سفر می‌کنند.";
        assert_eq!(phrase_break(&format!("{a} {b}"), 90), Some((a, b)));
        for text in [
            "تعداد بازدیدکنندگان در سال گذشته بیست و چهار هزار و سیصد و پنجاه نفر اعلام شد.",
            "در این صفحه فاصلهٔ بین دو سمت راست و چپ تصویر برای چاپ روی کاغذ تنظیم می‌شود.",
            "او گفت: بسیاری از مردم امروز دستگاه‌های ساخت شرکت‌های گوناگون را با دقت بررسی می‌کنند.",
        ] {
            assert_eq!(phrase_break(text, 60), None);
        }
    }

    #[test]
    fn shorter_takes_do_not_lose_or_repeat_words() {
        for text in [
            "تولید و فروش، از ابتدای هفته",
            "قیمتِ طلا و نقره",
            "سه کلمه دیگر",
            "صبح، فردا",
        ] {
            let (a, b) = shorter(text).unwrap();
            assert_eq!(format!("{a} {b}"), text);
            assert!(!a.is_empty() && !b.is_empty());
        }
        assert_eq!(shorter("یک"), None);
        assert_eq!(shorter("یک ..."), None);
        assert_eq!(shorter("قیمتِ طلا و نقره"), Some(("قیمتِ طلا", "و نقره")));
    }

    #[test]
    fn detached_suffixes_and_report_sources_are_not_extra_noun_phrases() {
        let lead = "به گزارش بلومبرگ نیروهای آمریکایی";
        assert_eq!(prepare(lead, true), "به گزارشِ بلومبرگ، نیرو‌های آمریکایی");
        assert_eq!(prepare(lead, false), "به گزارشِ بلومبرگ، نیروهای آمریکایی");
        assert_eq!(prepare("نیروهای امداد", false), "نیروهای امداد");
        assert_eq!(prepare("نیرُوهای امداد", true), "نیرُوهای امداد");
        for (text, expected) in [
            (
                "محموله های خود را منتقل کنند.",
                "محموله‌های خود را منتقل کنند.",
            ),
            ("گُل ها و خانه هایشان", "گُل‌ها و خانه‌هایشان"),
            ("نام    هایی که", "نام‌هایی که"),
            ("تیم‌ها و فایل‌های من", "تیم‌ها و فایل‌های من"),
            ("نام ها، ها؟", "نام‌ها، ها؟"),
            ("مراحل دویدن", "مَراحل دویدن"),
            ("از بنادر این کشور گذشت", "از بَنادِرِ این کشور گذشت"),
            ("دوربین روشن فریم‌ریت", "دوربین روشن، فْرِیْم‌رِیْت"),
            ("با های و هوی", "با های و هوی"),
            ("های های گریه کرد", "های های گریه کرد"),
            ("خبر\nهای", "خبر\nهای"),
            ("الگوی هایپرمارکت", "الگوی هایپرمارکت"),
            ("به گزارش رویترز، امروز", "به گزارشِ رویترز، امروز"),
            ("به گزارش ایرنا و ایسنا", "به گزارشِ ایرنا و ایسنا"),
            (
                "او به گزارش ماهانه اشاره کرد.",
                "او به گزارش ماهانه اشاره کرد.",
            ),
            (
                "به گزارش بلومبرگ از بازار نگاه کن.",
                "به گزارشِ بلومبرگ از بازار نگاه کن.",
            ),
        ] {
            for mini in [false, true] {
                assert_eq!(prepare(text, mini), expected, "{text}");
                assert_eq!(prepare(expected, mini), expected, "{expected}");
            }
        }
    }

    #[test]
    fn news_readings_keep_the_vowel_and_link_the_day_to_the_month() {
        for (plain, expected) in [
            ("ایران بنادر این کشور را", "ایران بَنادِرِ این کشور را"),
            ("«بنادر» و بنادرِ جنوب", "«بَنادِر» و بَنادِرِ جنوب"),
            ("از بنادرمان و بنادرشان", "از بَنادِرمان و بَنادِرشان"),
            ("دوشنبه، ۷ دی، قیمت نفت", "دوشنبه، هَفتِ دی، قیمت نفت"),
            ("از ٠٧ دی‌ماه تا ۲۷ بهمن", "از هَفتِ دی‌ماه تا بیست و هَفتِ بهمن"),
            ("۲ فروردین و 3 آبان", "دو‌ی فروردین و سه‌ی آبان"),
            ("روز ۹ آذر و ۱۰ مهر", "روز نُهِ آذر و دَهِ مهر"),
            ("بیست و سه شهریور", "بیست و سه‌ی شهریور"),
            ("سی و یک مرداد", "سی و یکِ مرداد"),
            ("هفتم دی ماه", "هفتمِ دی ماه"),
            ("23 ژانویه و ۵ اکتبر", "بیست و سه‌ی ژانویه و پنجِ اکتبر"),
            ("روز ۷\nدي", "روز هَفتِ دی"),
            ("۷دی و ۲۳آبان", "هَفتِ دی و بیست و سه‌ی آبان"),
            ("۷ دیروز، ۷ دیوار", "هفت دیروز، هفت دیوار"),
            ("هفت، دی و سه تیر شلیک شد", "هفت، دی و سه تیر شلیک شد"),
            (
                "نه، من نرفتم. بِنادر و بنادری",
                "نه، من نرفتم. بِنادر و بنادری",
            ),
            ("هفتِ دِی و بَنادِرِ ایران", "هفتِ دِی و بَنادِرِ ایران"),
            ("۷ دِی", "هَفتِ دِی"),
        ] {
            for mini in [true, false] {
                assert_eq!(prepare(plain, mini), expected, "{plain}");
                assert_eq!(prepare(expected, mini), expected, "{expected}");
            }
        }
    }

    #[test]
    fn calendar_readings_cover_both_calendars_and_exclude_non_dates() {
        for month in JALALI_MONTHS.iter().chain(&GREGORIAN_MONTHS) {
            for day in 1..=31 {
                let numeral = format!("{day} {month}");
                let words = format!("{} {month}", number_to_words(day));
                let linked = calendar_dates(&numeral);
                assert_eq!(linked, calendar_dates(&words), "{numeral}");
                assert!(
                    linked.ends_with(&format!("ِ {month}"))
                        || linked.ends_with(&format!("‌ی {month}")),
                    "{linked}"
                );
                assert_eq!(calendar_dates(&linked), linked);
            }
        }
        for text in [
            "۰ دی",
            "32 دی",
            "107 دی",
            "1.7 دی",
            "15:07 دی",
            "سه مهر رسمی",
            "۷، دی",
            "هفتِ دی",
            "سه تیر شلیک شد",
        ] {
            let folded: String = text.chars().map(fold_digit).collect();
            assert_eq!(calendar_dates(&folded), folded);
        }
        assert_eq!(calendar_dates("بیست  و سه‌ اردی‌بهشت"), "بیست و سه‌ی اردی‌بهشت");
        assert_eq!(calendar_dates("7 دی‌ماهِ"), "هَفتِ دی‌ماهِ");
        #[cfg(not(dorna_mobile))]
        assert_eq!(
            prepare(&crate::fa_text::expand("۱۴۰۵/۱۰/۰۷"), false),
            "هَفتِ دی هزار و چهارصد و پنج"
        );
    }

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
