//! Playback controller: gapless lookahead playback with transport controls and
//! idle model unload. The tray app drives this; the `speak` CLI wraps it once.
//!
//! A controller thread owns the voice engines (the English engine plus a
//! lazily loaded Persian synth, routed per chunk) and the audio output. It
//! normally synthesizes two chunks ahead. Full Ravi can keep a time-based
//! reserve for short phrases. The player checks the command
//! channel between chunks (so `stop`/`play` take effect within one chunk's
//! synth time), and idles in `recv_timeout` (never a polling loop): the stream
//! is dropped ~2 s after the last item finished, and the engines are dropped
//! after `unload_after` of idleness.

use std::collections::VecDeque;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::audio::{AudioSink, OutputDevice, OutputWakeUp, SinkEvent};
use crate::chunk::SpeechChunk;
use crate::engine::{
    EngineError, KokoroEngine, ModelVariant, ParadeeEngine, PersianVoice, PiperEngine,
};
use crate::lang::{Lang, chunk_language};
use crate::normalize::NormalizeOptions;
use crate::phonon::PhononEngine;
use crate::pipeline::{prepare, spoken_text};
use crate::pocket::PocketEngine;
use crate::pronounce::Pronunciations;
use crate::sanitize::SanitizerOptions;
use crate::tiny_ava::TinyAvaEngine;
use crate::zonos::ZonosEngine;

/// How many chunks may be synthesized ahead of the one playing.
const LOOKAHEAD_CHUNKS: usize = 2;

/// Total items in flight (the one playing plus lookahead).
const MAX_INFLIGHT: usize = LOOKAHEAD_CHUNKS + 1;

/// Idle time after the last item finished before the stream is dropped.
const STREAM_CLOSE_AFTER: Duration = Duration::from_secs(2);

/// One chunk of synthesized audio: mono samples at `sample_rate` Hz.
pub struct SynthesizedAudio {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

/// Voice engine interface (the real engines or a test fake).
pub trait Synth: Send {
    fn synthesize(
        &mut self,
        text: &str,
        voice: &str,
        speed: f32,
    ) -> Result<SynthesizedAudio, String>;
}

/// Check an engine's reported sample rate; a bad value becomes an error
/// naming it rather than a silent fallback.
fn checked_rate(rate: i32) -> Result<u32, String> {
    if rate > 0 {
        Ok(rate as u32)
    } else {
        Err(format!(
            "The voice engine reported an invalid sample rate: {rate}."
        ))
    }
}

impl Synth for KokoroEngine {
    fn synthesize(
        &mut self,
        text: &str,
        voice: &str,
        speed: f32,
    ) -> Result<SynthesizedAudio, String> {
        let samples =
            KokoroEngine::synthesize(self, text, voice, speed).map_err(|err| err.to_string())?;
        Ok(SynthesizedAudio {
            samples,
            sample_rate: checked_rate(KokoroEngine::sample_rate(self))?,
        })
    }
}

impl Synth for PocketEngine {
    fn synthesize(
        &mut self,
        text: &str,
        _voice: &str,
        speed: f32,
    ) -> Result<SynthesizedAudio, String> {
        // Pocket has one baked voice; the voice string is ignored.
        let samples = PocketEngine::synthesize(self, text, speed).map_err(|err| err.to_string())?;
        Ok(SynthesizedAudio {
            samples,
            sample_rate: checked_rate(PocketEngine::sample_rate(self))?,
        })
    }
}

impl Synth for crate::pokka::Pokka {
    fn synthesize(&mut self, text: &str, _: &str, speed: f32) -> Result<SynthesizedAudio, String> {
        let mut samples = Vec::new();
        self.speak(
            text,
            speed,
            &crate::pocket::speech_updates::current(),
            &crate::pocket::settings::current_settings(),
            &|| false,
            &mut |chunk| samples.extend_from_slice(chunk),
        )?;
        Ok(SynthesizedAudio {
            samples,
            sample_rate: self.rate(),
        })
    }
}

impl Synth for TinyAvaEngine {
    fn synthesize(
        &mut self,
        text: &str,
        _voice: &str,
        speed: f32,
    ) -> Result<SynthesizedAudio, String> {
        // The selected pack determines the speaker.
        let samples =
            TinyAvaEngine::synthesize(self, text, speed).map_err(|err| err.to_string())?;
        Ok(SynthesizedAudio {
            samples,
            sample_rate: checked_rate(TinyAvaEngine::sample_rate(self))?,
        })
    }
}

impl Synth for ParadeeEngine {
    fn synthesize(
        &mut self,
        text: &str,
        voice: &str,
        speed: f32,
    ) -> Result<SynthesizedAudio, String> {
        let samples =
            ParadeeEngine::synthesize(self, text, voice, speed).map_err(|err| err.to_string())?;
        Ok(SynthesizedAudio {
            samples,
            sample_rate: checked_rate(ParadeeEngine::sample_rate(self))?,
        })
    }
}

impl Synth for PhononEngine {
    fn synthesize(
        &mut self,
        text: &str,
        voice: &str,
        speed: f32,
    ) -> Result<SynthesizedAudio, String> {
        let samples =
            PhononEngine::synthesize(self, text, voice, speed).map_err(|err| err.to_string())?;
        Ok(SynthesizedAudio {
            samples,
            sample_rate: checked_rate(PhononEngine::sample_rate(self))?,
        })
    }
}

impl Synth for ZonosEngine {
    fn synthesize(
        &mut self,
        text: &str,
        voice: &str,
        speed: f32,
    ) -> Result<SynthesizedAudio, String> {
        let samples =
            ZonosEngine::synthesize(self, text, voice, speed).map_err(|err| err.to_string())?;
        Ok(SynthesizedAudio {
            samples,
            sample_rate: checked_rate(ZonosEngine::sample_rate(self))?,
        })
    }
}

/// Load the Persian engine for `voice`: Tiny Ava for Tiny Ava, Pocket for the
/// Pocket voices, Piper for the rest. Load failures are returned verbatim —
/// never a Piper fallback.
pub fn load_persian_engine(
    models_root: &std::path::Path,
    voice: PersianVoice,
) -> Result<Box<dyn Synth>, String> {
    match voice {
        PersianVoice::PokkaMana | PersianVoice::PokkaRavi | PersianVoice::PokkaRaviMini => {
            crate::pokka::Pokka::open(&models_root.join(voice.dir_name()).join(voice.model_file()))
                .map(|v| Box::new(v) as Box<dyn Synth>)
        }
        PersianVoice::ManaDariush => crate::local_voice::load(&models_root.join(voice.dir_name())),
        PersianVoice::Parisa => {
            TinyAvaEngine::parisa(&models_root.join(voice.dir_name()).join(voice.model_file()))
                .map(|v| Box::new(v) as Box<dyn Synth>)
                .map_err(|err| err.to_string())
        }
        PersianVoice::Mana | PersianVoice::AvaDariush => match TinyAvaEngine::from_file(
            &models_root.join(voice.dir_name()).join(voice.model_file()),
        ) {
            Ok(engine) => Ok(Box::new(engine) as Box<dyn Synth>),
            Err(err) => Err(err.to_string()),
        },
        PersianVoice::Pocket | PersianVoice::PocketV2 | PersianVoice::PocketDariush => {
            match PocketEngine::load(models_root, voice) {
                Ok(engine) => Ok(Box::new(engine) as Box<dyn Synth>),
                Err(err) => Err(err.to_string()),
            }
        }
        _ => match PiperEngine::load(models_root, voice) {
            Ok(engine) => Ok(Box::new(engine) as Box<dyn Synth>),
            Err(err) => Err(err.to_string()),
        },
    }
}

/// Load the English engine for `variant`: Phonon for Phonon, Paradee for
/// Paradee, Zonos for Zonos, Kokoro for the Kokoro variants. Errors come
/// back via `to_string()`.
pub fn load_english_engine(
    models_root: &std::path::Path,
    variant: ModelVariant,
) -> Result<Box<dyn Synth>, String> {
    match variant {
        ModelVariant::Phonon => match PhononEngine::load(models_root) {
            Ok(engine) => Ok(Box::new(engine) as Box<dyn Synth>),
            Err(err) => Err(err.to_string()),
        },
        ModelVariant::Paradee => match ParadeeEngine::load(models_root) {
            Ok(engine) => Ok(Box::new(engine) as Box<dyn Synth>),
            Err(err) => Err(err.to_string()),
        },
        ModelVariant::Zonos => match ZonosEngine::load(models_root) {
            Ok(engine) => Ok(Box::new(engine) as Box<dyn Synth>),
            Err(err) => Err(err.to_string()),
        },
        _ => match KokoroEngine::load(models_root, variant) {
            Ok(engine) => Ok(Box::new(engine) as Box<dyn Synth>),
            Err(err) => Err(err.to_string()),
        },
    }
}

impl Synth for PiperEngine {
    fn synthesize(
        &mut self,
        text: &str,
        _voice: &str,
        speed: f32,
    ) -> Result<SynthesizedAudio, String> {
        // A Piper model is a single voice; the voice string is ignored.
        let samples = PiperEngine::synthesize(self, text, speed).map_err(|err| err.to_string())?;
        Ok(SynthesizedAudio {
            samples,
            sample_rate: checked_rate(PiperEngine::sample_rate(self))?,
        })
    }
}

/// Audio output interface (the real [`AudioSink`] or a test fake).
pub trait Output: Send {
    fn enqueue(&mut self, id: u64, samples: &[f32], sample_rate: u32) -> Result<(), String>;
    /// Queue an owned buffer, avoiding a copy for output implementations that
    /// can retain the allocation.
    fn enqueue_owned(
        &mut self,
        id: u64,
        samples: Vec<f32>,
        sample_rate: u32,
    ) -> Result<(), String> {
        self.enqueue(id, &samples, sample_rate)
    }
    fn pause(&mut self);
    fn resume(&mut self);
    fn clear(&mut self);
    fn close_if_idle(&mut self);
    /// Wire the channel receiving [`SinkEvent`]s (called once by spawn).
    fn set_event_sender(&mut self, sender: mpsc::Sender<SinkEvent>);
    /// Open the output early when a non-zero wake-up profile is configured.
    /// The returned silence rate is the output rate, not the voice's rate.
    fn start_wake_up(&mut self) -> Option<(OutputWakeUp, u32)> {
        None
    }
    /// Called before each `enqueue`: `Some` when that enqueue will (re)open
    /// the output, naming the device and the silence it needs to wake up
    /// (see [`AudioSink::wake_up`]).
    fn wake_up(&mut self) -> Option<OutputWakeUp> {
        None
    }
}

impl Output for AudioSink {
    fn start_wake_up(&mut self) -> Option<(OutputWakeUp, u32)> {
        AudioSink::start_wake_up(self)
    }

