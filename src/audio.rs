//! Audio playback on the default output device (cpal).

use std::collections::VecDeque;
use std::error::Error;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, SampleFormat, StreamConfig};

/// Errors from opening the audio device or playing samples.
#[derive(Debug)]
pub enum AudioError {
    /// No default output device.
    NoDevice,
    /// Couldn't query the device's default config (keeps cpal's text).
    Config(String),
    /// Couldn't build the output stream (keeps cpal's text).
    Open(String),
    /// Couldn't start the stream (keeps cpal's text).
    Play(String),
    /// Resampling to the device rate failed.
    Resample { from: u32, to: u32 },
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioError::NoDevice => write!(f, "No audio output device found."),
            AudioError::Config(err) => {
                write!(f, "Couldn't read the audio output config: {err}")
            }
            AudioError::Open(err) => write!(f, "Couldn't open the audio output: {err}"),
            AudioError::Play(err) => write!(f, "Couldn't start audio playback: {err}"),
            AudioError::Resample { from, to } => {
                write!(f, "Couldn't resample audio from {from} Hz to {to} Hz.")
            }
        }
    }
}

impl Error for AudioError {}

fn resample_owned(samples: Vec<f32>, from: u32, to: u32) -> Result<Vec<f32>, AudioError> {
    if from == 0 || to == 0 {
        eprintln!("error: invalid playback sample rate {from} -> {to}");
        return Err(AudioError::Resample { from, to });
    }
    if from == to {
        return Ok(samples);
    }
    let settings = current_settings("default_resampler_settings");
    Ok(resample_with(
        &samples,
        from,
        to,
        settings.resample_cutoff_ratio,
        settings.resample_filter_zeros,
    ))
}

/// The saved settings, read fresh so tray changes apply without a restart.
/// A missing or invalid settings file falls back to the defaults
/// `Settings::load` already returns (the app warned at startup); it must
/// not stop playback. `taken` names the fallback in the warning.
fn current_settings(taken: &str) -> crate::settings::Settings {
    if let Some(settings) = crate::settings::invocation_settings() {
        return settings;
    }
    let (settings, error) = match crate::settings::settings_path() {
        Some(path) => crate::settings::Settings::load(&path),
        None => {
            eprintln!(
                "warn: fallback: true, attempted=settings_file, reason=settings_directory_unavailable, taken={taken}"
            );
            (crate::settings::Settings::default(), None)
        }
    };
    if let Some(error) = error {
        eprintln!("warn: fallback: true, attempted=settings_file, reason={error}, taken={taken}");
    }
    settings
}

/// An output device as the user knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDevice {
    /// Display name, also the `[output_devices]` key the tray writes
    /// (e.g. "JBL Flip 5").
    pub name: String,
    /// System id that also matches a profile: the PulseAudio / PipeWire sink
    /// name on Linux (e.g. "bluez_output.AA_BB_CC_DD_EE_FF.1"); `None`
    /// elsewhere.
    pub id: Option<String>,
}

/// What [`AudioSink::wake_up`] found before (re)opening the output stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputWakeUp {
    pub device: OutputDevice,
    /// Silence to play first so the device is awake for the first words
    /// (zero when the device has no wake-up profile).
    pub lead: std::time::Duration,
}

/// Identify the device a stream on `device` really plays on. On Linux cpal
/// only sees ALSA's "default", so the default PulseAudio / PipeWire sink is
/// asked for through `pactl`.
pub fn describe_output_device(device: &cpal::Device) -> Result<OutputDevice, String> {
    #[cfg(target_os = "linux")]
    match default_sink_via_pactl() {
        Ok(found) => return Ok(found),
        Err(err) => eprintln!(
            "warn: fallback: true, attempted=pactl_default_sink, reason={err}, taken=cpal_device_name"
        ),
    }
    let description = device
        .description()
        .map_err(|err| format!("Couldn't read the audio output device name: {err}"))?;
    Ok(OutputDevice {
        name: description.name().to_string(),
        id: None,
    })
}

