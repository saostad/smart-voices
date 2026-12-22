//! Persistent user settings (`settings.toml`).

use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::engine::{DEFAULT_PARADEE_VOICE, DEFAULT_VOICE, ModelVariant, PersianVoice};
use crate::phonon::DEFAULT_PHONON_VOICE;

/// Errors from loading or saving the settings file.
#[derive(Debug)]
pub enum SettingsError {
    /// The file couldn't be read or parsed; defaults are used instead.
    Load { path: PathBuf, message: String },
    /// The file couldn't be written.
    Save { path: PathBuf, message: String },
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SettingsError::Load { path, message } => write!(
                f,
                "Couldn't read settings from {}: {message}. Using defaults until it's fixed.",
                path.display()
            ),
            SettingsError::Save { path, message } => {
                write!(f, "Couldn't save settings to {}: {message}", path.display())
            }
        }
    }
}

impl Error for SettingsError {}

/// Global shortcut bindings, in `global_hotkey::hotkey::HotKey::from_str`
/// syntax (e.g. `"ctrl+alt+Space"`). An empty string disables that shortcut.
/// They apply on the next launch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shortcuts {
    /// Read the clipboard when idle, pause/resume while reading.
    pub read_or_pause: String,
    /// Stop reading.
    pub stop: String,
    /// Jump to the next chunk.
    pub next: String,
    /// Jump to the previous chunk.
    pub previous: String,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self {
            read_or_pause: "ctrl+alt+Space".to_string(),
            stop: "ctrl+alt+Period".to_string(),
            next: "ctrl+alt+ArrowRight".to_string(),
            previous: "ctrl+alt+ArrowLeft".to_string(),
        }
    }
}

/// Headless HTTP service settings. CLI flags override these for one run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerSettings {
    /// Whether the desktop tray app runs the HTTP server on `listen`.
    pub enabled: bool,
    pub listen: String,
    /// Empty means authentication is disabled.
    pub token_file: String,
    pub max_concurrency: usize,
    pub max_queue: usize,
    pub max_handlers: usize,
    pub linger_drain_bytes: usize,
    pub linger_secs: u64,
    pub max_lingering_rejections: usize,
    pub read_timeout_secs: u64,
    pub max_header_bytes: usize,
    pub accept_poll_ms: u64,
    pub max_chars: usize,
    pub max_body_bytes: usize,
    /// Zero keeps engines loaded indefinitely.
    pub idle_unload_secs: u64,
    /// Where the tray app serves the same API for the CLI and other clients.
    /// Port 0 picks a free port; `smart-voices` finds it by itself.
    pub tray_listen: String,
    /// How often the tray's API checks for new connections (it replaces
    /// `accept_poll_ms`, keeping the idle tray app quiet).
    pub tray_accept_poll_ms: u64,
}
impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: "127.0.0.1:7341".into(),
            token_file: String::new(),
            max_concurrency: 1,
            max_queue: 4,
            max_handlers: 16,
            linger_drain_bytes: 1048576,
            linger_secs: 2,
            max_lingering_rejections: 4,
            read_timeout_secs: 10,
            max_header_bytes: 16384,
            accept_poll_ms: 10,
            max_chars: 20000,
            max_body_bytes: 1048576,
            idle_unload_secs: 1200,
            tray_listen: "127.0.0.1:0".into(),
            tray_accept_poll_ms: 250,
        }
    }
}
impl ServerSettings {
    /// Whether `listen` accepts connections from other machines (non-loopback).
    pub fn allows_network_access(&self) -> bool {
        self.listen
            .parse::<std::net::SocketAddr>()
            .is_ok_and(|addr| !addr.ip().is_loopback())
    }

    /// Return a `listen` address with the same port, bound to all interfaces
    /// (`0.0.0.0` / `[::]`) when `allow` is true or loopback (`127.0.0.1` /
    /// `[::1]`) when false. A custom non-loopback address is kept when `allow`
    /// is true.
    pub fn with_network_access(&self, allow: bool) -> Result<String, String> {
        let addr = self
            .listen
            .parse::<std::net::SocketAddr>()
            .map_err(|_| "server.listen must be an IP address and port".to_string())?;
        if allow {
            if !addr.ip().is_loopback() {
                return Ok(self.listen.clone());
            }
            let ip = match addr {
                std::net::SocketAddr::V4(_) => {
                    std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
                }
                std::net::SocketAddr::V6(_) => {
                    std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
                }
            };
            Ok(std::net::SocketAddr::new(ip, addr.port()).to_string())
        } else {
            let ip = match addr {
                std::net::SocketAddr::V4(_) => std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                std::net::SocketAddr::V6(_) => std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
            };
            Ok(std::net::SocketAddr::new(ip, addr.port()).to_string())
        }
    }

