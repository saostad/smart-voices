//! Give full stops a falling contour. Pocket v2 receives phones without punctuation.
//! Pitch-synchronous overlap-add changes the spacing of voiced pulses, keeping the
//! duration, unvoiced consonants and sentence pauses intact.

use super::settings::EndingSettings;
use std::f32::consts::TAU;

pub(super) fn full_stop(text: &str) -> bool {
    let tail = text.trim_end_matches(|c: char| c.is_whitespace() || "»”’\"')]}".contains(c));
    tail.strip_suffix('.').is_some_and(|stem| {
        !stem.is_empty() && !stem.ends_with(['.', '؟', '?', '!', '…', '،', '؛', ',', ':'])
    })
}

// Normalized correlation. Take the first strong local maximum to avoid interpreting
// two periods of a vowel as one. Return zero for breath, silence or consonants.
fn period(frame: &[f32], shortest: usize, longest: usize, confidence: f32) -> f32 {
    let mut peaks = Vec::new();
    let (mut prev, mut curr) = (0.0, 0.0);
    let mut best = confidence;
    for lag in shortest - 1..=longest + 1 {
        let (mut xy, mut energy) = (0.0, 0.0);
        for (&a, &b) in frame.iter().zip(&frame[lag..]).step_by(shortest / 12) {
            xy += a * b;
            energy += a * a + b * b;
        }
        let next = 2.0 * xy / energy.max(f32::EPSILON);
        if lag > shortest && curr >= confidence && curr > prev && curr >= next {
            peaks.push((lag - 1, curr));
            best = best.max(curr);
        }
        (prev, curr) = (curr, next);
    }
    peaks
        .into_iter()
        .find(|&(_, c)| c >= best * confidence.sqrt())
        .map_or(0.0, |(lag, _)| lag as f32)
}

fn median(values: &[f32]) -> Option<f32> {
    let mut voiced: Vec<_> = values.iter().copied().filter(|p| *p > 0.0).collect();
    voiced.sort_unstable_by(f32::total_cmp);
    voiced.get(voiced.len() / 2).copied()
}

pub(super) fn settle(
    samples: &mut [f32],
    rate: u32,
    settings: &EndingSettings,
    contour: &super::speech::Cadence,
) {
    if settings.sentence_fall_semitones == 0.0 {
        return;
    }
    // Use the same pitch tracker on both edges. The first syllable may
    // legitimately be higher, so only tame outliers above the speaker's range.
    samples.reverse();
    shape(samples, rate, settings, true, contour);
    samples.reverse();
    shape(samples, rate, settings, false, contour);
}