#[cfg(target_os = "linux")]
fn default_sink_via_pactl() -> Result<OutputDevice, String> {
    let run = |args: &[&str]| -> Result<String, String> {
        let output = std::process::Command::new("pactl")
            .args(args)
            // Untranslated field labels ("Default Sink:", "Description:").
            .env("LC_ALL", "C")
            .output()
            .map_err(|err| format!("couldn't run pactl {}: {err}", args.join(" ")))?;
        if !output.status.success() {
            return Err(format!(
                "pactl {} failed ({}): {}",
                args.join(" "),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let id =
        parse_pactl_default_sink(&run(&["info"])?).ok_or("pactl info reported no default sink")?;
    let name = parse_pactl_sink_description(&run(&["list", "sinks"])?, &id)
        .ok_or_else(|| format!("pactl list sinks has no description for {id}"))?;
    Ok(OutputDevice { name, id: Some(id) })
}

/// The `Default Sink:` value of `LC_ALL=C pactl info`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_pactl_default_sink(info: &str) -> Option<String> {
    info.lines()
        .find_map(|line| line.trim().strip_prefix("Default Sink:"))
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// The `Description:` of sink `id` in `LC_ALL=C pactl list sinks`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_pactl_sink_description(list: &str, id: &str) -> Option<String> {
    let mut in_sink = false;
    for line in list.lines() {
        let line = line.trim();
        if line.starts_with("Sink #") {
            in_sink = false;
        } else if let Some(name) = line.strip_prefix("Name:") {
            in_sink = name.trim() == id;
        } else if in_sink && let Some(description) = line.strip_prefix("Description:") {
            let description = description.trim();
            return (!description.is_empty()).then(|| description.to_string());
        }
    }
    None
}

/// Windowed-sinc resample with explicit settings (see [`resample_owned`]
/// for where the values come from). The defaults (six zero crossings, 0.99
/// cutoff) match the old Kaldi linear resampler. The cutoff follows the
/// lower Nyquist rate.
pub fn resample_with(
    samples: &[f32],
    from: u32,
    to: u32,
    cutoff_ratio: f32,
    filter_zeros: u32,
) -> Vec<f32> {
    if from == to {
        return samples.to_vec();
    }
    if from == 0 || to == 0 || samples.is_empty() {
        return Vec::new();
    }
    let divisor = gcd(from, to);
    let phase_count = to / divisor;
    let cutoff = f64::from(cutoff_ratio) * f64::from(from.min(to)) / 2.;
    let radius = f64::from(filter_zeros) * f64::from(from) / (2. * cutoff);
    if phase_count <= MAX_RESAMPLE_PHASES && radius.is_finite() && radius <= 512. {
        return resample_polyphase(samples, from, to, cutoff_ratio, filter_zeros, phase_count);
    }
    resample_direct(samples, from, to, cutoff_ratio, filter_zeros)
}

/// Above this phase count, precomputing the table costs more than the direct
/// calculation for normal voice chunks.
const MAX_RESAMPLE_PHASES: u32 = 2_048;

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn resample_polyphase(
    samples: &[f32],
    from: u32,
    to: u32,
    cutoff_ratio: f32,
    filter_zeros: u32,
    phase_count: u32,
) -> Vec<f32> {
    let cutoff = f64::from(cutoff_ratio) * f64::from(from.min(to)) / 2.;
    let radius = f64::from(filter_zeros) * f64::from(from) / (2. * cutoff);
    let phases: Vec<(isize, Vec<f64>)> = (0..phase_count)
        .map(|phase| {
            let fraction = f64::from(phase) / f64::from(phase_count);
            let first = (fraction - radius).ceil() as isize;
            let last = (fraction + radius).floor() as isize;
            let coefficients = (first..=last)
                .map(|offset| {
                    let distance = fraction - offset as f64;
                    resample_coefficient(distance, radius, cutoff, from)
                })
                .collect();
            (first, coefficients)
        })
        .collect();
    let step = from / gcd(from, to);
    let len = (samples.len() as u64 * u64::from(to)).div_ceil(u64::from(from)) as usize;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let scaled = u64::from(step) * i as u64;
        let center = (scaled / u64::from(phase_count)) as isize;
        let phase = (scaled % u64::from(phase_count)) as usize;
        let (first, coefficients) = &phases[phase];
        let mut sum = 0.;
        for (tap, coefficient) in coefficients.iter().enumerate() {
            let sample = center + *first + tap as isize;
            if (0..samples.len() as isize).contains(&sample) {
                sum += f64::from(samples[sample as usize]) * coefficient;
            }
        }
        out.push(sum as f32);
    }
    out
}

fn resample_direct(
    samples: &[f32],
    from: u32,
    to: u32,
    cutoff_ratio: f32,
    filter_zeros: u32,
) -> Vec<f32> {
    let cutoff = f64::from(cutoff_ratio) * f64::from(from.min(to)) / 2.;
    let radius = f64::from(filter_zeros) * f64::from(from) / (2. * cutoff);
    let len = (samples.len() as u64 * u64::from(to)).div_ceil(u64::from(from)) as usize;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let t = i as f64 * f64::from(from) / f64::from(to);
        let start = (t - radius).ceil().max(0.) as usize;
        let end = ((t + radius).floor() as usize + 1).min(samples.len());
        let mut sum = 0.;
        for (j, sample) in samples.iter().enumerate().take(end).skip(start) {
            sum += f64::from(*sample) * resample_coefficient(t - j as f64, radius, cutoff, from);
        }
        out.push(sum as f32);
    }
    out
}

fn resample_coefficient(distance: f64, radius: f64, cutoff: f64, from: u32) -> f64 {
    let delta = distance / f64::from(from);
    let x = 2. * std::f64::consts::PI * cutoff * delta;
    let sinc = if x.abs() < f64::EPSILON {
        1.
    } else {
        x.sin() / x
    };
    let window = 0.5 * (1. + (std::f64::consts::PI * distance / radius).cos());
    2. * cutoff / f64::from(from) * sinc * window
}

/// Events from the audio sink to the playback controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SinkEvent {
    /// Queued item `id` finished playing.
    ItemFinished(u64),
    /// The stream failed (device unplugged / default device changed).
    Error(String),
}