    /// Whether any setting that affects a running HTTP server listener or
    /// worker pool differs from `other` (ignoring `enabled` and `tray_*`).
    pub fn runtime_config_differs(&self, other: &Self) -> bool {
        self.listen != other.listen
            || self.token_file != other.token_file
            || self.max_concurrency != other.max_concurrency
            || self.max_queue != other.max_queue
            || self.max_handlers != other.max_handlers
            || self.linger_drain_bytes != other.linger_drain_bytes
            || self.linger_secs != other.linger_secs
            || self.max_lingering_rejections != other.max_lingering_rejections
            || self.read_timeout_secs != other.read_timeout_secs
            || self.max_header_bytes != other.max_header_bytes
            || self.accept_poll_ms != other.accept_poll_ms
            || self.max_chars != other.max_chars
            || self.max_body_bytes != other.max_body_bytes
            || self.idle_unload_secs != other.idle_unload_secs
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.linger_secs == 0
            || self.linger_secs > u32::MAX.into()
            || self.linger_drain_bytes == 0
            || self.max_lingering_rejections == 0
        {
            return Err("server linger_secs must be positive and at most u32::MAX; linger_drain_bytes and max_lingering_rejections must be positive".into());
        }
        self.listen
            .parse::<std::net::SocketAddr>()
            .map_err(|_| "server.listen must be an IP address and port")?;
        self.tray_listen
            .parse::<std::net::SocketAddr>()
            .map_err(|_| "server.tray_listen must be an IP address and port")?;
        if self.tray_accept_poll_ms == 0 || self.tray_accept_poll_ms > u32::MAX.into() {
            return Err("server.tray_accept_poll_ms must be positive and at most u32::MAX".into());
        }
        if self.read_timeout_secs == 0
            || self.read_timeout_secs > u32::MAX.into()
            || self.max_header_bytes == 0
            || self.accept_poll_ms == 0
            || self.accept_poll_ms > u32::MAX.into()
        {
            return Err("server read timeout and accept poll must be positive and at most u32::MAX; header limit must be positive".into());
        }
        if self.max_handlers == 0
            || self.max_concurrency == 0
            || self.max_chars == 0
            || self.max_body_bytes == 0
        {
            return Err("server concurrency, character and body limits must be positive".into());
        }
        if self.max_concurrency.checked_add(self.max_queue).is_none()
            || self.max_body_bytes == usize::MAX
        {
            return Err("server limits are too large".into());
        }
        Ok(())
    }
}

/// Longest wake-up silence an output device profile may ask for.
pub const MAX_WAKE_UP_MS: u32 = 5000;

/// Settings for one output device (`[output_devices."Device name"]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputDeviceProfile {
    /// Silence played before the first words when audio starts on this
    /// device after it was idle, so a speaker that sleeps when idle (most
    /// Bluetooth speakers) is awake before the speech starts. 0 = off.
    pub wake_up_ms: u32,
}

/// MP3 rates offered by the local voice comparison menu (kb/s).
pub(crate) const COMPARISON_RATES: [u16; 3] = [128, 192, 256];