fn shape(
    samples: &mut [f32],
    rate: u32,
    settings: &EndingSettings,
    opening: bool,
    contour: &super::speech::Cadence,
) {
    let EndingSettings {
        sentence_fall_semitones: fall,
        sentence_fall_ms: ms,
        pitch_floor_hz: low,
        pitch_ceiling_hz: high,
        voicing_threshold: confidence,
    } = *settings;
    if fall == 0.0 || ms == 0 {
        return;
    }
    let shortest = rate as usize / high;
    let hop = rate as usize / low;
    let window = 4 * hop;
    let span = ms * rate as usize / 1000;
    if shortest < 12 || samples.len() < window || span < window {
        return;
    }
    let peak = samples.iter().map(|x| x.abs()).fold(0.0, f32::max);
    if peak == 0.0 {
        return;
    }
    // Ignore the low-energy tail when locating the end of speech.
    let floor = peak / 100.0;
    let end = samples.iter().rposition(|v| v.abs() > floor).unwrap_or(0) + 1;
    let start = end.saturating_sub(span * 5);
    let tail = &mut samples[start..end];
    let periods: Vec<_> = tail
        .windows(window)
        .step_by(hop)
        .map(|slice| {
            if slice.iter().all(|v| v.abs() <= floor) {
                0.0
            } else {
                period(slice, shortest, hop, confidence)
            }
        })
        .collect();
    // Require a continuous voiced ending. Do not retune an earlier word
    // across a long stretch of unvoiced sound.
    let Some(last) = periods
        .windows(4)
        .rposition(|w| w.iter().all(|v| *v > 0.0))
        .map(|i| i + 3)
    else {
        return;
    };
    let center = |i: usize| i * hop + window / 2;
    if tail.len() - center(last) > span {
        return;
    }
    let first = periods[..last]
        .iter()
        .rposition(|v| *v == 0.0)
        .map_or(0, |i| i + 1)
        .max(last.saturating_sub(span / hop));
    let Some(reference) = median(&periods[..last - 3]) else {
        return;
    };
    let Some(ending) = median(&periods[last - 3..=last]) else {
        return;
    };
    // Period increases as pitch falls. Leave an already resolved ending alone.
    // A low overall pitch can still end in a conspicuous upward turn.
    // Also compare with the immediately preceding syllable, with a cap
    // relative to the utterance so a pitch-tracker outlier cannot dominate.
    let target = if opening {
        reference * (-fall * contour.entrance / 12.0).exp2()
    } else {
        let local = median(&periods[first.saturating_sub(span / hop)..first]).unwrap_or(reference);
        let step = (fall * contour.local_fall / 12.0).exp2();
        let floor = reference * (fall / 12.0).exp2();
        floor.max((local * step).min(floor * step))
    };
    if ending >= target {
        return;
    }
    let a = center(first);
    let b = center(last);
    let p = |x: usize| {
        let n = (x - a) / hop + first;
        let t = ((x - a) % hop) as f32 / hop as f32;
        periods[n] * (1.0 - t) + periods[(n + 1).min(last)] * t
    };
    // Source marks follow the recorded period. As the target period grows,
    // choose the nearest source mark to keep every vowel in its original place.
    let input = &tail[a - hop..b + hop];
    let mut sum = vec![0.0; input.len()];
    let mut weight = vec![0.0; input.len()];
    let mut src = a;
    let mut dst = a as f32;
    let mut last_mark = a;
    while dst.round() as usize <= b {
        let pos = dst.round() as usize;
        while src + ((p(src) * 0.5).round() as usize) < pos {
            let next = src + p(src).round() as usize;
            if next > b {
                break;
            }
            src = next;
        }
        last_mark = pos;
        let radius = p(src).round() as usize;
        for i in 0..2 * radius {
            let w = 0.5 - 0.5 * (TAU * i as f32 / (2 * radius) as f32).cos();
            let j = (pos - a) + hop + i - radius;
            sum[j] += input[(src - a) + hop + i - radius] * w;
            weight[j] += w;
        }
        let t = (pos - a) as f32 / (b - a) as f32;
        let strength = t * t * (3.0 - 2.0 * t);
        let base = p(pos);
        dst += base + (target.min(base * 1.5) - base).max(0.0) * strength;
    }
    // Ease out the stressed vowel; never truncate a release consonant.
    let gain = 10.0f32.powf(-fall * contour.release / 20.);
    for (i, sample) in tail[a - hop..b + hop].iter_mut().enumerate() {
        let w = weight[i];
        if w > 0.0 {
            // Crossfade with the untouched signal at the two outer half-windows.
            let blend = if (hop..=last_mark - a + hop).contains(&i) {
                1.0
            } else {
                w.min(1.0)
            };
            let t = (i.saturating_sub(hop) as f32 / (b - a) as f32).min(1.);
            let level = 1. + (gain - 1.) * t * t * (3. - 2. * t);
            *sample += (sum[i] / w * level - *sample) * blend;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(final_hz: f32) -> Vec<f32> {
        let mut phase = 0.0f32;
        (0..24000)
            .map(|i| {
                phase += TAU * (if i < 18000 { 180.0 } else { final_hz }) / 24000.0;
                phase.sin() * 0.5
            })
            .collect()
    }

    #[test]
    fn only_a_declarative_period_gets_the_contour() {
        for s in ["با صدای گوگوش.", "«این یک جمله است.» "] {
            assert!(full_stop(s));
        }
        for s in [
            "ادامه،",
            "هنوز...",
            "شاید…",
            "خوبی؟",
            "اینجا!",
            "آمدی؟.",
            "سلام",
            "",
        ] {
            assert!(!full_stop(s));
        }
    }
    #[test]
    fn lower_only_the_final_voiced_region_without_shortening_a_word() {
        let mut y = tone(222.0);
        y.extend(vec![0.0; 2400]);
        let before = y.clone();
        settle(
            &mut y,
            24000,
            &EndingSettings::default(),
            crate::pocket::speech_updates::current().cadence(),
        );
        assert_eq!(before.len(), y.len());
        assert_eq!(&before[..16000], &y[..16000]);
        assert_eq!(&before[24000..], &y[24000..]);
        // Measure the dominant frequency independently. Extra harmonics from
        // overlapping pulses can add zero crossings without raising the pitch.
        let dominant_hz = |s: &[f32]| {
            (100..=300)
                .max_by(|a, b| {
                    let power = |hz: i32| {
                        let (mut re, mut im) = (0.0f32, 0.0f32);
                        for (n, &v) in s.iter().enumerate() {
                            let (sin, cos) = (TAU * hz as f32 * n as f32 / 24000.0).sin_cos();
                            re += cos * v;
                            im += sin * v;
                        }
                        re * re + im * im
                    };
                    power(*a).total_cmp(&power(*b))
                })
                .unwrap()
        };
        assert!((218..=226).contains(&dominant_hz(&before[21600..23520])));
        assert!((145..=170).contains(&dominant_hz(&y[21600..23520])));
        assert!(y.iter().all(|v| v.abs() <= 0.50001));
    }
    #[test]
    fn strong_attack_is_softened_without_changing_the_middle() {
        let mut y = tone(300.);
        y.reverse();
        let before = y.clone();
        settle(
            &mut y,
            24000,
            &EndingSettings::default(),
            crate::pocket::speech_updates::current().cadence(),
        );
        assert_ne!(before[..2400], y[..2400]);
        assert_eq!(before[9000..15000], y[9000..15000]);
        assert!(y.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn unvoiced_short_disabled_and_already_falling_endings_stay_intact() {
        let mut settings = EndingSettings::default();
        for mut y in [vec![], vec![0.0; 24000], vec![0.4; 120], tone(130.0)] {
            let before = y.clone();
            settle(
                &mut y,
                24000,
                &settings,
                crate::pocket::speech_updates::current().cadence(),
            );
            assert_eq!(before, y);
        }
        settings.sentence_fall_semitones = 0.0;
        let mut y = tone(220.0);
        let before = y.clone();
        settle(
            &mut y,
            24000,
            &settings,
            crate::pocket::speech_updates::current().cadence(),
        );
        assert_eq!(before, y);
    }
}