    fn wake_up(&mut self) -> Option<OutputWakeUp> {
        AudioSink::wake_up(self)
    }

    fn enqueue(&mut self, id: u64, samples: &[f32], sample_rate: u32) -> Result<(), String> {
        AudioSink::enqueue(self, id, samples, sample_rate).map_err(|err| err.to_string())
    }

    fn enqueue_owned(
        &mut self,
        id: u64,
        samples: Vec<f32>,
        sample_rate: u32,
    ) -> Result<(), String> {
        AudioSink::enqueue_owned(self, id, samples, sample_rate).map_err(|err| err.to_string())
    }

    fn pause(&mut self) {
        AudioSink::pause(self);
    }

    fn resume(&mut self) {
        AudioSink::resume(self);
    }

    fn clear(&mut self) {
        AudioSink::clear(self);
    }

    fn close_if_idle(&mut self) {
        AudioSink::close_if_idle(self);
    }

    fn set_event_sender(&mut self, sender: mpsc::Sender<SinkEvent>) {
        AudioSink::set_event_sender(self, sender);
    }
}

/// Player configuration (`voice`/`speed`/`persian_voice` can be changed
/// later; they apply from the next synthesized chunk).
#[derive(Debug, Clone)]
pub struct PlayerConfig {
    pub voice: String,
    pub speed: f32,
    /// Idle time after which the engines are dropped (`None` = keep loaded).
    pub unload_after: Option<Duration>,
    pub sanitizer_options: SanitizerOptions,
    pub pronunciations: Pronunciations,
    pub normalize: NormalizeOptions,
    pub persian_voice: PersianVoice,
    /// Emit a [`PlayerEvent::Latency`] per reading (off by default).
    pub debug_latency: bool,
}

/// Playback state (see [`PlayerEvent::State`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerState {
    Idle,
    Loading,
    Playing,
    Paused,
}

/// Events emitted by the player.
#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    State(PlayerState),
    /// A new playlist: every chunk's text, in order. Emitted once per `play`,
    /// before any `Loading` state.
    Playlist(Vec<String>),
    /// A chunk started playing (`index` of `count`, display text, and the
    /// chunk's speech length, excluding the trailing pause silence).
    Chunk {
        index: usize,
        count: usize,
        text: String,
        duration: Duration,
    },
    Finished,
    /// Always the full message (engine load errors verbatim).
    Error(String),
    /// First-audio timing for a reading (only when `debug_latency` is set):
    /// milliseconds from `play` to chunk 1 enqueued, engine load and chunk 1
    /// synth time within it, and chunk 1's char count.
    Latency {
        read_to_first_ms: u64,
        load_ms: u64,
        synth_ms: u64,
        chars: usize,
    },
    /// Audio is starting on an output device that was idle: the device and
    /// the wake-up silence played before the speech (zero when the device
    /// has no wake-up profile).
    OutputDevice {
        device: OutputDevice,
        wake_up: Duration,
    },
}

/// Commands sent to the controller thread.
enum Command {
    Play(String),
    Pause,
    Resume,
    Toggle,
    Stop,
    Next,
    Previous,
    Jump(usize),
    SetVoice(String),
    SetSpeed(f32),
    SetUnloadAfter(Option<Duration>),
    SetPronunciations(Pronunciations),
    SetNormalize(NormalizeOptions),
    SetPersianVoice(PersianVoice),
    Prewarm,
    Shutdown,
    Sink(SinkEvent),
}

/// Playback handle with cheap `&self` methods, usable from any thread.
pub struct Player {
    commands: mpsc::Sender<Command>,
}

impl Player {
    /// Spawn the controller thread with two lazily-loaded engines: the
    /// English `factory` (called on the first `play` with English text, and
    /// after every idle unload) and the Persian `persian_factory` (called only
    /// when the first Persian chunk is reached). Returns the handle plus the
    /// event receiver.
    pub fn spawn(
        config: PlayerConfig,
        factory: Box<dyn FnMut() -> Result<Box<dyn Synth>, String> + Send>,
        persian_factory: Box<dyn FnMut() -> Result<Box<dyn Synth>, String> + Send>,
        output: impl Output + 'static,
    ) -> (Self, mpsc::Receiver<PlayerEvent>) {
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let (sink_tx, sink_rx) = mpsc::channel();
        let mut output = output;
        output.set_event_sender(sink_tx);
        // Merge sink events into the command channel so the controller blocks
        // on a single channel (`recv_timeout`, never polling). The forwarder
        // idles in `recv` (zero idle CPU) and exits with the controller.
        let forward_tx = command_tx.clone();
        std::thread::spawn(move || {
            for event in sink_rx {
                if forward_tx.send(Command::Sink(event)).is_err() {
                    break;
                }
            }
        });
        // Build the normalizer's rules off the playback path, so the first
        // chunk of the first reading doesn't pay for them.
        let warm_options = config.normalize;
        std::thread::spawn(move || {
            let _ = crate::normalize::normalize("1", warm_options);
        });
        let controller = Controller::new(
            config,
            factory,
            persian_factory,
            output,
            command_rx,
            event_tx,
        );
        std::thread::spawn(move || controller.run());
        (
            Self {
                commands: command_tx,
            },
            event_rx,
        )
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// Interrupt anything playing and read `text`.
    pub fn play(&self, text: impl Into<String>) {
        self.send(Command::Play(text.into()));
    }

    pub fn pause(&self) {
        self.send(Command::Pause);
    }

    pub fn resume(&self) {
        self.send(Command::Resume);
    }

    pub fn toggle(&self) {
        self.send(Command::Toggle);
    }

    pub fn stop(&self) {
        self.send(Command::Stop);
    }

    /// Jump to the next chunk (finishes playback at the last chunk).
    pub fn next(&self) {
        self.send(Command::Next);
    }

    /// Jump to the previous chunk (restarts chunk 0 at the start).
    pub fn previous(&self) {
        self.send(Command::Previous);
    }

    /// Jump to chunk `index`. Ignored while idle or when out of range.
    pub fn jump(&self, index: usize) {
        self.send(Command::Jump(index));
    }

    pub fn set_voice(&self, voice: impl Into<String>) {
        self.send(Command::SetVoice(voice.into()));
    }

    pub fn set_speed(&self, speed: f32) {
        self.send(Command::SetSpeed(speed));
    }

    pub fn set_unload_after(&self, after: Option<Duration>) {
        self.send(Command::SetUnloadAfter(after));
    }

    pub fn set_pronunciations(&self, pronunciations: Pronunciations) {
        self.send(Command::SetPronunciations(pronunciations));
    }

    /// Change the normalizer passes; applies from the next chunk.
    pub fn set_normalize(&self, options: NormalizeOptions) {
        self.send(Command::SetNormalize(options));
    }

    /// Switch the Persian voice; applies from the next chunk (the loaded
    /// Persian synth is dropped when the voice changed).
    pub fn set_persian_voice(&self, voice: PersianVoice) {
        self.send(Command::SetPersianVoice(voice));
    }

    /// Load the English engine in the background when idle and unloaded, so
    /// the next reading starts fast. No-op when already loaded or busy;
    /// emits `Loading`→`Idle` only when it actually loaded.
    pub fn prewarm(&self) {
        self.send(Command::Prewarm);
    }

    pub fn shutdown(&self) {
        self.send(Command::Shutdown);
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
    }
}

/// Item synthesized and handed to the output, awaiting `ItemFinished`.
struct Inflight {
    id: u64,
    index: usize,
    duration: Duration,
    /// Wake-up silence ahead of chunk `index` (no `Chunk` event of its own;
    /// the chunk's event fires once the silence is done).
    wake_up: bool,
}

// Exclude the current item, whose remaining time is unknown, and device
// wake-up silence. Bound the extra queue by time and by item count even
// if a voice returns empty or unusually short audio.
fn needs_reserve(queue: &VecDeque<Inflight>, seconds: usize) -> bool {
    if seconds == 0 || queue.len() >= MAX_INFLIGHT + seconds {
        return false;
    }
    let ahead: Duration = queue
        .iter()
        .filter(|item| !item.wake_up)
        .skip(1)
        .map(|item| item.duration)
        .sum();
    ahead < Duration::from_secs(seconds as u64)
}

struct Controller<O: Output> {
    ravi_buffer_seconds: usize,
    voice: String,
    speed: f32,
    unload_after: Option<Duration>,
    sanitizer_options: SanitizerOptions,
    pronunciations: Pronunciations,
    normalize: NormalizeOptions,
    persian_voice: PersianVoice,
    debug_latency: bool,
    factory: Box<dyn FnMut() -> Result<Box<dyn Synth>, String> + Send>,
    persian_factory: Box<dyn FnMut() -> Result<Box<dyn Synth>, String> + Send>,
    output: O,
    english: Option<Box<dyn Synth>>,
    persian: Option<Box<dyn Synth>>,
    commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<PlayerEvent>,
    state: PlayerState,
    /// Bumped on every `play`/`stop`/jump; results tagged with an older
    /// generation are stale and discarded.
    generation: u64,
    chunks: Vec<SpeechChunk>,
    /// Next chunk index to synthesize.
    synth_next: usize,
    /// Index playback continues from (last started chunk, or jump target).
    cursor: usize,
    inflight: VecDeque<Inflight>,
    next_id: u64,
    /// Result synthesized but not yet enqueued: (generation, chunk index,
    /// samples with trailing pause silence, sample rate, speech duration
    /// excluding the pause silence).
    pending_synth: Option<(u64, usize, Vec<f32>, u32, Duration)>,
    /// Whether the output is paused (independent of `state`: stop-while-paused
    /// stays paused until the next `play` resumes it).
    output_paused: bool,
    /// When the player entered idle (schedules stream close + engine unload).
    idle_since: Option<Instant>,
    /// When the player entered `Paused` (schedules the engine unload while
    /// paused; the stream stays open so resume continues the queued audio).
    paused_since: Option<Instant>,
    /// Engines were dropped while paused: synthesis waits for resume instead
    /// of reloading them for the lookahead.
    unloaded_while_paused: bool,
    stream_closed: bool,
    /// Latency probe for the current reading (only when `debug_latency`).
    latency_play_start: Option<Instant>,
    latency_load: Duration,
    latency_synth: Option<Duration>,
    latency_pending: bool,
}

impl<O: Output> Controller<O> {
    fn new(
        config: PlayerConfig,
        factory: Box<dyn FnMut() -> Result<Box<dyn Synth>, String> + Send>,
        persian_factory: Box<dyn FnMut() -> Result<Box<dyn Synth>, String> + Send>,
        output: O,
        commands: mpsc::Receiver<Command>,
        events: mpsc::Sender<PlayerEvent>,
    ) -> Self {
        Self {
            ravi_buffer_seconds: 0,
            voice: config.voice,
            speed: config.speed,
            unload_after: config.unload_after,
            sanitizer_options: config.sanitizer_options,
            pronunciations: config.pronunciations,
            normalize: config.normalize,
            persian_voice: config.persian_voice,
            debug_latency: config.debug_latency,
            factory,
            persian_factory,
            output,
            english: None,
            persian: None,
            commands,
            events,
            state: PlayerState::Idle,
            generation: 0,
            chunks: Vec::new(),
            synth_next: 0,
            cursor: 0,
            inflight: VecDeque::new(),
            next_id: 0,
            pending_synth: None,
            output_paused: false,
            idle_since: None,
            paused_since: None,
            unloaded_while_paused: false,
            stream_closed: true,
            latency_play_start: None,
            latency_load: Duration::ZERO,
            latency_synth: None,
            latency_pending: false,
        }
    }