/// User settings. Missing file entries fall back to [`Settings::default`];
/// unknown entries are ignored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub server: ServerSettings,
    /// Voice name (see `engine::VOICES`).
    pub voice: String,
    /// Phonon voice id: `"default"` (the checkpoint's own voice) or a
    /// catalog id (see `phonon::PHONON_VOICES`).
    pub phonon_voice: String,
    /// Paradee voice name (see `engine::PARADEE_VOICES`).
    pub paradee_voice: String,
    /// Zonos voice id (see `zonos::ZONOS_VOICES`).
    pub zonos_voice: String,
    /// Zonos runtime settings (`[zonos]` table).
    pub zonos: crate::zonos::ZonosSettings,
    /// Pocket runtime settings (`[pocket]` table).
    pub pocket: crate::pocket::settings::PocketSettings,
    /// Speech speed multiplier.
    pub speed: f32,
    /// Pause duration multiplier, in 0.01..=10.
    pub silence_scale: f32,
    /// Minimum pause duration in seconds.
    pub pause_min_seconds: f32,
    /// Maximum absolute amplitude considered silence.
    pub pause_amplitude: f32,
    /// Playback resampler cutoff relative to the lower Nyquist frequency.
    pub resample_cutoff_ratio: f32,
    /// Windowed-sinc zero crossings (quality/work tradeoff).
    pub resample_filter_zeros: u32,
    /// MP3 bitrate for local voice comparisons only.
    pub comparison_kbps: u16,
    /// Model variant.
    pub model: ModelVariant,
    /// Persian voice (serialized as its id, e.g. `"amir"`).
    pub persian_voice: PersianVoice,
    /// Watch the clipboard for new text.
    pub watch_clipboard: bool,
    /// Start reading automatically on new clipboard text.
    pub auto_read: bool,
    /// Minutes of idleness before unloading the model (0 = keep loaded).
    pub unload_after_minutes: u32,
    /// Show the reading panel while reading.
    pub show_reader: bool,
    /// Animate the tray icon while reading.
    pub animate_icon: bool,
    /// Read numbers, dates, money, codes, units and symbols the way a person
    /// says them (English voices).
    pub normalize_text: bool,
    /// Respell hard names and foreign words from the built-in lexicon
    /// (English voices). Off by default: it can hurt names a voice already
    /// says well.
    pub respell_names: bool,
    /// How to read a date like 09/10/2026 when nothing else in the text
    /// settles the order: `month_first` or `day_first`.
    pub date_order: crate::normalize::DateOrder,
    /// Global shortcut bindings (`[shortcuts]` table).
    pub shortcuts: Shortcuts,
    /// Per-device profiles, keyed by the output device name (as shown in
    /// the tray's Speaker Wake-Up menu) or, on Linux, the PulseAudio /
    /// PipeWire sink name.
    pub output_devices: BTreeMap<String, OutputDeviceProfile>,
}

impl Settings {
    /// The profile for an output device, matched by its display name or
    /// its system id (the Linux sink name).
    #[must_use]
    pub fn output_profile(&self, name: &str, id: Option<&str>) -> Option<&OutputDeviceProfile> {
        self.output_devices
            .get(name)
            .or_else(|| id.and_then(|id| self.output_devices.get(id)))
    }

    /// Set the wake-up silence for the device named `name` (with system id
    /// `id`); 0 removes its profile. A profile saved under the id is
    /// replaced by one under the name, so exactly one entry applies.
    pub fn set_wake_up_ms(&mut self, name: &str, id: Option<&str>, wake_up_ms: u32) {
        if let Some(id) = id {
            self.output_devices.remove(id);
        }
        if wake_up_ms == 0 {
            self.output_devices.remove(name);
        } else {
            self.output_devices
                .entry(name.to_string())
                .or_default()
                .wake_up_ms = wake_up_ms;
        }
    }

    /// The English voice of the selected model (the value under
    /// [`ModelVariant::voice_setting_key`]).
    #[must_use]
    pub fn english_voice(&self) -> &str {
        match self.model {
            ModelVariant::Fast | ModelVariant::Small => &self.voice,
            ModelVariant::Phonon => &self.phonon_voice,
            ModelVariant::Paradee => &self.paradee_voice,
            ModelVariant::Zonos => &self.zonos_voice,
        }
    }