/// One queued item: mono samples already at the device rate.
struct QueuedItem {
    id: u64,
    samples: Vec<f32>,
    /// Next sample index to write.
    pos: usize,
}

/// How many finished items the audio callback can park in [`SinkState::spent`]
/// before it must drop them (rare; frees on the real-time thread as before).
const SPENT_CAPACITY: usize = 8;

/// State shared with the cpal data callback.
struct SinkState {
    queue: VecDeque<QueuedItem>,
    /// Finished items parked by the audio callback instead of dropped there:
    /// dropping a `QueuedItem` frees its sample `Vec`, which must not happen
    /// on the real-time thread. The controller side frees them via
    /// [`SinkState::drain_spent`].
    spent: Vec<QueuedItem>,
    /// Output silence instead of queued audio (pause fallback for hosts that
    /// refuse to pause the stream).
    silence: bool,
    /// Completion/error notifications; set by the controller before playback.
    events: Option<mpsc::Sender<SinkEvent>>,
}

impl SinkState {
    fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            spent: Vec::with_capacity(SPENT_CAPACITY),
            silence: false,
            events: None,
        }
    }

    /// Move the finished head item off the queue into `spent` and return its
    /// id. Runs on the audio callback: it never frees sample buffers unless
    /// `spent` is full (rare). Returns `None` when the queue is empty.
    fn retire_finished_head(&mut self) -> Option<u64> {
        let done = self.queue.pop_front()?;
        let id = done.id;
        if self.spent.len() < self.spent.capacity() {
            self.spent.push(done);
        }
        // Else: `spent` is full; drop `done` here as before.
        Some(id)
    }

    /// Free sample buffers retired by the audio callback. Runs only on the
    /// controller side, from `enqueue`, `clear` and `close_if_idle`.
    fn drain_spent(&mut self) {
        self.spent.clear();
    }
}

/// Persistent audio sink: at most one cpal output stream, opened lazily on the
/// first `enqueue` at the voice's sample rate when the device supports it and
/// shared by all queued items for gapless playback.
pub struct AudioSink {
    device: cpal::Device,
    channels: u16,
    sample_rate: u32,
    state: Arc<Mutex<SinkState>>,
    stream: Option<cpal::Stream>,
    /// Set by the stream error callback; the dead stream is dropped and the
    /// current default device is re-resolved on the next `enqueue`.
    dead: Arc<AtomicBool>,
    /// Logical pause state (survives stream close/reopen).
    paused: bool,
}