    fn run(mut self) {
        loop {
            // Drain every pending command first so stop/play take effect
            // within one chunk's synth time.
            while let Ok(command) = self.commands.try_recv() {
                if matches!(command, Command::Shutdown) {
                    return;
                }
                self.handle(command);
            }
            // Enqueue the previous synth result unless a command superseded it.
            self.flush_pending();
            // Synthesize one chunk when playing and lookahead allows.
            if self.wants_synth() {
                self.synthesize_next();
                continue;
            }
            // Nothing to do: block until the next command or idle deadline.
            match self.idle_timeout() {
                Some(timeout) => match self.commands.recv_timeout(timeout) {
                    Ok(Command::Shutdown) => return,
                    Ok(command) => self.handle(command),
                    Err(mpsc::RecvTimeoutError::Timeout) => self.fire_idle_deadlines(),
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                },
                None => match self.commands.recv() {
                    Ok(Command::Shutdown) | Err(_) => return,
                    Ok(command) => self.handle(command),
                },
            }
        }
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Play(text) => self.play(text),
            Command::Pause => {
                if self.state == PlayerState::Playing {
                    self.output.pause();
                    self.output_paused = true;
                    self.set_state(PlayerState::Paused);
                }
            }
            Command::Resume => {
                if self.state == PlayerState::Paused {
                    self.output.resume();
                    self.output_paused = false;
                    self.set_state(PlayerState::Playing);
                }
            }
            Command::Toggle => match self.state {
                PlayerState::Playing => {
                    self.output.pause();
                    self.output_paused = true;
                    self.set_state(PlayerState::Paused);
                }
                PlayerState::Paused => {
                    self.output.resume();
                    self.output_paused = false;
                    self.set_state(PlayerState::Playing);
                }
                PlayerState::Idle | PlayerState::Loading => {}
            },
            Command::Stop => self.stop(),
            Command::Next => self.next(),
            Command::Previous => self.previous(),
            Command::Jump(index) => {
                if matches!(self.state, PlayerState::Playing | PlayerState::Paused)
                    && index < self.chunks.len()
                {
                    self.jump_to(index);
                }
            }
            Command::SetVoice(voice) => self.voice = voice,
            Command::SetSpeed(speed) => self.speed = speed,
            Command::SetUnloadAfter(after) => self.unload_after = after,
            Command::SetPronunciations(pronunciations) => self.pronunciations = pronunciations,
            Command::SetNormalize(options) => self.normalize = options,
            Command::SetPersianVoice(voice) => {
                if self.persian_voice != voice {
                    self.persian_voice = voice;
                    // The new voice loads on the next Persian chunk.
                    self.persian = None;
                }
            }
            Command::Prewarm => self.prewarm(),
            Command::Shutdown => {}
            Command::Sink(SinkEvent::ItemFinished(id)) => self.item_finished(id),
            Command::Sink(SinkEvent::Error(message)) => self.fail(message),
        }
    }

    /// Interrupt anything playing and read `text`.
    fn play(&mut self, text: String) {
        self.reset_playlist();
        if self.debug_latency {
            self.latency_play_start = Some(Instant::now());
            self.latency_load = Duration::ZERO;
            self.latency_synth = None;
            self.latency_pending = true;
        }
        if self.persian_voice == PersianVoice::PokkaRavi {
            self.ravi_buffer_seconds =
                crate::pocket::settings::current_settings().ravi_buffer_seconds;
        }
        self.chunks = prepare(&text, &self.sanitizer_options, &self.pronunciations);
        self.cursor = 0;
        self.idle_since = None;
        if self.chunks.is_empty() {
            // Same message as a direct synth call on empty input.
            self.fail(EngineError::NoAudio(text).to_string());
            return;
        }
        self.emit(PlayerEvent::Playlist(
            self.chunks.iter().map(|chunk| chunk.text.clone()).collect(),
        ));
        if self.output_paused {
            self.output.resume();
            self.output_paused = false;
        }
        // A Bluetooth/USB endpoint can need silence before speech is audible.
        // Queue that silence now so its wait overlaps model load and synthesis
        // instead of being added after both.
        if let Some((wake, rate)) = self.output.start_wake_up() {
            self.emit(PlayerEvent::OutputDevice {
                device: wake.device,
                wake_up: wake.lead,
            });
            if !self.enqueue_wake_up(wake.lead, rate, 0) {
                return;
            }
        }
        // Load the English engine up front when the text needs it (so `Loading`
        // still comes before `Playing`); the Persian synth loads lazily when
        // its first chunk is reached, so English-only use never touches it.
        let needs_english = self
            .chunks
            .iter()
            .any(|chunk| chunk_language(&chunk.text) == Lang::English);
        if needs_english && self.english.is_none() {
            self.set_state(PlayerState::Loading);
            let load_start = self.debug_latency.then(Instant::now);
            let created = (self.factory)();
            if let Some(start) = load_start {
                self.latency_load += start.elapsed();
            }
            match created {
                Ok(engine) => self.english = Some(engine),
                Err(message) => {
                    self.fail(message);
                    return;
                }
            }
        }
        self.set_state(PlayerState::Playing);
    }

    /// Load the English engine while idle so the next reading starts fast.
    /// No-op when already loaded or not idle; on success emits
    /// `Loading`→`Idle` and arms the unload timer, on failure the error.
    fn prewarm(&mut self) {
        if self.state != PlayerState::Idle || self.english.is_some() {
            return;
        }
        self.set_state(PlayerState::Loading);
        match (self.factory)() {
            Ok(engine) => {
                self.english = Some(engine);
                self.set_state(PlayerState::Idle);
                self.note_idle();
            }
            Err(message) => self.fail(message),
        }
    }

