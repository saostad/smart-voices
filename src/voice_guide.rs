//! Offline comparisons for the Persian picker. The ratios compare generation
//! throughput on the same device, independent of the user's playback speed.
use crate::engine::PersianVoice;
use serde::Serialize;

pub(crate) const SPEED_HEADER: &str =
    "Generation speed vs Ravi · Pixel 11 Pro (Readly) and Mac Studio";

#[derive(Serialize)]
pub(crate) struct VoiceGuide {
    gender: &'static str,
    sound: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pixel: Option<Speed>,
    mac: Speed,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Speed {
    device: &'static str,
    relative: String,
    seconds_for_ten: String,
}

// (audio ms, generation ms) for four Persian prompts at 1× after warm-up.
// Pixel 11 Pro: same measurements as Readly's VoiceGuide. Mac Studio:
// median throughput of three Smart Voices 2.80.0 /v1/speak WAV runs.
// A desktop-only voice has no comparable Pixel measurement.
#[derive(Clone, Copy)]
struct Sample(u32, u32);

impl Sample {
    fn rate(self) -> f64 {
        f64::from(self.0) / f64::from(self.1)
    }

    fn compare(self, device: &'static str, ravi: Self, baseline: bool) -> Speed {
        let decimal = |x: f64| format!("{x:.1}").trim_end_matches(".0").to_owned();
        Speed {
            device,
            relative: if baseline {
                "1× baseline".into()
            } else {
                format!("≈{}×", decimal(self.rate() / ravi.rate()))
            },
            seconds_for_ten: decimal(10.0 / self.rate()),
        }
    }
}

impl PersianVoice {
    pub(crate) fn guide(self) -> VoiceGuide {
        const PIXEL_RAVI: Sample = Sample(16360, 10863);
        const MAC_RAVI: Sample = Sample(15930, 1549);
        let (gender, sound, pixel, mac) = match self {
            Self::PokkaRavi => ("Male", "Most natural", Some(PIXEL_RAVI), MAC_RAVI),
            Self::PokkaRaviMini => (
                "Male",
                "Natural, brisk",
                Some(Sample(15630, 5123)),
                Sample(15210, 577),
            ),
            Self::PokkaMana => (
                "Female",
                "Soft, expressive",
                Some(Sample(16260, 9559)),
                Sample(15970, 1499),
            ),
            Self::Mana => (
                "Female",
                "Clear, even tone",
                Some(Sample(16257, 870)),
                Sample(15979, 270),
            ),
            Self::Parisa => (
                "Female",
                "Bright, flatter tone",
                Some(Sample(15811, 914)),
                Sample(15521, 264),
            ),
            Self::AvaDariush => (
                "Male",
                "Light, robotic",
                Some(Sample(16188, 873)),
                Sample(15907, 269),
            ),
            Self::PocketV2 => (
                "Female",
                "Smooth, relaxed",
                Some(Sample(15204, 6041)),
                Sample(14904, 1346),
            ),
            Self::PocketDariush => (
                "Male",
                "Deep, dramatic",
                Some(Sample(18770, 7752)),
                Sample(18413, 1625),
            ),
            Self::Amir => (
                "Male",
                "Clear, brisk",
                Some(Sample(15066, 706)),
                Sample(15610, 323),
            ),
            Self::Gyro => (
                "Male",
                "Bright, even tone",
                Some(Sample(14344, 840)),
                Sample(14092, 286),
            ),
            Self::RezaIbrahim => (
                "Male",
                "Deep, measured",
                Some(Sample(20027, 921)),
                Sample(19426, 381),
            ),
            Self::Ganji => (
                "Male",
                "Warm, steady",
                Some(Sample(16483, 1040)),
                Sample(16940, 345),
            ),
            Self::GanjiAdabi => (
                "Male",
                "Deep, formal",
                Some(Sample(19428, 849)),
                Sample(19434, 373),
            ),
            Self::Pocket => ("Female", "Light, higher pitch", None, Sample(14985, 1165)),
            Self::ManaDariush => ("Male", "Lower, even tone", None, Sample(15680, 7529)),
        };
        let baseline = self == Self::PokkaRavi;
        VoiceGuide {
            gender,
            sound,
            pixel: pixel.map(|s| s.compare("Pixel 11 Pro", PIXEL_RAVI, baseline)),
            mac: mac.compare("Mac Studio", MAC_RAVI, baseline),
        }
    }
}

impl VoiceGuide {
    pub(crate) fn summary(&self) -> String {
        let speed = match &self.pixel {
            Some(pixel) if pixel.relative == self.mac.relative => pixel.relative.clone(),
            Some(pixel) => format!("Pixel {} · Mac {}", pixel.relative, self.mac.relative),
            None => format!("Mac {}", self.mac.relative),
        };
        format!("{} · {} · {speed}", self.gender, self.sound)
    }

    pub(crate) fn detail(&self) -> String {
        let mut text = String::from("Time to generate 10 s");
        for speed in self.pixel.iter().chain([&self.mac]) {
            text.push_str(&format!(" · {} ≈{} s", speed.device, speed.seconds_for_ten));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_reference_with_separate_device_measurements() {
        assert_eq!(
            PersianVoice::PokkaRavi.guide().summary(),
            "Male · Most natural · 1× baseline"
        );
        let mini = PersianVoice::PokkaRaviMini.guide();
        assert_eq!(
            mini.summary(),
            "Male · Natural, brisk · Pixel ≈2× · Mac ≈2.6×"
        );
        assert_eq!(
            mini.detail(),
            "Time to generate 10 s · Pixel 11 Pro ≈3.3 s · Mac Studio ≈0.4 s"
        );
    }

    #[test]
    fn desktop_voices_do_not_borrow_phone_timings() {
        for voice in crate::engine::PERSIAN_VOICES {
            let guide = voice.guide();
            let desktop_only = matches!(voice, PersianVoice::Pocket | PersianVoice::ManaDariush);
            assert_eq!(guide.pixel.is_none(), desktop_only);
            assert_eq!(guide.detail().contains("Pixel"), !desktop_only);
            assert!(guide.detail().contains("Mac Studio"));
            assert!(!guide.summary().contains('\n'));
        }
        assert_eq!(
            PersianVoice::ManaDariush.guide().summary(),
            "Male · Lower, even tone · Mac ≈0.2×"
        );
    }
}