impl AudioSink {
    /// Resolve the default output device and its default config. No stream is
    /// opened yet; that happens lazily on the first `enqueue`.
    pub fn new() -> Result<Self, AudioError> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or(AudioError::NoDevice)?;
        let supported = device
            .default_output_config()
            .map_err(|err| AudioError::Config(err.to_string()))?;
        Ok(Self {
            device,
            channels: supported.channels(),
            sample_rate: supported.sample_rate(),
            state: Arc::new(Mutex::new(SinkState::new())),
            stream: None,
            dead: Arc::new(AtomicBool::new(false)),
            paused: false,
        })
    }

    /// Set the channel receiving [`SinkEvent`]s (called by the player before
    /// the first `enqueue`).
    pub fn set_event_sender(&mut self, sender: mpsc::Sender<SinkEvent>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .events = Some(sender);
    }

    /// Call before `enqueue`. When the next `enqueue` will (re)open the
    /// stream, identify the device it will play on and how much silence it
    /// needs first to wake up (its `[output_devices]` profile). `None` while
    /// the stream is open: an open stream keeps playing silence, so the
    /// device is already awake. Also `None` (with a warning) when the device
    /// can't be identified; `enqueue` then reports a missing device itself.
    pub fn wake_up(&mut self) -> Option<OutputWakeUp> {
        if self.stream.is_some() && !self.dead.load(Ordering::SeqCst) {
            return None;
        }
        let device = cpal::default_host().default_output_device()?;
        let supported = device.default_output_config().ok()?;
        let device = match describe_output_device(&device) {
            Ok(device) => device,
            Err(err) => {
                eprintln!(
                    "warn: fallback: true, attempted=output_device_profile, reason={err}, taken=no_wake_up"
                );
                return None;
            }
        };
        self.channels = supported.channels();
        self.sample_rate = supported.sample_rate();
        let settings = current_settings("no_wake_up");
        let wake_up_ms = settings
            .output_profile(&device.name, device.id.as_deref())
            .map_or(0, |profile| profile.wake_up_ms);
        Some(OutputWakeUp {
            device,
            lead: std::time::Duration::from_millis(u64::from(wake_up_ms)),
        })
    }

    /// Start a configured wake-up period at the controller's request, before
    /// speech synthesis begins. The returned rate is the real output rate so
    /// the silence does not need to be guessed from a voice model.
    pub(crate) fn start_wake_up(&mut self) -> Option<(OutputWakeUp, u32)> {
        let wake = self.wake_up()?;
        (!wake.lead.is_zero()).then_some((wake, self.sample_rate))
    }

    /// Queue mono `samples` at `sample_rate` Hz for gapless playback,
    /// resampling to the device rate when it differs. Opens the output stream
    /// on first use. An [`SinkEvent::ItemFinished`] with `id` is sent once the
    /// item's last sample was handed to the device.
    pub fn enqueue(
        &mut self,
        id: u64,
        samples: &[f32],
        sample_rate: u32,
    ) -> Result<(), AudioError> {
        self.enqueue_owned(id, samples.to_vec(), sample_rate)
    }

    pub(crate) fn enqueue_owned(
        &mut self,
        id: u64,
        samples: Vec<f32>,
        sample_rate: u32,
    ) -> Result<(), AudioError> {
        self.ensure_stream(sample_rate)?;
        let mono = resample_owned(samples, sample_rate, self.sample_rate)?;
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        state.drain_spent();
        state.queue.push_back(QueuedItem {
            id,
            samples: mono,
            pos: 0,
        });
        Ok(())
    }

    /// Pause output: the stream itself is paused, so a paused app uses no
    /// audio CPU. If the host refuses, fall back to outputting silence.
    pub fn pause(&mut self) {
        self.paused = true;
        if let Some(stream) = &self.stream
            && let Err(err) = stream.pause()
        {
            eprintln!("Couldn't pause the audio output ({err}); playing silence instead.");
            self.state
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .silence = true;
        }
    }

    /// Resume output after [`AudioSink::pause`].
    pub fn resume(&mut self) {
        self.paused = false;
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .silence = false;
        if let Some(stream) = &self.stream
            && let Err(err) = stream.play()
        {
            eprintln!("Couldn't resume the audio output: {err}.");
        }
    }

    /// Drop all queued items immediately; stale audio never plays after this.
    pub fn clear(&mut self) {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        state.queue.clear();
        state.drain_spent();
    }

    /// Drop the stream when the queue is empty (the controller calls this once
    /// playback has been idle for a while, so an idle app holds no stream).
    pub fn close_if_idle(&mut self) {
        if self.dead.load(Ordering::SeqCst) {
            self.stream = None;
            self.dead.store(false, Ordering::SeqCst);
        }
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        state.drain_spent();
        if state.queue.is_empty() {
            self.stream = None;
        }
    }

    /// Open the stream unless already open, following the current default
    /// device (it may have changed after a stream error). Items queued before
    /// a device change keep their samples and play at the new stream's rate.
    fn ensure_stream(&mut self, preferred_rate: u32) -> Result<(), AudioError> {
        if self.stream.is_some() && !self.dead.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.stream = None;
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or(AudioError::NoDevice)?;
        let supported = device
            .default_output_config()
            .map_err(|err| AudioError::Config(err.to_string()))?;
        self.device = device;
        let channels = supported.channels();
        let sample_rate = if preferred_rate > 0
            && self
                .device
                .supported_output_configs()
                .ok()
                .into_iter()
                .flatten()
                .any(|range| {
                    range.channels() == channels
                        && range.sample_format() == SampleFormat::F32
                        && range.min_sample_rate() <= preferred_rate
                        && preferred_rate <= range.max_sample_rate()
                }) {
            preferred_rate
        } else {
            supported.sample_rate()
        };
        self.channels = channels;
        self.sample_rate = sample_rate;
        self.dead.store(false, Ordering::SeqCst);

        let config = StreamConfig {
            channels: self.channels,
            sample_rate: self.sample_rate,
            buffer_size: BufferSize::Default,
        };
        let channels = usize::from(self.channels);
        let state = Arc::clone(&self.state);
        // The error callback never touches the mutex: it uses a clone of the
        // sender taken here (set before the first `enqueue`).
        let error_events = self
            .state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .events
            .clone();
        let dead = Arc::clone(&self.dead);
        let stream = self
            .device
            .build_output_stream(
                config,
                move |data: &mut [f32], _info: &cpal::OutputCallbackInfo| {
                    // Never block the audio thread: on contention output
                    // silence for this buffer.
                    let Ok(mut state) = state.try_lock() else {
                        data.fill(0.0);
                        return;
                    };
                    if state.silence {
                        data.fill(0.0);
                        return;
                    }
                    for frame in data.chunks_mut(channels) {
                        loop {
                            let next = match state.queue.front_mut() {
                                None => {
                                    frame.fill(0.0);
                                    break;
                                }
                                Some(item) => {
                                    if item.pos < item.samples.len() {
                                        let sample = item.samples[item.pos];
                                        item.pos += 1;
                                        Some(sample)
                                    } else {
                                        None
                                    }
                                }
                            };
                            match next {
                                Some(sample) => {
                                    frame.fill(sample);
                                    break;
                                }
                                None => {
                                    // The head item is done: park it in
                                    // `spent` (no free on this thread),
                                    // report it, and fill this frame from
                                    // the next item. Sending on an mpsc
                                    // channel doesn't block.
                                    if let Some(id) = state.retire_finished_head()
                                        && let Some(events) = &state.events
                                    {
                                        let _ = events.send(SinkEvent::ItemFinished(id));
                                    }
                                }
                            }
                        }
                    }
                },
                move |err: cpal::Error| {
                    if !stream_error_is_fatal(err.kind()) {
                        // The stream keeps playing (at most a short glitch).
                        eprintln!("warn: audio output glitch, playback continues: {err}");
                        return;
                    }
                    dead.store(true, Ordering::SeqCst);
                    if let Some(events) = &error_events {
                        let _ =
                            events.send(SinkEvent::Error(format!("Audio output stopped: {err}")));
                    }
                },
                None,
            )
            .map_err(|err| AudioError::Open(err.to_string()))?;
        if !self.paused {
            stream
                .play()
                .map_err(|err| AudioError::Play(err.to_string()))?;
        }
        self.stream = Some(stream);
        Ok(())
    }
}