    /// The normalizer passes these settings turn on.
    #[must_use]
    pub fn normalize_options(&self) -> crate::normalize::NormalizeOptions {
        crate::normalize::NormalizeOptions {
            normalize_text: self.normalize_text,
            respell_names: self.respell_names,
            date_order: self.date_order,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            server: ServerSettings::default(),
            voice: DEFAULT_VOICE.to_string(),
            phonon_voice: DEFAULT_PHONON_VOICE.to_string(),
            paradee_voice: DEFAULT_PARADEE_VOICE.to_string(),
            zonos_voice: crate::zonos::DEFAULT_ZONOS_VOICE.to_string(),
            zonos: crate::zonos::ZonosSettings::default(),
            pocket: crate::pocket::settings::PocketSettings::default(),
            speed: 1.0,
            silence_scale: 0.2,
            pause_min_seconds: 0.2,
            pause_amplitude: 0.01,
            resample_cutoff_ratio: 0.99,
            resample_filter_zeros: 6,
            comparison_kbps: 192,
            model: ModelVariant::Fast,
            persian_voice: PersianVoice::Mana,
            watch_clipboard: true,
            auto_read: true,
            unload_after_minutes: 15,
            show_reader: true,
            animate_icon: true,
            normalize_text: true,
            respell_names: false,
            date_order: crate::normalize::DateOrder::MonthFirst,
            shortcuts: Shortcuts::default(),
            output_devices: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// Stricter check for values written from the CLI: speed range, voice
    /// catalogs and shortcut syntax on top of [`Settings::validate`]. Kept
    /// out of `validate` (used by `load`) so one stale voice or bad shortcut
    /// in an existing file doesn't discard every saved setting; the tray
    /// already repairs those field by field with a visible notice.
    pub fn validate_strict(&self) -> Result<(), String> {
        self.validate()?;
        if !self.speed.is_finite() || !(0.5..=2.0).contains(&self.speed) {
            return Err("speed must be between 0.5 and 2".into());
        }
        if !crate::engine::VOICES.contains(&self.voice.as_str()) {
            return Err("unknown voice; run smart-voices voices".into());
        }
        if !crate::phonon::is_known_voice(&self.phonon_voice) {
            return Err("unknown phonon_voice; run smart-voices voices --model phonon".into());
        }
        if !crate::engine::is_paradee_voice(&self.paradee_voice) {
            return Err("unknown paradee_voice; run smart-voices voices --model paradee".into());
        }
        if !crate::zonos::is_zonos_voice(&self.zonos_voice) {
            return Err("unknown zonos_voice; run smart-voices voices --model zonos".into());
        }
        for binding in [
            &self.shortcuts.read_or_pause,
            &self.shortcuts.stop,
            &self.shortcuts.next,
            &self.shortcuts.previous,
        ] {
            crate::shortcuts::parse_binding(binding)?;
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), String> {
        self.server.validate()?;
        self.zonos.validate()?;
        self.pocket.validate()?;
        if !self.silence_scale.is_finite() || !(0.01..=10.).contains(&self.silence_scale) {
            return Err("silence_scale must be between 0.01 and 10".into());
        }
        if !self.pause_min_seconds.is_finite() || self.pause_min_seconds <= 0. {
            return Err("pause_min_seconds must be positive and finite".into());
        }
        if !self.pause_amplitude.is_finite() || !(0.0..=1.).contains(&self.pause_amplitude) {
            return Err("pause_amplitude must be between 0 and 1".into());
        }
        if !self.resample_cutoff_ratio.is_finite()
            || !(0.0..=1.0).contains(&self.resample_cutoff_ratio)
            || self.resample_cutoff_ratio == 0.
        {
            return Err("resample_cutoff_ratio must be positive and at most 1".into());
        }
        if !COMPARISON_RATES.contains(&self.comparison_kbps) {
            return Err(format!(
                "comparison_kbps must be one of {COMPARISON_RATES:?}"
            ));
        }
        if !(1..=64).contains(&self.resample_filter_zeros) {
            return Err("resample_filter_zeros must be between 1 and 64".into());
        }
        for (name, profile) in &self.output_devices {
            if name.trim().is_empty() {
                return Err("output_devices names must not be empty".into());
            }
            if profile.wake_up_ms > MAX_WAKE_UP_MS {
                return Err(format!(
                    "output_devices.\"{name}\".wake_up_ms must be at most {MAX_WAKE_UP_MS}"
                ));
            }
        }
        Ok(())
    }

    /// Load settings from `path`. A missing file yields defaults with no
    /// error; an unreadable or invalid file yields defaults plus an error.
    /// The file is never overwritten here.
    pub fn load(path: &Path) -> (Settings, Option<SettingsError>) {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return (Settings::default(), None);
            }
            Err(err) => {
                return (
                    Settings::default(),
                    Some(SettingsError::Load {
                        path: path.to_path_buf(),
                        message: err.to_string(),
                    }),
                );
            }
        };
        match toml::from_str::<Settings>(&text).and_then(|s| {
            s.validate().map_err(serde::de::Error::custom)?;
            Ok(s)
        }) {
            Ok(settings) => (settings, None),
            Err(err) => (
                Settings::default(),
                Some(SettingsError::Load {
                    path: path.to_path_buf(),
                    message: err.to_string(),
                }),
            ),
        }
    }

    /// Save settings to `path`, creating parent dirs. Writes to `<path>.tmp`
    /// and renames so a crash never leaves a half-written file.
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        let save_err = |err: String| SettingsError::Save {
            path: path.to_path_buf(),
            message: err,
        };
        self.validate().map_err(save_err)?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|err| save_err(err.to_string()))?;
        }
        let text = toml::to_string(self).map_err(|err| save_err(err.to_string()))?;
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, text).map_err(|err| save_err(err.to_string()))?;
        std::fs::rename(&tmp, path).map_err(|err| save_err(err.to_string()))?;
        Ok(())
    }
}

