//! Per-chunk language routing: English chunks go to the Kokoro voice,
//! Persian (and other Arabic-script) chunks to the Persian Piper voice.

/// Chunk language, deciding which voice engine synthesizes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    English,
    Persian,
}

/// True for chars in the Arabic-script blocks (Arabic, supplements, and the
/// presentation forms).
pub(crate) fn is_arabic_script(c: char) -> bool {
    matches!(
        c,
        '\u{0600}'..='\u{06FF}'
            | '\u{0750}'..='\u{077F}'
            | '\u{08A0}'..='\u{08FF}'
            | '\u{FB50}'..='\u{FDFF}'
            | '\u{FE70}'..='\u{FEFF}'
    )
}

/// English product names can be longer than the Persian sentence around
/// them. Route by script order as well as letter count. Punctuation and
/// digits in a Latin heading are not evidence of a Persian phrase.
#[must_use]
pub fn chunk_language(text: &str) -> Lang {
    let mut arabic = 0;
    let mut other = 0;
    for c in text.chars().filter(|c| c.is_alphabetic()) {
        if is_arabic_script(c) {
            if matches!(c, 'پ' | 'چ' | 'ژ' | 'گ' | 'ک' | 'ی') {
                return Lang::Persian;
            }
            arabic += 1;
        } else if arabic > 0 && c.is_ascii_alphabetic() {
            // A Persian lead-in or connector precedes an English term.
            return Lang::Persian;
        } else {
            other += 1;
        }
    }
    if arabic > other || (other == 0 && text.chars().any(is_arabic_script)) {
        Lang::Persian
    } else {
        Lang::English
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_text_routes_to_english() {
        assert_eq!(chunk_language("Hello world."), Lang::English);
        assert_eq!(
            chunk_language("Dr. Smith said SQL is great!"),
            Lang::English
        );
    }

    #[test]
    fn persian_text_routes_to_persian() {
        assert_eq!(chunk_language("سلام دنیا."), Lang::Persian);
        assert_eq!(chunk_language("این یک متن فارسی است."), Lang::Persian);
    }

    #[test]
    fn mostly_persian_with_english_word_routes_to_persian() {
        assert_eq!(chunk_language("The Group (فیسبوک)"), Lang::Persian);
        assert_eq!(chunk_language("سلام دنیا Hello."), Lang::Persian);
    }

    #[test]
    fn technical_terms_do_not_take_over_a_persian_sentence() {
        for line in [
            "بعد از Update، هم Performance بهتر شد و هم Battery Life.",
            "Wireless Debugging را در Settings باز کن.",
            "در Android Studio و GitHub Actions",
            "نسخه ۲٫۱ با Google Play Console",
        ] {
            assert_eq!(chunk_language(line), Lang::Persian, "{line}");
        }
        for line in [
            "Battery Life and Performance",
            "۱۲۳. Android Studio",
            "۷٫۵٪ CPU",
            "۱. AI",
        ] {
            assert_eq!(chunk_language(line), Lang::English, "{line}");
        }
    }

    #[test]
    fn mostly_english_with_persian_word_routes_to_english() {
        assert_eq!(chunk_language("Hello world سلام."), Lang::English);
    }

    #[test]
    fn digits_and_punctuation_only_route_to_english() {
        assert_eq!(chunk_language("123, 45.6!?"), Lang::English);
        assert_eq!(chunk_language("..."), Lang::English);
    }

    #[test]
    fn empty_text_routes_to_english() {
        assert_eq!(chunk_language(""), Lang::English);
    }
}