    fn stop(&mut self) {
        self.reset_playlist();
        self.set_state(PlayerState::Idle);
        self.note_idle();
    }

    /// Discard the playlist and queued audio; stale synth results and finish
    /// events are dropped by the generation check.
    fn reset_playlist(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.output.clear();
        self.inflight.clear();
        self.pending_synth = None;
        self.chunks.clear();
        self.synth_next = 0;
        self.latency_play_start = None;
        self.latency_synth = None;
        self.latency_pending = false;
    }

    fn next(&mut self) {
        if self.chunks.is_empty()
            || !matches!(self.state, PlayerState::Playing | PlayerState::Paused)
        {
            return;
        }
        if self.cursor + 1 >= self.chunks.len() {
            self.finish_playback();
            return;
        }
        self.jump_to(self.cursor + 1);
    }

    fn previous(&mut self) {
        if self.chunks.is_empty()
            || !matches!(self.state, PlayerState::Playing | PlayerState::Paused)
        {
            return;
        }
        self.jump_to(self.cursor.saturating_sub(1));
    }

    fn jump_to(&mut self, target: usize) {
        // Like `reset_playlist` but keeps the playlist: the jump target
        // refers to the current chunks.
        self.generation = self.generation.wrapping_add(1);
        self.output.clear();
        self.inflight.clear();
        self.pending_synth = None;
        self.cursor = target;
        self.synth_next = target;
    }

    /// Natural end of playback (or `next` at the last chunk).
    fn finish_playback(&mut self) {
        self.reset_playlist();
        self.emit(PlayerEvent::Finished);
        self.set_state(PlayerState::Idle);
        self.note_idle();
    }

    /// Stop playback with an error (synth, enqueue, engine-load or sink error).
    fn fail(&mut self, message: String) {
        self.reset_playlist();
        self.emit(PlayerEvent::Error(message));
        self.set_state(PlayerState::Idle);
        self.note_idle();
    }

    fn note_idle(&mut self) {
        self.idle_since = Some(Instant::now());
        self.stream_closed = false;
    }

    fn item_finished(&mut self, id: u64) {
        let Some(pos) = self.inflight.iter().position(|item| item.id == id) else {
            return; // Stale: cleared by play/stop/jump.
        };
        let was_head = pos == 0;
        self.inflight.remove(pos);
        if was_head
            && let Some(head) = self.inflight.front()
            && !head.wake_up
        {
            // The next item starts playing now.
            let index = head.index;
            let duration = head.duration;
            self.cursor = index;
            if let Some(chunk) = self.chunks.get(index) {
                let text = chunk.text.clone();
                let count = self.chunks.len();
                self.emit(PlayerEvent::Chunk {
                    index,
                    count,
                    text,
                    duration,
                });
            }
        }
        if self.inflight.is_empty() && self.synth_next >= self.chunks.len() {
            self.finish_playback();
        }
    }

    fn wants_synth(&self) -> bool {
        (self.state == PlayerState::Playing
            || (self.state == PlayerState::Paused && !self.unloaded_while_paused))
            && self.pending_synth.is_none()
            && self.synth_next < self.chunks.len()
            && (self.inflight.len() < MAX_INFLIGHT
                || (self.state == PlayerState::Playing
                    && self.persian_voice == PersianVoice::PokkaRavi
                    && needs_reserve(&self.inflight, self.ravi_buffer_seconds)
                    && chunk_language(&self.chunks[self.synth_next].text) == Lang::Persian))
    }

    /// Make sure the synth for `lang` is loaded, creating it on demand (the
    /// Persian synth is created only when its first chunk is reached). Returns
    /// false after failing the playback on a factory error.
    fn ensure_engine(&mut self, lang: Lang) -> bool {
        let loaded = match lang {
            Lang::English => self.english.is_some(),
            Lang::Persian => self.persian.is_some(),
        };
        if loaded {
            return true;
        }
        let resume_state = self.state;
        self.set_state(PlayerState::Loading);
        let load_start = (self.debug_latency && self.latency_pending).then(Instant::now);
        let created = match lang {
            Lang::English => (self.factory)(),
            Lang::Persian => (self.persian_factory)(),
        };
        if let Some(start) = load_start {
            self.latency_load += start.elapsed();
        }
        match created {
            Ok(engine) => {
                match lang {
                    Lang::English => self.english = Some(engine),
                    Lang::Persian => self.persian = Some(engine),
                }
                self.set_state(resume_state);
                true
            }
            Err(message) => {
                self.fail(message);
                false
            }
        }
    }

    /// Synthesize one chunk (the slow step; commands are re-checked after),
    /// routed to the English or Persian synth by the chunk's language.
    fn synthesize_next(&mut self) {
        let index = self.synth_next;
        let Some(chunk) = self.chunks.get(index).cloned() else {
            return;
        };
        let lang = chunk_language(&chunk.text);
        if !self.ensure_engine(lang) {
            return;
        }
        let spoken = spoken_text(&chunk.text, lang, &self.pronunciations, self.normalize);
        let voice = match lang {
            Lang::English => self.voice.clone(),
            Lang::Persian => self.persian_voice.id().to_string(),
        };
        let speed = self.speed;
        let time_synth = self.debug_latency && self.latency_pending && index == 0;
        let synth_start = time_synth.then(Instant::now);
        let engine = match lang {
            Lang::English => self.english.as_mut(),
            Lang::Persian => self.persian.as_mut(),
        };
        if let Some(engine) = engine {
            match engine.synthesize(&spoken, &voice, speed) {
                Ok(audio) => {
                    if let Some(start) = synth_start {
                        self.latency_synth = Some(start.elapsed());
                    }
                    let mut samples = audio.samples;
                    let rate = audio.sample_rate;
                    let duration = if rate == 0 {
                        Duration::ZERO
                    } else {
                        Duration::from_secs_f64(samples.len() as f64 / f64::from(rate))
                    };
                    let silence = (chunk.pause_after.seconds() * f64::from(rate)) as usize;
                    samples.resize(samples.len() + silence, 0.0);
                    self.pending_synth = Some((self.generation, index, samples, rate, duration));
                }
                Err(message) => self.fail(message),
            }
        }
    }