/// Whether a stream error ends playback. An xrun (CPU overload, e.g. while a
/// voice loads), a refused real-time priority or an automatic reroute to the
/// new default device leave the stream running, per cpal's docs.
fn stream_error_is_fatal(kind: cpal::ErrorKind) -> bool {
    !matches!(
        kind,
        cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_stream_breaking_errors_are_fatal() {
        assert!(!stream_error_is_fatal(cpal::ErrorKind::Xrun));
        assert!(!stream_error_is_fatal(cpal::ErrorKind::RealtimeDenied));
        assert!(!stream_error_is_fatal(cpal::ErrorKind::DeviceChanged));
        assert!(stream_error_is_fatal(cpal::ErrorKind::DeviceNotAvailable));
        assert!(stream_error_is_fatal(cpal::ErrorKind::StreamInvalidated));
        assert!(stream_error_is_fatal(cpal::ErrorKind::BackendError));
    }

    fn queued(id: u64) -> QueuedItem {
        QueuedItem {
            id,
            samples: vec![0.0; 16],
            pos: 16,
        }
    }

    #[test]
    fn resample_with_doubles_dc_signal() {
        // The pure resampler must not depend on the settings file: bad
        // or missing settings fall back to defaults in the wrapper.
        let dc = vec![1.0f32; 240];
        let out = resample_with(&dc, 24_000, 48_000, 0.99, 6);
        assert_eq!(out.len(), 480);
        let mid = out[out.len() / 2];
        assert!((mid - 1.0).abs() < 0.02, "mid DC sample {mid}");
        assert_eq!(resample_with(&dc, 24_000, 24_000, 0.99, 6), dc);
    }

    #[test]
    fn polyphase_resampler_matches_direct_windowed_sinc() {
        let samples: Vec<f32> = (0..256).map(|i| ((i as f32) * 0.137).sin() * 0.8).collect();
        for (from, to) in [(24_000, 48_000), (44_100, 48_000), (48_000, 24_000)] {
            let phase_count = to / gcd(from, to);
            let fast = resample_polyphase(&samples, from, to, 0.99, 6, phase_count);
            let reference = resample_direct(&samples, from, to, 0.99, 6);
            assert_eq!(fast.len(), reference.len());
            let max_delta = fast
                .iter()
                .zip(&reference)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(max_delta < 1e-6, "{from}->{to}: max delta {max_delta}");
        }
    }

    #[test]
    fn pactl_output_names_the_default_sink() {
        let info = "Server Name: PulseAudio (on PipeWire 1.2.7)\n\
                    Default Sink: bluez_output.AA_BB_CC_DD_EE_FF.1\n\
                    Default Source: alsa_input.pci-0000_00_1f.3.analog-stereo\n";
        assert_eq!(
            parse_pactl_default_sink(info).as_deref(),
            Some("bluez_output.AA_BB_CC_DD_EE_FF.1")
        );
        assert_eq!(parse_pactl_default_sink("Server Name: x\n"), None);
        assert_eq!(parse_pactl_default_sink("Default Sink: \n"), None);

        let sinks = "Sink #58\n\tState: SUSPENDED\n\
                     \tName: alsa_output.pci-0000_00_1f.3.analog-stereo\n\
                     \tDescription: Built-in Audio Analog Stereo\n\
                     \tDriver: PipeWire\n\
                     Sink #91\n\tState: RUNNING\n\
                     \tName: bluez_output.AA_BB_CC_DD_EE_FF.1\n\
                     \tDescription: JBL Flip 5\n";
        assert_eq!(
            parse_pactl_sink_description(sinks, "bluez_output.AA_BB_CC_DD_EE_FF.1").as_deref(),
            Some("JBL Flip 5")
        );
        assert_eq!(
            parse_pactl_sink_description(sinks, "alsa_output.pci-0000_00_1f.3.analog-stereo")
                .as_deref(),
            Some("Built-in Audio Analog Stereo")
        );
        assert_eq!(parse_pactl_sink_description(sinks, "missing"), None);
    }

    #[test]
    fn spent_starts_empty_with_capacity() {
        let state = SinkState::new();
        assert!(state.spent.is_empty());
        assert_eq!(state.spent.capacity(), SPENT_CAPACITY);
    }

    #[test]
    fn retire_parks_head_and_drain_frees_it() {
        let mut state = SinkState::new();
        state.queue.push_back(queued(7));
        state.queue.push_back(queued(8));

        assert_eq!(state.retire_finished_head(), Some(7));
        assert_eq!(state.queue.len(), 1);
        assert_eq!(state.spent.len(), 1);
        assert_eq!(state.spent[0].id, 7);

        state.drain_spent();
        assert!(state.spent.is_empty());
        // Draining keeps the reservation (no realloc on the next retire).
        assert_eq!(state.spent.capacity(), SPENT_CAPACITY);
        // The live queue is untouched.
        assert_eq!(state.queue.len(), 1);
        assert_eq!(state.queue[0].id, 8);

        assert_eq!(state.retire_finished_head(), Some(8));
        assert_eq!(state.retire_finished_head(), None);
    }

    #[test]
    fn retire_drops_when_spent_is_full() {
        let mut state = SinkState::new();
        for id in 0..SPENT_CAPACITY as u64 {
            state.queue.push_back(queued(id));
            assert_eq!(state.retire_finished_head(), Some(id));
        }
        assert_eq!(state.spent.len(), SPENT_CAPACITY);

        // Full: the item is dropped instead of growing `spent`, but its id is
        // still reported so completion signalling is unchanged.
        state.queue.push_back(queued(99));
        assert_eq!(state.retire_finished_head(), Some(99));
        assert_eq!(state.spent.len(), SPENT_CAPACITY);
        assert_eq!(state.spent.capacity(), SPENT_CAPACITY);
    }
}
