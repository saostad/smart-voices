//! Dorna's speech mix, also used by Readly. Operates on one finished Pocket
//! piece at a time so streaming and complete exports hear the same samples.
use super::{mastering::apply_limiter, settings::PocketSettings};
use rustfft::{FftPlanner, num_complex::Complex};
use std::f64::consts::PI;

// Dorna's calibrated RMS before the broadcast gain, in dBFS.
const REFERENCE_DB: f64 = -17.;

pub(super) fn process(input: Vec<f32>, rate: u32, mix: &PocketSettings) -> Vec<f32> {
    if mix.noise_db == 0. && mix.presence_db == 0. {
        return input;
    }
    let energy = |x: &[f32]| x.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>();
    let total = energy(&input);
    if total == 0. {
        return input;
    }
    let floor = total / input.len() as f64 * 10f64.powf((mix.noise_floor_db - REFERENCE_DB) / 10.);
    // A hop of padding at both ends of the signal. The sine window
    // squared is periodic Hann, so neighboring synthesis weights sum to one.
    let hop = ((f64::from(rate) * 0.016).round() as usize).max(1);
    let n = 2 * hop;
    let bins = hop + 1;
    let count = input.len().div_ceil(hop) + 1;
    let hz = |k: usize| k as f64 * f64::from(rate) / n as f64;
    let window: Vec<_> = (0..n).map(|i| (PI * i as f64 / n as f64).sin()).collect();
    let mut planner = FftPlanner::new();
    let forward = planner.plan_fft_forward(n);
    let inverse = planner.plan_fft_inverse(n);
    let mut spectra = vec![Complex::<f64>::default(); count * n];
    let mut power = vec![0.; count * bins];
    let mut background = vec![0.; bins];
    let mut quiet = vec![0.; count];
    let (mut weights, mut weighted_energy) = (0., 0.);
    for (i, frame) in spectra.chunks_exact_mut(n).enumerate() {
        let mut e = 0.;
        for (j, value) in frame.iter_mut().enumerate() {
            let pos = i * hop + j;
            if (hop..hop + input.len()).contains(&pos) {
                value.re = f64::from(input[pos - hop]) * window[j];
                e += value.re * value.re;
            }
        }
        e /= hop as f64;
        if e == 0. {
            continue;
        }
        forward.process(frame);
        let weight = (1. + e / floor).powi(-2);
        weights += weight;
        weighted_energy += weight * e;
        let (mut low, mut sum) = (0., 0.);
        for k in 0..bins {
            let p = frame[k].norm_sqr();
            power[i * bins + k] = p;
            background[k] += weight * p;
            if hz(k) < 2200. {
                low += p;
            }
            sum += p;
        }
        // Keep unvoiced consonants even when the whole syllable is soft.
        quiet[i] = low / (sum + f64::EPSILON) * floor / (floor + e);
    }
    let denominator = weights.max(weighted_energy / floor);
    let eq: Vec<_> = (0..bins)
        .map(|k| {
            let octave = hz(k).max(1.).log2();
            let band =
                |center: f64, width: f64| (-((octave - center.log2()) / width).powi(2)).exp();
            mix.presence_db * (band(3200., 0.8) - 0.6 * band(300., 1.1))
        })
        .collect();
    for (pos, p) in power.iter_mut().enumerate() {
        let noise = background[pos % bins] / denominator;
        let mask = noise / (noise + *p + f64::EPSILON);
        *p = mask + (1. - mask) * quiet[pos / bins];
    }
    // Smooth the gain mask in time and frequency, repeating the edges.
    let mut output = vec![0f32; input.len()];
    let mut temporal = vec![0.; bins];
    for (i, frame) in spectra.chunks_exact_mut(n).enumerate() {
        for (k, value) in temporal.iter_mut().enumerate() {
            let at = |t: usize| power[t * bins + k];
            *value = (at(i.saturating_sub(1)) + 2. * at(i) + at((i + 1).min(count - 1))) / 4.;
        }
        for k in 0..bins {
            let mask =
                (temporal[k.saturating_sub(1)] + 2. * temporal[k] + temporal[(k + 1).min(hop)])
                    / 4.;
            frame[k] *= 10f64.powf((eq[k] - mix.noise_db * mask) / 20.);
            if k > 0 && k < hop {
                frame[n - k] = frame[k].conj();
            }
        }
        inverse.process(frame);
        for (j, value) in frame.iter().enumerate() {
            let pos = i * hop + j;
            if (hop..hop + input.len()).contains(&pos) {
                output[pos - hop] += (window[j] * value.re / n as f64) as f32;
            }
        }
    }
    let gain = (total / energy(&output)).sqrt() as f32;
    for x in &mut output {
        *x *= gain;
    }
    apply_limiter(&output, rate)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_samples_as_dorna_and_readly() {
        // Little-endian input followed by NumPy reference output. The signal
        // includes room tone, harmonics and a soft high-frequency consonant.
        let bytes = include_bytes!("../../tests/fixtures/pocket/studio-24k.f32le");
        let samples: Vec<_> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        let (input, expected) = samples.split_at(samples.len() / 2);
        let mut mix = PocketSettings::default();
        let got = process(input.to_vec(), 24000, &mix);
        assert_eq!(got.len(), expected.len());
        assert!(
            got.iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 0.000002)
        );
        assert_eq!(process(vec![0.; 130], 24000, &mix), vec![0.; 130]);
        let loud = process(vec![0.95, -0.95, 0.94], 24000, &mix);
        assert!(loud.iter().all(|s| s.abs() <= 0.95));
        mix.presence_db = 0.;
        mix.noise_db = 0.;
        assert_eq!(process(input.to_vec(), 24000, &mix), input);
    }
}