    /// Enqueue the pending synth result unless a command superseded it.
    fn flush_pending(&mut self) {
        let Some((generation, index, samples, rate, duration)) = self.pending_synth.take() else {
            return;
        };
        if generation != self.generation
            || !matches!(self.state, PlayerState::Playing | PlayerState::Paused)
            || index != self.synth_next
        {
            return; // Stale: a play/stop/jump superseded it.
        }
        if let Some(wake) = self.output.wake_up() {
            self.emit(PlayerEvent::OutputDevice {
                device: wake.device,
                wake_up: wake.lead,
            });
            if !wake.lead.is_zero() && !self.enqueue_wake_up(wake.lead, rate, index) {
                return;
            }
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        match self.output.enqueue_owned(id, samples, rate) {
            Ok(()) => {
                let was_empty = self.inflight.is_empty();
                self.inflight.push_back(Inflight {
                    id,
                    index,
                    duration,
                    wake_up: false,
                });
                self.synth_next = index + 1;
                if self.debug_latency && self.latency_pending && index == 0 {
                    self.latency_pending = false;
                    let read_to_first_ms = self
                        .latency_play_start
                        .map(|start| start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64)
                        .unwrap_or(0);
                    let chars = self
                        .chunks
                        .first()
                        .map_or(0, |chunk| chunk.text.chars().count());
                    self.emit(PlayerEvent::Latency {
                        read_to_first_ms,
                        load_ms: self.latency_load.as_millis().min(u128::from(u64::MAX)) as u64,
                        synth_ms: self
                            .latency_synth
                            .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
                            .unwrap_or(0),
                        chars,
                    });
                }
                if was_empty && let Some(chunk) = self.chunks.get(index) {
                    // Became the head: it starts playing now.
                    self.cursor = index;
                    let text = chunk.text.clone();
                    let count = self.chunks.len();
                    self.emit(PlayerEvent::Chunk {
                        index,
                        count,
                        text,
                        duration,
                    });
                }
            }
            Err(message) => self.fail(message),
        }
    }

    /// Queue `lead` of silence ahead of chunk `index` so a sleeping output
    /// device is awake for its first words. Returns false after failing the
    /// playback on an output error.
    fn enqueue_wake_up(&mut self, lead: Duration, rate: u32, index: usize) -> bool {
        let frames = (lead.as_secs_f64() * f64::from(rate)).round() as usize;
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        match self.output.enqueue_owned(id, vec![0.0; frames], rate) {
            Ok(()) => {
                self.inflight.push_back(Inflight {
                    id,
                    index,
                    duration: lead,
                    wake_up: true,
                });
                true
            }
            Err(message) => {
                self.fail(message);
                false
            }
        }
    }

    fn engines_loaded(&self) -> bool {
        self.english.is_some() || self.persian.is_some()
    }

    /// How long the idle wait may block: none when busy or fully settled,
    /// otherwise until the next stream-close/unload deadline.
    fn idle_timeout(&self) -> Option<Duration> {
        if self.state == PlayerState::Paused {
            let since = self.paused_since?;
            let after = self.unload_after.filter(|_| self.engines_loaded())?;
            return Some(after.saturating_sub(since.elapsed()));
        }
        if self.state != PlayerState::Idle {
            return None;
        }
        let since = self.idle_since?;
        let mut timeout: Option<Duration> = None;
        if !self.stream_closed {
            timeout = Some(STREAM_CLOSE_AFTER.saturating_sub(since.elapsed()));
        }
        if (self.english.is_some() || self.persian.is_some())
            && let Some(after) = self.unload_after
        {
            let unload_in = after.saturating_sub(since.elapsed());
            timeout = Some(timeout.map_or(unload_in, |current| current.min(unload_in)));
        }
        timeout
    }

    /// Fire due idle deadlines (stream close, engine unload, or engine unload
    /// while paused); emits nothing.
    fn fire_idle_deadlines(&mut self) {
        if self.state == PlayerState::Paused {
            if let Some(since) = self.paused_since
                && let Some(after) = self.unload_after
                && self.engines_loaded()
                && since.elapsed() >= after
            {
                self.english = None;
                self.persian = None;
                self.unloaded_while_paused = true;
            }
            return;
        }
        if self.state != PlayerState::Idle {
            return;
        }
        let Some(since) = self.idle_since else {
            return;
        };
        if !self.stream_closed && since.elapsed() >= STREAM_CLOSE_AFTER {
            self.output.close_if_idle();
            self.stream_closed = true;
        }
        if (self.english.is_some() || self.persian.is_some())
            && let Some(after) = self.unload_after
            && since.elapsed() >= after
        {
            self.english = None;
            self.persian = None;
        }
    }

    /// Emit a state event only on change.
    fn set_state(&mut self, state: PlayerState) {
        if self.state != state {
            match state {
                PlayerState::Paused => self.paused_since = Some(Instant::now()),
                PlayerState::Playing | PlayerState::Idle => {
                    self.paused_since = None;
                    self.unloaded_while_paused = false;
                }
                // A load while paused returns to `Paused`, restarting its timer.
                PlayerState::Loading => {}
            }
            self.state = state;
            self.emit(PlayerEvent::State(state));
        }
    }

    fn emit(&self, event: PlayerEvent) {
        let _ = self.events.send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    const EVENT_TIMEOUT: Duration = Duration::from_secs(5);

    struct FakeState {
        enqueued: Vec<(u64, usize, u32)>,
        pauses: usize,
        resumes: usize,
        clears: usize,
        closes: usize,
        sender: Option<mpsc::Sender<SinkEvent>>,
        /// Returned by the next `wake_up` call only (the stream then counts
        /// as open, like the real sink).
        wake: Option<OutputWakeUp>,
    }

    #[derive(Clone)]
    struct FakeOutput {
        shared: Arc<Mutex<FakeState>>,
    }

    impl FakeOutput {
        fn new() -> (Self, Arc<Mutex<FakeState>>) {
            let shared = Arc::new(Mutex::new(FakeState {
                enqueued: Vec::new(),
                pauses: 0,
                resumes: 0,
                clears: 0,
                closes: 0,
                sender: None,
                wake: None,
            }));
            (
                Self {
                    shared: Arc::clone(&shared),
                },
                shared,
            )
        }

        fn finish(shared: &Arc<Mutex<FakeState>>, id: u64) {
            shared
                .lock()
                .unwrap()
                .sender
                .as_ref()
                .unwrap()
                .send(SinkEvent::ItemFinished(id))
                .unwrap();
        }

        fn enqueued_ids(shared: &Arc<Mutex<FakeState>>) -> Vec<u64> {
            shared
                .lock()
                .unwrap()
                .enqueued
                .iter()
                .map(|item| item.0)
                .collect()
        }
    }

    impl Output for FakeOutput {
        fn start_wake_up(&mut self) -> Option<(OutputWakeUp, u32)> {
            let mut state = self.shared.lock().unwrap();
            if state.wake.as_ref().is_some_and(|wake| !wake.lead.is_zero()) {
                return state.wake.take().map(|wake| (wake, 48_000));
            }
            None
        }

        fn wake_up(&mut self) -> Option<OutputWakeUp> {
            self.shared.lock().unwrap().wake.take()
        }

        fn enqueue(&mut self, id: u64, samples: &[f32], sample_rate: u32) -> Result<(), String> {
            self.shared
                .lock()
                .unwrap()
                .enqueued
                .push((id, samples.len(), sample_rate));
            Ok(())
        }

        fn pause(&mut self) {
            self.shared.lock().unwrap().pauses += 1;
        }

        fn resume(&mut self) {
            self.shared.lock().unwrap().resumes += 1;
        }

        fn clear(&mut self) {
            self.shared.lock().unwrap().clears += 1;
        }

        fn close_if_idle(&mut self) {
            self.shared.lock().unwrap().closes += 1;
        }

        fn set_event_sender(&mut self, sender: mpsc::Sender<SinkEvent>) {
            self.shared.lock().unwrap().sender = Some(sender);
        }
    }

    #[derive(Clone)]
    struct FakeSynth {
        rate: u32,
        delay: Duration,
        fail_on: Option<String>,
        calls: Arc<Mutex<Vec<(String, String, f32)>>>,
    }

    impl FakeSynth {
        fn new() -> Self {
            Self {
                rate: 24_000,
                delay: Duration::ZERO,
                fail_on: None,
                calls: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    impl Synth for FakeSynth {
        fn synthesize(
            &mut self,
            text: &str,
            voice: &str,
            speed: f32,
        ) -> Result<SynthesizedAudio, String> {
            self.calls
                .lock()
                .unwrap()
                .push((text.to_string(), voice.to_string(), speed));
            if let Some(fail) = &self.fail_on
                && text.contains(fail)
            {
                return Err(format!("synth failed for: {text}"));
            }
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
            Ok(SynthesizedAudio {
                samples: vec![0.5; text.len()],
                sample_rate: self.rate,
            })
        }
    }

    fn test_config(unload_after: Option<Duration>) -> PlayerConfig {
        PlayerConfig {
            voice: "test-voice".to_string(),
            speed: 1.0,
            unload_after,
            sanitizer_options: SanitizerOptions::default(),
            pronunciations: Pronunciations::new(Vec::new()),
            // These tests assert the exact text the voice receives; the
            // normalizer has its own test below.
            normalize: NormalizeOptions {
                normalize_text: false,
                respell_names: false,
                date_order: crate::normalize::DateOrder::MonthFirst,
            },
            persian_voice: PersianVoice::Amir,
            debug_latency: false,
        }
    }

    fn counting_factory(
        synth: FakeSynth,
        count: Arc<AtomicUsize>,
    ) -> Box<dyn FnMut() -> Result<Box<dyn Synth>, String> + Send> {
        Box::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(synth.clone()) as Box<dyn Synth>)
        })
    }

    /// Spawn a player with fakes; returns (player, events, output state, factory count).
    fn spawn_player(
        unload_after: Option<Duration>,
        synth: FakeSynth,
    ) -> (
        Player,
        mpsc::Receiver<PlayerEvent>,
        Arc<Mutex<FakeState>>,
        Arc<AtomicUsize>,
        FakeSynth,
    ) {
        let (player, events, shared, count, _, synth, _) =
            spawn_bilingual(unload_after, synth, FakeSynth::new());
        (player, events, shared, count, synth)
    }

    /// Spawn a player with separate English and Persian fakes; returns
    /// (player, events, output state, english count, persian count,
    /// english synth, persian synth).
    #[allow(clippy::type_complexity)]
    fn spawn_bilingual(
        unload_after: Option<Duration>,
        english: FakeSynth,
        persian: FakeSynth,
    ) -> (
        Player,
        mpsc::Receiver<PlayerEvent>,
        Arc<Mutex<FakeState>>,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
        FakeSynth,
        FakeSynth,
    ) {
        let (output, shared) = FakeOutput::new();
        let english_count = Arc::new(AtomicUsize::new(0));
        let persian_count = Arc::new(AtomicUsize::new(0));
        let (player, events) = Player::spawn(
            test_config(unload_after),
            counting_factory(english.clone(), Arc::clone(&english_count)),
            counting_factory(persian.clone(), Arc::clone(&persian_count)),
            output,
        );
        (
            player,
            events,
            shared,
            english_count,
            persian_count,
            english,
            persian,
        )
    }

    fn next_event(events: &mpsc::Receiver<PlayerEvent>) -> PlayerEvent {
        events
            .recv_timeout(EVENT_TIMEOUT)
            .expect("timed out waiting for player event")
    }

    fn expect_no_event(events: &mpsc::Receiver<PlayerEvent>) {
        match events.recv_timeout(Duration::from_millis(200)) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("player event channel closed"),
            Ok(event) => panic!("expected no event, got {event:?}"),
        }
    }

    fn wait_for_enqueued(shared: &Arc<Mutex<FakeState>>, count: usize) {
        let start = Instant::now();
        while shared.lock().unwrap().enqueued.len() < count {
            assert!(
                start.elapsed() < EVENT_TIMEOUT,
                "timed out waiting for {count} enqueues"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_for_calls(synth: &FakeSynth, count: usize) {
        let start = Instant::now();
        while synth.calls.lock().unwrap().len() < count {
            assert!(
                start.elapsed() < EVENT_TIMEOUT,
                "timed out waiting for {count} synth calls"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_for_closes(shared: &Arc<Mutex<FakeState>>) {
        let start = Instant::now();
        while shared.lock().unwrap().closes < 1 {
            assert!(
                start.elapsed() < EVENT_TIMEOUT,
                "timed out waiting for close_if_idle"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn chunk(index: usize, count: usize, text: &str) -> PlayerEvent {
        chunk_with_rate(index, count, text, 24_000)
    }

    /// Expected `Chunk` event: the fake synth emits one sample per byte of
    /// text, so the speech duration is `text.len() / rate` seconds.
    fn chunk_with_rate(index: usize, count: usize, text: &str, rate: u32) -> PlayerEvent {
        PlayerEvent::Chunk {
            index,
            count,
            text: text.to_string(),
            duration: Duration::from_secs_f64(text.len() as f64 / f64::from(rate)),
        }
    }

    /// Consume the `Playlist` event every `play` emits; returns its texts.
    fn drain_playlist(events: &mpsc::Receiver<PlayerEvent>) -> Vec<String> {
        match next_event(events) {
            PlayerEvent::Playlist(texts) => texts,
            event => panic!("expected Playlist, got {event:?}"),
        }
    }

    #[test]
    fn three_chunk_play_event_order() {
        let (player, events, shared, factory_count, _) = spawn_player(None, FakeSynth::new());
        player.play("One. Two. Three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        wait_for_enqueued(&shared, 3);
        // Enqueued samples are the synth output plus trailing pause silence.
        let chunks = prepare(
            "One. Two. Three.",
            &SanitizerOptions::default(),
            &Pronunciations::new(Vec::new()),
        );
        assert_eq!(chunks.len(), 3);
        {
            let enqueued = &shared.lock().unwrap().enqueued;
            for (i, entry) in enqueued.iter().enumerate() {
                let expected =
                    chunks[i].text.len() + (chunks[i].pause_after.seconds() * 24_000.0) as usize;
                assert_eq!(entry.1, expected, "chunk {i}");
                assert_eq!(entry.2, 24_000, "chunk {i}");
            }
        }
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[0]);
        assert_eq!(next_event(&events), chunk(1, 3, "Two."));
        FakeOutput::finish(&shared, ids[1]);
        assert_eq!(next_event(&events), chunk(2, 3, "Three."));
        FakeOutput::finish(&shared, ids[2]);
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        assert_eq!(factory_count.load(Ordering::SeqCst), 1);
        player.shutdown();
    }

    #[test]
    fn wake_up_silence_plays_before_the_first_chunk() {
        let (player, events, shared, _, _) = spawn_player(None, FakeSynth::new());
        let device = OutputDevice {
            name: "JBL Flip 5".to_string(),
            id: Some("bluez_output.AA_BB.1".to_string()),
        };
        shared.lock().unwrap().wake = Some(OutputWakeUp {
            device: device.clone(),
            lead: Duration::from_millis(500),
        });
        player.play("One. Two.");
        // The output silence starts while the controller is still loading and
        // synthesizing, not after those steps.
        wait_for_enqueued(&shared, 1);
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::OutputDevice {
                device,
                wake_up: Duration::from_millis(500),
            }
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        wait_for_enqueued(&shared, 2);
        // Half a second of silence uses the output rate; synthesis uses 24 kHz.
        assert_eq!(shared.lock().unwrap().enqueued[0].1, 24_000);
        assert_eq!(shared.lock().unwrap().enqueued[0].2, 48_000);
        // The first chunk is not "now reading" while the silence plays.
        expect_no_event(&events);
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[0]);
        assert_eq!(next_event(&events), chunk(0, 2, "One."));
        wait_for_enqueued(&shared, 3);
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[1]);
        assert_eq!(next_event(&events), chunk(1, 2, "Two."));
        FakeOutput::finish(&shared, ids[2]);
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        // Only one enqueue of silence: the stream stayed open.
        assert_eq!(shared.lock().unwrap().enqueued.len(), 3);
        player.shutdown();
    }

    #[test]
    fn ravi_reserve_excludes_the_playing_item_and_wake_up() {
        let item = |s, wake_up| Inflight {
            id: 1,
            index: 0,
            duration: Duration::from_secs(s),
            wake_up,
        };
        let mut q = VecDeque::from([
            item(1, true),
            item(30, false),
            item(2, false),
            item(3, false),
        ]);
        assert!(needs_reserve(&q, 6));
        assert!(!needs_reserve(&q, 5));
        assert!(!needs_reserve(&q, 0));
        q.extend((0..6).map(|_| item(0, false)));
        assert!(!needs_reserve(&q, 6));
    }

    #[test]
    fn lookahead_never_exceeds_two() {
        let (player, events, shared, _, _) = spawn_player(None, FakeSynth::new());
        player.play("One. Two. Three. Four. Five. Six.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 6, "One."));
        // Without any finish, only head + 2 ahead are enqueued, then it stops.
        wait_for_enqueued(&shared, 3);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(shared.lock().unwrap().enqueued.len(), 3);
        // Each finish lets exactly one more chunk through; in flight (enqueued
        // minus finished) never exceeds head + 2.
        for finished in 0..6 {
            let ids = FakeOutput::enqueued_ids(&shared);
            FakeOutput::finish(&shared, ids[finished]);
            let total = 3 + (finished + 1).min(3);
            wait_for_enqueued(&shared, total);
            std::thread::sleep(Duration::from_millis(50));
            let enqueued = shared.lock().unwrap().enqueued.len();
            assert_eq!(enqueued, total);
            assert!(enqueued - (finished + 1) <= MAX_INFLIGHT);
        }
        for (index, text) in ["Two.", "Three.", "Four.", "Five.", "Six."]
            .iter()
            .enumerate()
        {
            assert_eq!(next_event(&events), chunk(index + 1, 6, text));
        }
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        player.shutdown();
    }

    #[test]
    fn stop_mid_play_clears_output_and_idles() {
        let (player, events, shared, _, _) = spawn_player(None, FakeSynth::new());
        player.play("One. Two. Three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        wait_for_enqueued(&shared, 3);
        let ids = FakeOutput::enqueued_ids(&shared);
        player.stop();
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        assert_eq!(shared.lock().unwrap().clears, 2); // play + stop
        // Stale finishes produce nothing.
        for id in ids {
            FakeOutput::finish(&shared, id);
        }
        expect_no_event(&events);
        player.shutdown();
    }

    #[test]
    fn new_play_discards_stale_chunks() {
        let (player, events, shared, factory_count, _) = spawn_player(None, FakeSynth::new());
        player.play("One. Two. Three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        wait_for_enqueued(&shared, 3);
        let old_ids = FakeOutput::enqueued_ids(&shared);
        player.play("Alpha. Beta.");
        drain_playlist(&events);
        // Still playing: no state event, straight to the new first chunk.
        assert_eq!(next_event(&events), chunk(0, 2, "Alpha."));
        wait_for_enqueued(&shared, 5);
        let new_ids: Vec<u64> = FakeOutput::enqueued_ids(&shared)[3..].to_vec();
        // Finishing the old items emits no old-text Chunk events.
        for id in old_ids {
            FakeOutput::finish(&shared, id);
        }
        expect_no_event(&events);
        FakeOutput::finish(&shared, new_ids[0]);
        assert_eq!(next_event(&events), chunk(1, 2, "Beta."));
        FakeOutput::finish(&shared, new_ids[1]);
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        assert_eq!(factory_count.load(Ordering::SeqCst), 1); // engine kept
        player.shutdown();
    }

    #[test]
    fn next_and_previous_jump() {
        let (player, events, shared, _, _) = spawn_player(None, FakeSynth::new());
        player.play("One. Two. Three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        wait_for_enqueued(&shared, 3);
        player.next();
        assert_eq!(next_event(&events), chunk(1, 3, "Two."));
        wait_for_enqueued(&shared, 5);
        player.previous();
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        wait_for_enqueued(&shared, 8);
        player.previous(); // At 0: restarts chunk 0.
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        wait_for_enqueued(&shared, 11);
        let ids = FakeOutput::enqueued_ids(&shared);
        for id in &ids[8..] {
            FakeOutput::finish(&shared, *id);
        }
        assert_eq!(next_event(&events), chunk(1, 3, "Two."));
        assert_eq!(next_event(&events), chunk(2, 3, "Three."));
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        player.shutdown();
    }

    #[test]
    fn next_at_last_chunk_finishes() {
        let (player, events, shared, _, _) = spawn_player(None, FakeSynth::new());
        player.play("Hi.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 1, "Hi."));
        wait_for_enqueued(&shared, 1);
        player.next();
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        player.shutdown();
    }

    #[test]
    fn factory_error_surfaces_verbatim() {
        let (output, _) = FakeOutput::new();
        let (player, events) = Player::spawn(
            test_config(None),
            Box::new(move || -> Result<Box<dyn Synth>, String> { Err("boom-123".to_string()) }),
            Box::new(move || -> Result<Box<dyn Synth>, String> { Err("persian-boom".to_string()) }),
            output,
        );
        player.play("Hello.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::Error("boom-123".to_string())
        );
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        player.shutdown();
    }

    #[test]
    fn synth_error_stops_playback() {
        let synth = FakeSynth {
            fail_on: Some("Two.".to_string()),
            ..FakeSynth::new()
        };
        let (player, events, shared, _, _) = spawn_player(None, synth);
        player.play("One. Two. Three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        assert_eq!(
            next_event(&events),
            PlayerEvent::Error("synth failed for: Two.".to_string())
        );
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        assert_eq!(shared.lock().unwrap().clears, 2); // play + fail
        player.shutdown();
    }

    #[test]
    fn idle_unload_closes_stream_and_reloads_on_next_play() {
        let (player, events, shared, factory_count, _) =
            spawn_player(Some(Duration::from_millis(50)), FakeSynth::new());
        player.play("Hi.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 1, "Hi."));
        wait_for_enqueued(&shared, 1);
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[0]);
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        assert_eq!(factory_count.load(Ordering::SeqCst), 1);
        // Unload emits nothing and fires within 50 ms.
        expect_no_event(&events);
        // The stream is dropped ~2 s after the last item finished.
        wait_for_closes(&shared);
        assert_eq!(shared.lock().unwrap().closes, 1);
        // The next play reloads the engine (Loading again).
        player.play("Yo.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 1, "Yo."));
        assert_eq!(factory_count.load(Ordering::SeqCst), 2);
        wait_for_enqueued(&shared, 2);
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[1]);
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        player.shutdown();
    }

    #[test]
    fn paused_unload_drops_engine_and_resume_reloads_it() {
        let (player, events, shared, factory_count, _) =
            spawn_player(Some(Duration::from_millis(50)), FakeSynth::new());
        player.play("One. Two. Three. Four.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 4, "One."));
        // Head + 2 lookahead are queued; "Four." still needs the engine.
        wait_for_enqueued(&shared, 3);
        player.pause();
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Paused));
        // The unload fires 50 ms into the pause and emits nothing; a finished
        // item while paused must not reload the engine for the lookahead.
        expect_no_event(&events);
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[0]);
        assert_eq!(next_event(&events), chunk(1, 4, "Two."));
        expect_no_event(&events);
        assert_eq!(shared.lock().unwrap().enqueued.len(), 3);
        assert_eq!(factory_count.load(Ordering::SeqCst), 1);
        // Resume reloads it (Loading) and synthesizes the rest.
        player.resume();
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        wait_for_enqueued(&shared, 4);
        assert_eq!(factory_count.load(Ordering::SeqCst), 2);
        player.shutdown();
    }

    #[test]
    fn short_pause_keeps_engine_loaded() {
        let (player, events, shared, factory_count, _) =
            spawn_player(Some(Duration::from_secs(60)), FakeSynth::new());
        player.play("One. Two. Three. Four.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 4, "One."));
        wait_for_enqueued(&shared, 3);
        player.pause();
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Paused));
        player.resume();
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[0]);
        assert_eq!(next_event(&events), chunk(1, 4, "Two."));
        wait_for_enqueued(&shared, 4);
        assert_eq!(factory_count.load(Ordering::SeqCst), 1);
        player.shutdown();
    }

    #[test]
    fn no_unload_after_keeps_engine_loaded() {
        let (player, events, shared, factory_count, _) = spawn_player(None, FakeSynth::new());
        player.play("Hi.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 1, "Hi."));
        wait_for_enqueued(&shared, 1);
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[0]);
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        std::thread::sleep(Duration::from_millis(150));
        player.play("Yo.");
        drain_playlist(&events);
        // No Loading: the engine was kept.
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 1, "Yo."));
        assert_eq!(factory_count.load(Ordering::SeqCst), 1);
        wait_for_enqueued(&shared, 2);
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[1]);
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        player.shutdown();
    }

    #[test]
    fn pause_resume_toggle_and_stop_while_paused() {
        let (player, events, shared, _, _) = spawn_player(None, FakeSynth::new());
        player.play("One. Two. Three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        wait_for_enqueued(&shared, 3);
        player.pause();
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Paused));
        player.resume();
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        player.toggle();
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Paused));
        player.toggle();
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(shared.lock().unwrap().pauses, 2);
        assert_eq!(shared.lock().unwrap().resumes, 2);
        player.pause();
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Paused));
        player.stop();
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        // The next play resumes the still-paused output.
        player.play("Alpha. Beta.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 2, "Alpha."));
        assert_eq!(shared.lock().unwrap().resumes, 3);
        wait_for_enqueued(&shared, 5);
        let ids = FakeOutput::enqueued_ids(&shared);
        for id in &ids[3..] {
            FakeOutput::finish(&shared, *id);
        }
        assert_eq!(next_event(&events), chunk(1, 2, "Beta."));
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        player.shutdown();
    }

    #[test]
    fn set_voice_and_speed_apply_from_next_chunk() {
        let synth = FakeSynth {
            delay: Duration::from_millis(200),
            ..FakeSynth::new()
        };
        let (player, events, shared, _, synth) = spawn_player(None, synth);
        player.play("One. Two. Three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        // Wait until the second chunk's synth has started (old settings),
        // then change them: only the third chunk may use the new ones.
        wait_for_calls(&synth, 2);
        player.set_voice("after-voice");
        player.set_speed(1.5);
        wait_for_enqueued(&shared, 3);
        assert_eq!(
            *synth.calls.lock().unwrap(),
            [
                ("One.".to_string(), "test-voice".to_string(), 1.0),
                ("Two.".to_string(), "test-voice".to_string(), 1.0),
                ("Three.".to_string(), "after-voice".to_string(), 1.5),
            ]
        );
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[0]);
        assert_eq!(next_event(&events), chunk(1, 3, "Two."));
        FakeOutput::finish(&shared, ids[1]);
        assert_eq!(next_event(&events), chunk(2, 3, "Three."));
        FakeOutput::finish(&shared, ids[2]);
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        player.shutdown();
    }

    #[test]
    fn mixed_text_routes_each_chunk_to_its_language() {
        let english = FakeSynth::new();
        let persian = FakeSynth {
            rate: 22_050,
            ..FakeSynth::new()
        };
        let (player, events, shared, english_count, persian_count, english, persian) =
            spawn_bilingual(None, english, persian);
        player.play("Hello world. سلام دنیا. Goodbye.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 3, "Hello world."));
        // The Persian synth loads lazily when its first chunk is reached.
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        wait_for_enqueued(&shared, 3);
        assert_eq!(english_count.load(Ordering::SeqCst), 1);
        assert_eq!(persian_count.load(Ordering::SeqCst), 1);
        let english_texts: Vec<String> = english
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| call.0.clone())
            .collect();
        let persian_texts: Vec<String> = persian
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|call| call.0.clone())
            .collect();
        assert_eq!(english_texts, ["Hello world.", "Goodbye."]);
        assert_eq!(persian_texts, ["سلام دنیا."]);
        // Each item keeps its own engine's sample rate.
        let rates: Vec<u32> = shared
            .lock()
            .unwrap()
            .enqueued
            .iter()
            .map(|item| item.2)
            .collect();
        assert_eq!(rates, [24_000, 22_050, 24_000]);
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[0]);
        assert_eq!(
            next_event(&events),
            chunk_with_rate(1, 3, "سلام دنیا.", 22_050)
        );
        FakeOutput::finish(&shared, ids[1]);
        assert_eq!(next_event(&events), chunk(2, 3, "Goodbye."));
        FakeOutput::finish(&shared, ids[2]);
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        player.shutdown();
    }