/// Settings file path: `SMART_VOICES_CONFIG` when set, else
/// `dirs::config_dir()/smart-voices/settings.toml`.
pub fn settings_path() -> Option<PathBuf> {
    match std::env::var("SMART_VOICES_CONFIG") {
        Ok(path) if !path.is_empty() => Some(PathBuf::from(path)),
        _ => dirs::config_dir().map(|dir| dir.join("smart-voices").join("settings.toml")),
    }
}

// A scoped override lets synchronous CLI synthesis share the app's dynamic
// pause settings without changing the environment or writing a settings file.
thread_local! {
    static INVOCATION: std::cell::RefCell<Option<Settings>> = const { std::cell::RefCell::new(None) };
}
pub(crate) fn invocation_settings() -> Option<Settings> {
    INVOCATION.with(|slot| slot.borrow().clone())
}
pub(crate) fn with_invocation<T>(settings: &Settings, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Settings>);
    impl Drop for Restore {
        fn drop(&mut self) {
            INVOCATION.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(INVOCATION.with(|slot| slot.replace(Some(settings.clone()))));
    f()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::normalize::NormalizeOptions;

    #[test]
    fn load_keeps_file_with_stale_voice_and_bad_shortcut() {
        // The tray repairs these field by field; load must not discard the
        // whole file. Only the CLI's strict check rejects them.
        let settings = Settings {
            speed: 1.5,
            phonon_voice: "retired-voice".into(),
            shortcuts: Shortcuts {
                stop: "ctrl+alt+frobnicate".into(),
                ..Shortcuts::default()
            },
            ..Settings::default()
        };
        let dir = std::env::temp_dir().join(format!(
            "smart-voices-stale-settings-{}",
            std::process::id()
        ));
        let path = dir.join("settings.toml");
        settings.save(&path).unwrap();
        let (loaded, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "{err:?}");
        assert_eq!(loaded, settings);
        assert!(settings.validate_strict().is_err());
    }
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir() -> PathBuf {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "smart-voices-settings-test-{}-{id}",
            std::process::id()
        ))
    }

    #[test]
    fn round_trip_save_load() {
        let dir = unique_temp_dir();
        let path = dir.join("sub").join("settings.toml");
        let settings = Settings {
            server: ServerSettings::default(),
            voice: "bm_lewis".to_string(),
            phonon_voice: "NbpkqMVS3CJeq2j8".to_string(),
            paradee_voice: "bm_fable".to_string(),
            zonos_voice: "rupert".to_string(),
            zonos: crate::zonos::ZonosSettings {
                startup_timeout_secs: 30,
                request_timeout_secs: 90,
                use_gpu: true,
                server_path: "/opt/zonos3/zonos3-server".to_string(),
                batch_slots: 2,
                decoder_lanes: 3,
                rate_bytes_per_sec: 13.5,
                chunk_overhead_secs: 0.4,
                laci: false,
            },
            pocket: crate::pocket::settings::PocketSettings::default(),
            speed: 1.25,
            silence_scale: 0.2,
            pause_min_seconds: 0.2,
            pause_amplitude: 0.01,
            resample_cutoff_ratio: 0.99,
            resample_filter_zeros: 6,
            comparison_kbps: 128,
            model: ModelVariant::Small,
            persian_voice: PersianVoice::Gyro,
            watch_clipboard: false,
            auto_read: true,
            unload_after_minutes: 0,
            show_reader: false,
            animate_icon: false,
            normalize_text: false,
            respell_names: true,
            date_order: crate::normalize::DateOrder::DayFirst,
            shortcuts: Shortcuts {
                read_or_pause: String::new(),
                stop: "ctrl+alt+Q".to_string(),
                ..Shortcuts::default()
            },
            output_devices: BTreeMap::from([(
                "JBL Flip 5".to_string(),
                OutputDeviceProfile { wake_up_ms: 750 },
            )]),
        };
        settings.save(&path).unwrap();
        let (loaded, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(loaded, settings);
    }

    #[test]
    fn phonon_model_round_trips() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "model = \"phonon\"\n").unwrap();
        let (settings, err) = Settings::load(&path);
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings.model, ModelVariant::Phonon);
        settings.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("model = \"phonon\""), "saved form: {text}");
        let (reloaded, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(reloaded.model, ModelVariant::Phonon);
    }

    #[test]
    fn zonos_model_voice_and_runtime_settings_round_trip() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &path,
            "model = \"zonos\"\nzonos_voice = \"wyatt\"\n[zonos]\nstartup_timeout_secs = 45\n",
        )
        .unwrap();
        let (settings, err) = Settings::load(&path);
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings.model, ModelVariant::Zonos);
        assert_eq!(settings.english_voice(), "wyatt");
        assert_eq!(settings.zonos.startup_timeout_secs, 45);
        // Unset keys keep their defaults.
        assert_eq!(
            settings.zonos.request_timeout_secs,
            crate::zonos::ZonosSettings::default().request_timeout_secs
        );
        settings.save(&path).unwrap();
        let (reloaded, err) = Settings::load(&path);
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(reloaded, settings);
        // A zero timeout is rejected when the file loads, with a message
        // naming the key.
        std::fs::write(&path, "[zonos]\nrequest_timeout_secs = 0\n").unwrap();
        let (_, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        let message = err.expect("invalid timeout is reported").to_string();
        assert!(message.contains("zonos.request_timeout_secs"), "{message}");
        let strict = Settings {
            zonos_voice: "nobody".into(),
            ..Settings::default()
        };
        assert!(
            strict
                .validate_strict()
                .unwrap_err()
                .contains("zonos_voice")
        );
    }

    #[test]
    fn pocket_runtime_settings_round_trip() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "[pocket]\nmax_tokens = 30\n").unwrap();
        let (settings, err) = Settings::load(&path);
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings.pocket.max_tokens, 30);
        // Unset keys keep their defaults.
        assert_eq!(
            settings.pocket.min_tokens,
            crate::pocket::settings::PocketSettings::default().min_tokens
        );
        settings.save(&path).unwrap();
        let (reloaded, err) = Settings::load(&path);
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(reloaded, settings);
        // An out-of-range value is rejected when the file loads, with a
        // message naming the key.
        std::fs::write(&path, "[pocket]\nmax_tokens = 51\n").unwrap();
        let (_, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        let message = err.expect("invalid max_tokens is reported").to_string();
        assert!(message.contains("pocket.max_tokens"), "{message}");
    }

    #[test]
    fn paradee_model_and_voice_round_trip() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "model = \"paradee\"\nparadee_voice = \"bm_fable\"\n").unwrap();
        let (settings, err) = Settings::load(&path);
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings.model, ModelVariant::Paradee);
        assert_eq!(settings.paradee_voice, "bm_fable");
        settings.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("model = \"paradee\""), "saved form: {text}");
        assert!(
            text.contains("paradee_voice = \"bm_fable\""),
            "saved form: {text}"
        );
        let (reloaded, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(reloaded, settings);
    }

    #[test]
    fn phonon_voice_round_trips() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "phonon_voice = \"NbpkqMVS3CJeq2j8\"\n").unwrap();
        let (settings, err) = Settings::load(&path);
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings.phonon_voice, "NbpkqMVS3CJeq2j8");
        settings.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("phonon_voice = \"NbpkqMVS3CJeq2j8\""),
            "saved form: {text}"
        );
        let (reloaded, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(reloaded.phonon_voice, "NbpkqMVS3CJeq2j8");
    }

    #[test]
    fn old_file_without_phonon_voice_loads_default() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "voice = \"bm_lewis\"\n").unwrap();
        let (settings, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings.phonon_voice, DEFAULT_PHONON_VOICE);
    }

    #[test]
    fn missing_file_yields_defaults_without_error() {
        let dir = unique_temp_dir();
        let (settings, err) = Settings::load(&dir.join("settings.toml"));
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn invalid_toml_yields_defaults_with_error() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "voice = [unclosed\n").unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let (settings, err) = Settings::load(&path);
        let after = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(settings, Settings::default());
        let err = err.expect("expected an error for invalid TOML");
        let msg = err.to_string();
        assert!(msg.contains(&path.to_string_lossy().into_owned()), "{msg}");
        assert!(msg.contains("Using defaults until it's fixed"), "{msg}");
        assert_eq!(
            before, after,
            "broken settings file must not be overwritten"
        );
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &path,
            "voice = \"bm_lewis\"\nfuture_option = 42\n[unknown_table]\nkey = true\n",
        )
        .unwrap();
        let (settings, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings.voice, "bm_lewis");
        assert_eq!(settings.speed, 1.0);
    }

    #[test]
    fn partial_file_fills_defaults() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "model = \"small\"\nauto_read = true\n").unwrap();
        let (settings, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(
            settings,
            Settings {
                model: ModelVariant::Small,
                auto_read: true,
                ..Settings::default()
            }
        );
    }

    #[test]
    fn old_file_without_model_loads_fast() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "voice = \"bm_lewis\"\n").unwrap();
        let (settings, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings.model, ModelVariant::Fast);
    }

    #[test]
    fn old_file_without_shortcuts_loads_defaults() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "voice = \"bm_lewis\"\nunload_after_minutes = 0\n").unwrap();
        let (settings, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings.voice, "bm_lewis");
        assert_eq!(settings.shortcuts, Shortcuts::default());
        assert_eq!(settings.persian_voice, PersianVoice::Mana);
    }

    #[test]
    fn persian_voice_serializes_as_its_id() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "persian_voice = \"reza_ibrahim\"\n").unwrap();
        let (settings, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings.persian_voice, PersianVoice::RezaIbrahim);
    }

    #[test]
    fn saved_persian_voice_stays_while_new_installs_default_to_tiny_ava() {
        // New installs (no key saved) get Tiny Ava.
        assert_eq!(Settings::default().persian_voice, PersianVoice::Mana);
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        // A voice saved before Tiny Ava existed keeps its saved choice:
        // nobody is silently switched.
        std::fs::write(&path, "persian_voice = \"pocket\"\n").unwrap();
        let (settings, err) = Settings::load(&path);
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings.persian_voice, PersianVoice::Pocket);
        assert_eq!(settings.persian_voice.id(), "pocket");
        // v2 keeps its own id.
        std::fs::write(&path, "persian_voice = \"pocket-v2\"\n").unwrap();
        let (settings, err) = Settings::load(&path);
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings.persian_voice, PersianVoice::PocketV2);
        // Old preferences load as Mana and save with the canonical v2 id.
        std::fs::write(&path, "persian_voice = \"tiny-ava\"\n").unwrap();
        let (settings, err) = Settings::load(&path);
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(settings.persian_voice, PersianVoice::Mana);
        let settings = Settings {
            persian_voice: PersianVoice::Mana,
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("persian_voice = \"tiny-ava-v2\""),
            "saved form: {text}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn partial_shortcuts_fill_defaults() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "[shortcuts]\nstop = \"\"\n").unwrap();
        let (settings, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(
            settings.shortcuts,
            Shortcuts {
                stop: String::new(),
                ..Shortcuts::default()
            }
        );
    }

    #[test]
    fn show_reader_defaults_to_true() {
        assert!(Settings::default().show_reader);
    }

    #[test]
    fn old_file_without_show_reader_loads_true() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "voice = \"bm_lewis\"\n").unwrap();
        let (settings, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert!(settings.show_reader);
    }

    #[test]
    fn show_reader_false_round_trips() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        let settings = Settings {
            show_reader: false,
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        let (loaded, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(loaded, settings);
        assert!(!loaded.show_reader);
    }

    #[test]
    fn old_file_without_normalizer_settings_uses_defaults() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "voice = \"af_heart\"\n").unwrap();
        let (loaded, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(loaded.normalize_options(), NormalizeOptions::default());
    }

    #[test]
    fn animate_icon_defaults_to_true() {
        assert!(Settings::default().animate_icon);
    }

    #[test]
    fn old_file_without_animate_icon_loads_true() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "voice = \"bm_lewis\"\n").unwrap();
        let (settings, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert!(settings.animate_icon);
    }

    #[test]
    fn animate_icon_false_round_trips() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        let settings = Settings {
            animate_icon: false,
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        let (loaded, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(loaded, settings);
        assert!(!loaded.animate_icon);
    }

    #[test]
    fn env_override_selects_settings_path() {
        let dir = unique_temp_dir();
        let path = dir.join("custom.toml");
        let key = "SMART_VOICES_CONFIG";
        let previous = std::env::var(key).ok();
        // SAFETY: no other test in this binary touches process env vars.
        unsafe {
            std::env::set_var(key, &path);
        }
        let resolved = settings_path();
        // SAFETY: same as above; restores the pre-test state.
        unsafe {
            match previous {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
        assert_eq!(resolved, Some(path));
    }

    #[test]
    fn output_device_profiles_load_match_and_validate() {
        let dir = unique_temp_dir();
        let path = dir.join("settings.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &path,
            "[output_devices.\"JBL Flip 5\"]\nwake_up_ms = 600\n\
             [output_devices.\"bluez_output.AA_BB.1\"]\nwake_up_ms = 900\n",
        )
        .unwrap();
        let (mut settings, err) = Settings::load(&path);
        assert!(err.is_none(), "unexpected error: {err:?}");
        // Matched by display name first, then by the system id.
        let by_name = settings.output_profile("JBL Flip 5", Some("bluez_output.XX.1"));
        assert_eq!(by_name.map(|p| p.wake_up_ms), Some(600));
        let by_id = settings.output_profile("Speaker", Some("bluez_output.AA_BB.1"));
        assert_eq!(by_id.map(|p| p.wake_up_ms), Some(900));
        // Devices without a profile (built-in speakers) get none.
        assert!(
            settings
                .output_profile("Built-in Audio Analog Stereo", None)
                .is_none()
        );
        // 0 removes the profile; a new device gets one; setting by name
        // replaces a profile saved under the device's id.
        settings.set_wake_up_ms("JBL Flip 5", None, 0);
        settings.set_wake_up_ms("Sony WH-1000XM4", None, 250);
        settings.set_wake_up_ms("Speaker", Some("bluez_output.AA_BB.1"), 400);
        assert!(!settings.output_devices.contains_key("bluez_output.AA_BB.1"));
        assert_eq!(
            settings
                .output_profile("Speaker", Some("bluez_output.AA_BB.1"))
                .map(|p| p.wake_up_ms),
            Some(400)
        );
        settings.save(&path).unwrap();
        let (reloaded, err) = Settings::load(&path);
        assert!(err.is_none(), "unexpected error: {err:?}");
        assert_eq!(reloaded, settings);
        assert!(reloaded.output_profile("JBL Flip 5", None).is_none());
        // Too long a wake-up is rejected with the key named.
        std::fs::write(
            &path,
            "[output_devices.\"JBL Flip 5\"]\nwake_up_ms = 5001\n",
        )
        .unwrap();
        let (_, err) = Settings::load(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        let message = err.expect("too long wake-up is reported").to_string();
        assert!(message.contains("wake_up_ms"), "{message}");
    }
}

#[cfg(test)]
mod pause_tests {
    use super::*;
    #[test]
    fn pause_validation() {
        let mut s = Settings::default();
        assert!(s.validate().is_ok());
        for v in [f32::NAN, f32::INFINITY, 0., 10.1] {
            s.silence_scale = v;
            assert!(s.validate().is_err());
        }
        s.silence_scale = 0.01;
        assert!(s.validate().is_ok());
        s.silence_scale = 10.;
        assert!(s.validate().is_ok());
        s.pause_min_seconds = 0.;
        assert!(s.validate().is_err());
        s.pause_min_seconds = 0.2;
        s.pause_amplitude = -0.1;
        assert!(s.validate().is_err());
    }

    #[test]
    fn server_network_access_toggles_host_preserving_port_and_custom_ips() {
        let mut s = ServerSettings::default();
        assert!(!s.enabled);
        assert!(!s.allows_network_access());
        assert_eq!(s.with_network_access(true).unwrap(), "0.0.0.0:7341");
        assert_eq!(s.with_network_access(false).unwrap(), "127.0.0.1:7341");

        s.listen = "0.0.0.0:8080".into();
        assert!(s.allows_network_access());
        assert_eq!(s.with_network_access(false).unwrap(), "127.0.0.1:8080");
        assert_eq!(s.with_network_access(true).unwrap(), "0.0.0.0:8080");

        // Custom LAN or Tailscale IP is preserved when network access stays on.
        s.listen = "192.168.88.26:7341".into();
        assert!(s.allows_network_access());
        assert_eq!(s.with_network_access(true).unwrap(), "192.168.88.26:7341");
        assert_eq!(s.with_network_access(false).unwrap(), "127.0.0.1:7341");

        // IPv6 loopback ↔ unspecified preserves port.
        s.listen = "[::1]:7341".into();
        assert!(!s.allows_network_access());
        assert_eq!(s.with_network_access(true).unwrap(), "[::]:7341");
        s.listen = "[::]:7341".into();
        assert!(s.allows_network_access());
        assert_eq!(s.with_network_access(false).unwrap(), "[::1]:7341");

        // Invalid address fails cleanly instead of silently rewriting.
        s.listen = "not-an-addr".into();
        assert!(!s.allows_network_access());
        assert!(s.with_network_access(true).is_err());

        // runtime_config_differs ignores enabled and tray_* keys.
        let a = ServerSettings::default();
        let mut b = a.clone();
        b.enabled = true;
        b.tray_listen = "127.0.0.1:9999".into();
        b.tray_accept_poll_ms = 500;
        assert!(!a.runtime_config_differs(&b));
        b.listen = "0.0.0.0:7341".into();
        assert!(a.runtime_config_differs(&b));
    }
}