    #[test]
    fn english_only_text_never_creates_persian_synth() {
        let (player, events, shared, english_count, persian_count, _, _) =
            spawn_bilingual(None, FakeSynth::new(), FakeSynth::new());
        player.play("One. Two. Three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        wait_for_enqueued(&shared, 3);
        let ids = FakeOutput::enqueued_ids(&shared);
        for id in ids {
            FakeOutput::finish(&shared, id);
        }
        assert_eq!(next_event(&events), chunk(1, 3, "Two."));
        assert_eq!(next_event(&events), chunk(2, 3, "Three."));
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        assert_eq!(english_count.load(Ordering::SeqCst), 1);
        assert_eq!(persian_count.load(Ordering::SeqCst), 0);
        player.shutdown();
    }

    #[test]
    fn persian_factory_error_surfaces_verbatim() {
        let (output, _) = FakeOutput::new();
        let english_count = Arc::new(AtomicUsize::new(0));
        let english_calls = Arc::clone(&english_count);
        let (player, events) = Player::spawn(
            test_config(None),
            Box::new(move || -> Result<Box<dyn Synth>, String> {
                english_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(FakeSynth::new()) as Box<dyn Synth>)
            }),
            Box::new(move || -> Result<Box<dyn Synth>, String> { Err("fa-boom-7".to_string()) }),
            output,
        );
        player.play("سلام دنیا.");
        drain_playlist(&events);
        // Persian-only text: no English load, straight to playing, then the
        // Persian load fails verbatim.
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::Error("fa-boom-7".to_string())
        );
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        assert_eq!(english_count.load(Ordering::SeqCst), 0);
        player.shutdown();
    }

    #[test]
    fn idle_unload_drops_both_engines() {
        let (player, events, shared, english_count, persian_count, _, _) = spawn_bilingual(
            Some(Duration::from_millis(50)),
            FakeSynth::new(),
            FakeSynth::new(),
        );
        player.play("Hello. سلام.");
        drain_playlist(&events);
        // Drain the first play: Loading, Playing, Chunk 0, Loading, Playing.
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 2, "Hello."));
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        wait_for_enqueued(&shared, 2);
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[0]);
        assert_eq!(next_event(&events), chunk(1, 2, "سلام."));
        FakeOutput::finish(&shared, ids[1]);
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        assert_eq!(english_count.load(Ordering::SeqCst), 1);
        assert_eq!(persian_count.load(Ordering::SeqCst), 1);
        // Idle unload emits nothing and drops both engines.
        expect_no_event(&events);
        player.play("Hi. سلام.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 2, "Hi."));
        wait_for_enqueued(&shared, 4);
        assert_eq!(english_count.load(Ordering::SeqCst), 2);
        assert_eq!(persian_count.load(Ordering::SeqCst), 2);
        player.shutdown();
    }

    #[test]
    fn set_persian_voice_drops_synth_only_when_changed() {
        let (player, events, shared, english_count, persian_count, _, _) =
            spawn_bilingual(None, FakeSynth::new(), FakeSynth::new());
        player.play("سلام.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 1, "سلام."));
        wait_for_enqueued(&shared, 1);
        assert_eq!(persian_count.load(Ordering::SeqCst), 1);
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[0]);
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        // Same voice: the loaded synth is kept.
        player.set_persian_voice(PersianVoice::Amir);
        player.play("سلام.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 1, "سلام."));
        wait_for_enqueued(&shared, 2);
        assert_eq!(persian_count.load(Ordering::SeqCst), 1);
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[1]);
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        // Changed voice: the synth reloads on the next Persian chunk.
        player.set_persian_voice(PersianVoice::Gyro);
        player.play("سلام.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 1, "سلام."));
        wait_for_enqueued(&shared, 3);
        assert_eq!(persian_count.load(Ordering::SeqCst), 2);
        // The English engine was never needed.
        assert_eq!(english_count.load(Ordering::SeqCst), 0);
        player.shutdown();
    }

    #[test]
    fn voice_reads_normalized_text_while_display_keeps_the_original() {
        let (player, events, shared, _, synth) = spawn_player(None, FakeSynth::new());
        player.set_normalize(NormalizeOptions::default());
        player.play("It weighs 2 kg.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        match next_event(&events) {
            PlayerEvent::Chunk { text, .. } => assert_eq!(text, "It weighs 2 kg."),
            event => panic!("expected Chunk, got {event:?}"),
        }
        wait_for_enqueued(&shared, 1);
        assert_eq!(synth.calls.lock().unwrap()[0].0, "It weighs two kilograms.");
        player.shutdown();
    }

    #[test]
    fn set_pronunciations_applies_from_next_chunk() {
        use crate::pronounce::PronunciationEntry;
        let synth = FakeSynth {
            delay: Duration::from_millis(200),
            ..FakeSynth::new()
        };
        let (player, events, shared, _, synth) = spawn_player(None, synth);
        player.play("SQL one. SQL two. SQL three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        // The test config starts with an empty dictionary; install the SQL
        // rule after the second chunk's synth has started.
        wait_for_calls(&synth, 2);
        player.set_pronunciations(Pronunciations::new(vec![PronunciationEntry::new(
            "SQL", "sequel",
        )]));
        wait_for_enqueued(&shared, 3);
        let calls = synth.calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].0, "SQL one.");
        assert_eq!(calls[1].0, "SQL two.");
        assert_eq!(calls[2].0, "sequel three.");
        player.shutdown();
    }

    #[test]
    fn prewarm_loads_when_idle_and_unloaded() {
        let (player, events, _, factory_count, _) = spawn_player(None, FakeSynth::new());
        player.prewarm();
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        assert_eq!(factory_count.load(Ordering::SeqCst), 1);
        // The next play reuses the warmed engine (no Loading).
        player.play("Hi.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 1, "Hi."));
        assert_eq!(factory_count.load(Ordering::SeqCst), 1);
        player.shutdown();
    }

    #[test]
    fn play_while_paused_interrupts_and_resumes_with_new_text() {
        let (player, events, shared, _, _) = spawn_player(None, FakeSynth::new());
        player.play("One. Two. Three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        wait_for_enqueued(&shared, 3);
        let old_ids = FakeOutput::enqueued_ids(&shared);
        player.pause();
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Paused));
        // A new copy while paused interrupts and resumes with the new text.
        player.play("Alpha. Beta.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 2, "Alpha."));
        wait_for_enqueued(&shared, 5);
        assert_eq!(shared.lock().unwrap().pauses, 1);
        assert_eq!(shared.lock().unwrap().resumes, 1);
        // Stale finishes of the old reading produce nothing.
        for id in old_ids {
            FakeOutput::finish(&shared, id);
        }
        expect_no_event(&events);
        let new_ids: Vec<u64> = FakeOutput::enqueued_ids(&shared)[3..].to_vec();
        FakeOutput::finish(&shared, new_ids[0]);
        assert_eq!(next_event(&events), chunk(1, 2, "Beta."));
        FakeOutput::finish(&shared, new_ids[1]);
        assert_eq!(next_event(&events), PlayerEvent::Finished);
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        player.shutdown();
    }

    #[test]
    fn prewarm_is_noop_when_loaded_or_busy() {
        let (player, events, shared, factory_count, _) = spawn_player(None, FakeSynth::new());
        player.prewarm();
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(next_event(&events), PlayerEvent::State(PlayerState::Idle));
        // Already loaded: silent.
        player.prewarm();
        expect_no_event(&events);
        assert_eq!(factory_count.load(Ordering::SeqCst), 1);
        // Busy: silent too.
        player.play("One. Two. Three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        wait_for_enqueued(&shared, 3);
        player.prewarm();
        expect_no_event(&events);
        assert_eq!(factory_count.load(Ordering::SeqCst), 1);
        player.shutdown();
    }

    #[test]
    fn latency_event_reports_first_audio_timing_when_enabled() {
        let (output, shared) = FakeOutput::new();
        let mut config = test_config(None);
        config.debug_latency = true;
        let (player, events) = Player::spawn(
            config,
            counting_factory(FakeSynth::new(), Arc::new(AtomicUsize::new(0))),
            counting_factory(FakeSynth::new(), Arc::new(AtomicUsize::new(0))),
            output,
        );
        player.play("Hello world. Second.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        // Latency arrives with the first enqueue, before its Chunk event.
        match next_event(&events) {
            PlayerEvent::Latency {
                read_to_first_ms,
                load_ms: _,
                synth_ms: _,
                chars,
            } => {
                assert_eq!(chars, "Hello world.".chars().count());
                assert!(read_to_first_ms < 5000, "{read_to_first_ms}");
            }
            event => panic!("expected Latency, got {event:?}"),
        }
        assert_eq!(next_event(&events), chunk(0, 2, "Hello world."));
        wait_for_enqueued(&shared, 2);
        player.shutdown();
    }

    #[test]
    fn playlist_arrives_before_loading_with_chunk_texts() {
        let (player, events, _, _, _) = spawn_player(None, FakeSynth::new());
        player.play("One. Two. Three.");
        let expected: Vec<String> = ["One.", "Two.", "Three."]
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(drain_playlist(&events), expected);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        player.shutdown();
    }

    #[test]
    fn chunk_duration_excludes_pause_silence() {
        let (player, events, shared, _, _) = spawn_player(None, FakeSynth::new());
        player.play("One. Two. Three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        // The fake synth emits one sample per byte at 24 kHz.
        match next_event(&events) {
            PlayerEvent::Chunk {
                index,
                count,
                text,
                duration,
            } => {
                assert_eq!((index, count), (0, 3));
                assert_eq!(text, "One.");
                assert_eq!(duration, Duration::from_secs_f64(4.0 / 24_000.0));
            }
            event => panic!("expected Chunk, got {event:?}"),
        }
        wait_for_enqueued(&shared, 3);
        // The last chunk's enqueued audio includes trailing pause silence...
        let chunks = prepare(
            "One. Two. Three.",
            &SanitizerOptions::default(),
            &Pronunciations::new(Vec::new()),
        );
        let silence = (chunks[2].pause_after.seconds() * 24_000.0) as usize;
        assert!(silence > 0, "test needs a chunk with pause silence");
        assert_eq!(
            shared.lock().unwrap().enqueued[2].1,
            chunks[2].text.len() + silence
        );
        // ...but its Chunk duration still excludes it.
        let ids = FakeOutput::enqueued_ids(&shared);
        FakeOutput::finish(&shared, ids[0]);
        assert_eq!(next_event(&events), chunk(1, 3, "Two."));
        FakeOutput::finish(&shared, ids[1]);
        assert_eq!(next_event(&events), chunk(2, 3, "Three."));
        player.shutdown();
    }

    #[test]
    fn jump_to_chunk_emits_that_chunk() {
        let (player, events, shared, _, _) = spawn_player(None, FakeSynth::new());
        player.play("One. Two. Three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        wait_for_enqueued(&shared, 3);
        player.jump(2);
        assert_eq!(next_event(&events), chunk(2, 3, "Three."));
        player.shutdown();
    }

    #[test]
    fn jump_out_of_range_and_while_idle_do_nothing() {
        let (player, events, shared, _, _) = spawn_player(None, FakeSynth::new());
        player.jump(0); // Idle: ignored.
        player.play("One. Two. Three.");
        drain_playlist(&events);
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Loading)
        );
        assert_eq!(
            next_event(&events),
            PlayerEvent::State(PlayerState::Playing)
        );
        assert_eq!(next_event(&events), chunk(0, 3, "One."));
        wait_for_enqueued(&shared, 3);
        player.jump(9); // Out of range: ignored.
        expect_no_event(&events);
        player.shutdown();
    }
}
