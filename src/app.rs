//! Tray application: a menu-bar icon driven by the player and the
//! clipboard watcher, with an optional reading panel window. The winit event
//! loop runs with `ControlFlow::Wait` (zero CPU when idle); while the panel is
//! open it wakes only for the auto-hide timer and word-highlight changes.
//! Player, clipboard, tray and menu events are forwarded into it from small
//! forwarder threads and the tray/menu global handlers. All UI updates run on
//! the main thread.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::time::{Duration, Instant};

use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use serde_json::Value;
use tray_icon::menu::{
    CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
    accelerator::Accelerator,
};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalPosition;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
#[cfg(target_os = "macos")]
use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
use winit::window::WindowId;

use crate::audio::{AudioSink, OutputDevice};
use crate::autostart;
use crate::clipboard::{self, ClipboardEvent, MIN_TEXT_LEN};
use crate::control::{ControlError, ControlHost, ControlRequest, PlaybackStatus};
use crate::download::{ProgressThrottle, progress_text};
use crate::engine::{
    ModelVariant, PARADEE_VOICES, PERSIAN_VOICES, PersianVoice, VOICES, grouped_english_voices,
    voice_display_name, voice_short_name,
};
use crate::icon;
use crate::models::{self, ModelId};
use crate::normalize::DateOrder;
use crate::notification;
use crate::phonon::{DEFAULT_PHONON_VOICE, PHONON_VOICES, PhononVoiceGroup};
use crate::pipeline::prepare;
use crate::player::{Player, PlayerConfig, PlayerEvent, PlayerState, Synth};
use crate::pronounce::{Pronunciations, pronunciations_path};
use crate::reader::model::ReaderModel;
use crate::reader::render::Painter;
use crate::reader::window::{PanelAction, ReaderWindow};
use crate::sanitize::SanitizerOptions;
use crate::server::HttpServerHandle;
use crate::settings::{Settings, settings_path};
use crate::shortcuts::{ShortcutAction, format_binding, parse_binding};
use crate::zonos::{ZONOS_VOICES, ZonosVoiceGroup};

/// Events forwarded into the event loop from worker threads and the
/// tray/menu global handlers.
enum AppEvent {
    Player(u64, PlayerEvent),
    Clipboard(ClipboardEvent),
    Tray(TrayIconEvent),
    Menu(MenuEvent),
    Shortcut(GlobalHotKeyEvent),
    #[cfg(target_os = "linux")]
    PortalShortcut(ShortcutAction),
    #[cfg(target_os = "linux")]
    PortalError(String),
    DownloadStarted(ModelId),
    DownloadProgress(ModelId, u64, Option<u64>),
    DownloadDone(Result<(), String>),
    ComparisonDone(Result<(), String>),
    ReaderPainter(Box<Result<Painter, String>>),
    /// Managed HTTP server thread exited unexpectedly.
    HttpServerExited(u64, Result<(), String>),
    /// A request from the HTTP API or CLI; the reply goes back on the channel.
    Control(ControlRequest, mpsc::Sender<Result<Value, ControlError>>),
}

/// Longest the API waits for the event loop to answer a control request.
const CONTROL_REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// The tray side of the HTTP API: requests run on the main thread like menu
/// clicks do.
struct TrayControl(Mutex<EventLoopProxy<AppEvent>>);

impl ControlHost for TrayControl {
    fn host(&self) -> &'static str {
        "tray"
    }

    fn call(&self, request: ControlRequest) -> Result<Value, ControlError> {
        let (reply, answer) = mpsc::channel();
        self.0
            .lock()
            .map_err(|_| {
                ControlError::new(500, "tray_unavailable", "The tray app isn't responding")
            })?
            .send_event(AppEvent::Control(request, reply))
            .map_err(|_| ControlError::new(503, "tray_closing", "The tray app is closing"))?;
        answer.recv_timeout(CONTROL_REPLY_TIMEOUT).map_err(|_| {
            ControlError::new(504, "tray_busy", "The tray app didn't answer in time")
        })?
    }
}

/// Longest status-line text, in characters.
const MAX_STATUS_CHARS: usize = 80;

/// Time between tray-icon animation frames while reading.
const ICON_FRAME_PERIOD: Duration = Duration::from_millis(400);

/// Truncate a status message to [`MAX_STATUS_CHARS`] characters
/// (char-boundary safe).
fn truncate_status(text: &str) -> String {
    if text.chars().count() <= MAX_STATUS_CHARS {
        return text.to_string();
    }
    text.chars().take(MAX_STATUS_CHARS).collect()
}

/// Speed choices in the Settings menu (a custom value from the file shows no
/// check but is kept).
const SPEEDS: [f32; 6] = [0.75, 1.0, 1.25, 1.5, 1.75, 2.0];

/// Idle-unload choices in the Settings menu: `unload_after_minutes` + label.
const UNLOAD_OPTIONS: [(u32, &str); 5] = [
    (1, "After 1 minute"),
    (5, "After 5 minutes"),
    (15, "After 15 minutes"),
    (60, "After 1 hour"),
    (0, "Never"),
];

/// Speaker wake-up choices in the Settings menu: `wake_up_ms` + label
/// (a custom value from the file shows no check but is kept).
const WAKE_UP_OPTIONS: [(u32, &str); 7] = [
    (0, "Off (no delay)"),
    (250, "¼ second"),
    (500, "½ second"),
    (1000, "1 second"),
    (1500, "1½ seconds"),
    (2000, "2 seconds"),
    (3000, "3 seconds"),
];

/// Header of the Speaker Wake-Up submenu: which device its choice applies to.
fn wake_up_device_label(device: Option<&OutputDevice>) -> String {
    match device {
        Some(device) => format!("For: {}", device.name),
        None => "For: unknown speaker (read something first)".to_string(),
    }
}

/// The current default output device, or `None` (with a warning) when it
/// can't be identified.
fn current_output_device() -> Option<OutputDevice> {
    use cpal::traits::HostTrait;
    let device = cpal::default_host().default_output_device()?;
    match crate::audio::describe_output_device(&device) {
        Ok(device) => Some(device),
        Err(err) => {
            eprintln!(
                "warn: fallback: true, attempted=output_device_name, reason={err}, taken=unknown_speaker_menu"
            );
            None
        }
    }
}

/// Menu label for a speed (`1.0` → `"1×"`, `1.25` → `"1.25×"`).
fn speed_label(speed: f32) -> String {
    format!("{speed}×")
}

/// Player idle timeout for `unload_after_minutes` (0 = keep loaded).
fn unload_duration(minutes: u32) -> Option<Duration> {
    if minutes == 0 {
        None
    } else {
        Some(Duration::from_secs(u64::from(minutes) * 60))
    }
}

fn menu_build_error(err: tray_icon::menu::Error) -> String {
    format!("Couldn't build the tray menu: {err}.")
}

/// Display-only accelerator for a menu item, from a shortcut binding. A
/// binding that doesn't parse (the hotkey error is already shown at startup)
/// or is empty (disabled) shows no accelerator.
fn menu_accelerator(binding: &str) -> Option<Accelerator> {
    if binding.trim().is_empty() {
        return None;
    }
    binding.parse().ok()
}

/// OS default-editor opener for a file (no shell string).
fn open_command(path: &Path) -> Command {
    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new("open");
        command.arg("-t").arg(path);
        command
    }
    #[cfg(target_os = "windows")]
    {
        let mut command = Command::new("cmd");
        command.arg("/C").arg("start").arg("").arg(path);
        command
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let mut command = Command::new("xdg-open");
        command.arg(path);
        command
    }
}

/// Run the tray app. Returns the process exit code.
pub fn run() -> i32 {
    let settings_file = settings_path();
    let (settings, settings_err) = settings_file
        .as_ref()
        .map(|path| Settings::load(path))
        .unwrap_or((Settings::default(), None));
    if let Some(err) = &settings_err {
        eprintln!("Warning: {err}");
    }
    let (pronunciations, pronunciations_err) = pronunciations_path()
        .map(|path| Pronunciations::load(&path))
        .unwrap_or((Pronunciations::with_defaults(), None));
    if let Some(err) = &pronunciations_err {
        eprintln!("Warning: {err}");
    }
    let models_root = match models_root() {
        Some(root) => root,
        None => {
            eprintln!(
                "Error: Couldn't find the models folder: SMART_VOICES_MODELS is not set and no data directory is available."
            );
            return 1;
        }
    };

    let mut builder = EventLoop::<AppEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        builder.with_activation_policy(ActivationPolicy::Accessory);
        // No app menu bar for a tray-only app.
        builder.with_default_menu(false);
    }
    let event_loop = match builder.build() {
        Ok(event_loop) => event_loop,
        Err(err) => {
            eprintln!("Error: Couldn't start the app event loop: {err}.");
            return 1;
        }
    };
    let proxy = event_loop.create_proxy();
    let tray_proxy = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        let _ = tray_proxy.send_event(AppEvent::Tray(event));
    }));
    let menu_proxy = proxy.clone();
    MenuEvent::set_event_handler(Some(move |event| {
        let _ = menu_proxy.send_event(AppEvent::Menu(event));
    }));
    let shortcut_proxy = proxy.clone();
    GlobalHotKeyEvent::set_event_handler(Some(move |event| {
        let _ = shortcut_proxy.send_event(AppEvent::Shortcut(event));
    }));

    // Checked once at startup; the latency probe is zero-cost when off.
    let debug_latency = std::env::var("SMART_VOICES_DEBUG").is_ok_and(|v| v == "1");
    // The API is how the CLI reaches this reading. The menu, shortcuts and
    // clipboard work without it, so a failure is shown and the app carries on.
    let control: Arc<dyn ControlHost> = Arc::new(TrayControl(Mutex::new(proxy.clone())));
    let live_settings = Arc::new(RwLock::new(settings.clone()));
    let mut api_error = None;
    let api = settings_file.as_ref().and_then(|path| {
        match crate::server::start_tray_api(
            &settings,
            path,
            models_root.clone(),
            control.clone(),
            live_settings.clone(),
        ) {
            Ok(api) => Some(api),
            Err(error) => {
                eprintln!(
                    "warn: fallback: true, attempted=tray_api, reason={error}, taken=tray_without_api"
                );
                api_error = Some(format!(
                    "Command-line and API control is unavailable: {error}"
                ));
                None
            }
        }
    });
    if let Some(path) = &settings_file {
        crate::pocket::speech_updates::start(path, &settings.pocket);
    }
    let mut app = App::new(
        proxy,
        settings,
        settings_file,
        pronunciations,
        models_root,
        debug_latency,
        control,
        live_settings,
    );
    if let Some(message) = api_error {
        app.startup_error = Some(match app.startup_error.take() {
            Some(existing) => format!("{existing}\n{message}"),
            None => message,
        });
    }
    if app.settings.server.enabled
        && let Err(message) = app.start_http_server()
    {
        eprintln!("Error: {message}");
        notification::show("Couldn’t start HTTP server", &message);
        app.startup_error = Some(match app.startup_error.take() {
            Some(existing) => format!("{existing}\n{message}"),
            None => message,
        });
    }
    if let Some(message) = crate::memory::startup_warning() {
        app.startup_error = Some(match app.startup_error.take() {
            Some(existing) => format!("{existing}\n{message}"),
            None => message.to_string(),
        });
    }
    // The clipboard watcher runs on its own thread; its events are forwarded
    // into the loop. A failure here (e.g. Wayland without X11) still shows
    // the tray so manual Read Clipboard keeps working.
    if app.settings.watch_clipboard
        && let Err(message) = app.start_watcher()
    {
        eprintln!("Error: {message}");
        app.startup_error = Some(match app.startup_error.take() {
            Some(existing) => format!("{existing}\n{message}"),
            None => message,
        });
    }
    let result = event_loop.run_app(&mut app);
    app.stop_http_server();
    if let Some(api) = api {
        api.shutdown();
    }
    match result {
        Ok(()) => app.exit_code,
        Err(err) => {
            eprintln!("Error: The app event loop failed: {err}.");
            1
        }
    }
}

fn models_root() -> Option<PathBuf> {
    match std::env::var("SMART_VOICES_MODELS") {
        Ok(dir) if !dir.is_empty() => Some(PathBuf::from(dir)),
        _ => dirs::data_dir().map(|dir| dir.join("smart-voices").join("models")),
    }
}

/// Tray app state. Everything here is touched only on the main thread.
struct App {
    proxy: EventLoopProxy<AppEvent>,
    settings: Settings,
    settings_path: Option<PathBuf>,
    control: Arc<dyn ControlHost>,
    /// The API's copy of the settings, kept in step by `save_settings`.
    api_settings: Arc<RwLock<Settings>>,
    /// Configurable HTTP server managed from Settings → HTTP Server.
    http_server: Option<HttpServerHandle>,
    http_server_generation: u64,
    /// The status line's full text, for API clients.
    status_text: String,
    pronunciations: Pronunciations,
    models_root: PathBuf,
    model: ModelVariant,
    player: Option<Player>,
    player_generation: u64,
    awaiting_playlist: bool,
    /// A background voice load (auto-read off) is running: its
    /// `Loading`/`Idle` states are not a reading, so the panel and tray
    /// status ignore them.
    prewarming: bool,
    load_notice_at: Option<Instant>,
    busy_notified: bool,
    download_activity: Option<(String, Option<f32>)>,
    watcher: Option<clipboard::Watcher>,
    /// Watcher error to show in the status line once the menu exists.
    startup_error: Option<String>,
    tray: Option<TrayIcon>,
    /// Prebuilt tray icons: the idle icon plus the 3 reading frames.
    tray_idle_icon: Option<Icon>,
    tray_speaking_icons: Vec<Icon>,
    /// Shown reading frame (`None` = idle icon).
    tray_frame: Option<u8>,
    /// When to advance to the next reading frame (`None` = not animating).
    icon_next_at: Option<Instant>,
    status_item: Option<MenuItem>,
    read_item: Option<MenuItem>,
    pause_item: Option<MenuItem>,
    stop_item: Option<MenuItem>,
    prev_item: Option<MenuItem>,
    next_item: Option<MenuItem>,
    launch_at_login_item: Option<CheckMenuItem>,
    watch_item: Option<CheckMenuItem>,
    autoread_item: Option<CheckMenuItem>,
    /// The "English (Model · Voice)" submenu handle (title updates dynamically).
    english_menu: Option<Submenu>,
    voice_items: Vec<(String, CheckMenuItem)>,
    /// Disabled Kokoro group headers in `VoiceGroup::ALL` order (kept so the
    /// Kokoro/Phonon voice sets can be swapped).
    voice_headers: Vec<MenuItem>,
    /// The English "Voice (<Model>)" submenu handle (for the voice-set swap and title).
    english_voice_menu: Option<Submenu>,
    /// Phonon voice checks: the `"Default"` item first, then every catalog
    /// voice (`voice.id`, labeled `voice.name`).
    phonon_voice_items: Vec<(&'static str, CheckMenuItem)>,
    /// Disabled Phonon group headers in `PhononVoiceGroup::ALL` order.
    phonon_voice_headers: Vec<MenuItem>,
    /// Which model's voice set the "Voice" submenu currently shows.
    voice_set_shown: ShownVoiceSet,
    /// Paradee voice checks (the four model voices, no group headers).
    paradee_voice_items: Vec<(&'static str, CheckMenuItem)>,
    /// Zonos voice checks (`voice.id`, labeled `voice.label`).
    zonos_voice_items: Vec<(&'static str, CheckMenuItem)>,
    /// Disabled Zonos group headers in `ZonosVoiceGroup::ALL` order.
    zonos_voice_headers: Vec<MenuItem>,
    /// The "Persian (<Model>)" submenu handle (title updates dynamically).
    persian_menu: Option<Submenu>,
    /// Family shortcuts and the cross-model Persian voice picker.
    persian_model_items: Vec<(PersianModel, CheckMenuItem)>,
    persian_voice_detail: Option<MenuItem>,
    persian_voice_items: Vec<(PersianVoice, CheckMenuItem)>,
    comparison_items: Vec<(MenuItem, Vec<crate::preview::Voice>)>,
    comparison_rates: Vec<(u16, CheckMenuItem)>,
    /// Last chosen Piper voice so switching away from Piper and back remembers it.
    last_piper_voice: PersianVoice,
    speed_items: Vec<(f32, CheckMenuItem)>,
    pause_items: Vec<(f32, CheckMenuItem)>,
    model_items: Vec<(ModelVariant, CheckMenuItem)>,
    unload_items: Vec<(u32, CheckMenuItem)>,
    /// Speaker Wake-Up header naming the current output device.
    wake_up_device_item: Option<MenuItem>,
    wake_up_items: Vec<(u32, CheckMenuItem)>,
    /// The output device audio plays on (refreshed whenever the player
    /// opens the output); the Speaker Wake-Up choice applies to it.
    output_device: Option<OutputDevice>,
    edit_pron_item: Option<MenuItem>,
    edit_fa_item: Option<MenuItem>,
    open_settings_item: Option<MenuItem>,
    change_shortcuts_item: Option<MenuItem>,
    http_server_status_item: Option<MenuItem>,
    http_server_toggle_item: Option<MenuItem>,
    http_server_network_item: Option<CheckMenuItem>,
    http_server_configure_item: Option<MenuItem>,
    quit_item: Option<MenuItem>,
    show_reader_item: Option<CheckMenuItem>,
    animate_icon_item: Option<CheckMenuItem>,
    normalize_text_item: Option<CheckMenuItem>,
    respell_names_item: Option<CheckMenuItem>,
    date_order_items: Vec<(DateOrder, CheckMenuItem)>,
    open_reader_item: Option<MenuItem>,
    /// Reading panel state, driven by every player event.
    reader_model: ReaderModel,
    reader: Option<ReaderWindow>,
    /// Font database and glyph cache warmed off the event loop and reused
    /// across panel opens instead of rescanning installed fonts each time.
    reader_painter: Option<Painter>,
    reader_painter_pending: bool,
    /// When to auto-hide the panel after the reading ended.
    reader_hide_at: Option<Instant>,
    /// Opened from the menu: never auto-hide.
    reader_pinned: bool,
    /// Opening failed for this reading; don't retry it.
    reader_failed_reading: Option<u64>,
    /// Last panel position, reused on reopen.
    reader_position: Option<PhysicalPosition<i32>>,
    /// Global shortcut manager (must stay alive; dropping it unregisters).
    hotkey_manager: Option<GlobalHotKeyManager>,
    /// Registered hotkey id → action.
    hotkeys: Vec<(u32, ShortcutAction)>,
    /// Reading or paused (transport items enabled).
    active: bool,
    /// Last chunk position, to restore "Reading i of n" on resume.
    last_chunk: Option<(usize, usize)>,
    paused: bool,
    /// Whether the status line currently shows an error (kept until the next
    /// action; the `Idle` state right after an `Error` must not clear it).
    showing_error: bool,
    /// A model download is running on a worker thread.
    downloading: bool,
    /// Text to play once the running download finishes.
    pending_text: Option<String>,
    exit_code: i32,
    /// Latency probe (`SMART_VOICES_DEBUG=1`, checked once at startup).
    debug_latency: bool,
    /// When the last copy event arrived (only when debugging latency).
    last_copy_time: Option<Instant>,
    /// Copy→read time for the reading awaiting its first audio.
    pending_copy_to_read_ms: Option<u64>,
}

/// Persian model families shown in `Settings → Persian → Model`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PersianModel {
    Pokka,
    TinyAvaV2,
    PocketV2,
    PocketV1,
    Piper,
}

impl PersianModel {
    const ALL: [Self; 5] = [
        Self::TinyAvaV2,
        Self::Pokka,
        Self::PocketV2,
        Self::PocketV1,
        Self::Piper,
    ];

    fn from_voice(voice: PersianVoice) -> Self {
        match voice {
            PersianVoice::PokkaMana | PersianVoice::PokkaRavi | PersianVoice::PokkaRaviMini => {
                Self::Pokka
            }
            PersianVoice::PocketV2 | PersianVoice::PocketDariush => Self::PocketV2,
            PersianVoice::Mana
            | PersianVoice::Parisa
            | PersianVoice::AvaDariush
            | PersianVoice::ManaDariush => Self::TinyAvaV2,
            PersianVoice::Pocket => Self::PocketV1,
            PersianVoice::Amir
            | PersianVoice::Gyro
            | PersianVoice::RezaIbrahim
            | PersianVoice::Ganji
            | PersianVoice::GanjiAdabi => Self::Piper,
        }
    }

    /// Describe the very same voice that clicking this family will select.
    fn target(self, active: PersianVoice, last_piper: PersianVoice) -> PersianVoice {
        if self == Self::from_voice(active) {
            return active;
        }
        match self {
            Self::Pokka => PersianVoice::PokkaMana,
            Self::TinyAvaV2 => PersianVoice::Mana,
            Self::PocketV2 => PersianVoice::PocketV2,
            Self::PocketV1 => PersianVoice::Pocket,
            Self::Piper => last_piper,
        }
    }

    fn menu_label(self, active: PersianVoice, last_piper: PersianVoice) -> String {
        let voice = self.target(active, last_piper);
        let size = match self {
            Self::Pokka if voice == PersianVoice::PokkaRaviMini => "~132 MB",
            Self::Pokka => "~487 MB",
            Self::TinyAvaV2 => "~36 MB",
            Self::PocketV2 | Self::PocketV1 => "~230 MB",
            Self::Piper => "~67 MB per voice",
        };
        format!(
            "{} ({size}) — {}",
            persian_voice_name(voice),
            voice.guide().summary()
        )
    }
}

/// The "English Voice" submenu's voice set for the selected model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShownVoiceSet {
    Kokoro,
    Phonon,
    Paradee,
    Zonos,
}

impl ShownVoiceSet {
    fn for_model(model: ModelVariant) -> Self {
        match model {
            ModelVariant::Phonon => Self::Phonon,
            ModelVariant::Paradee => Self::Paradee,
            ModelVariant::Zonos => Self::Zonos,
            ModelVariant::Fast | ModelVariant::Small => Self::Kokoro,
        }
    }
}

impl App {
    #[allow(clippy::too_many_arguments)]
    fn new(
        proxy: EventLoopProxy<AppEvent>,
        settings: Settings,
        settings_path: Option<PathBuf>,
        pronunciations: Pronunciations,
        models_root: PathBuf,
        debug_latency: bool,
        control: Arc<dyn ControlHost>,
        api_settings: Arc<RwLock<Settings>>,
    ) -> Self {
        let mut settings = settings;
        // An unknown saved id must not fail silently: warn loudly and use
        // the default (shown in the status line once the menu exists).
        let mut startup_error = None;
        if !crate::phonon::is_known_voice(&settings.phonon_voice) {
            let message = format!(
                "Unknown Phonon voice '{}' in settings; using the default Phonon voice.",
                settings.phonon_voice
            );
            eprintln!("Warning: {message}");
            startup_error = Some(message);
            settings.phonon_voice = crate::phonon::DEFAULT_PHONON_VOICE.to_string();
        }
        if !crate::engine::is_paradee_voice(&settings.paradee_voice) {
            let message = format!(
                "Unknown Paradee voice '{}' in settings; using the default Paradee voice.",
                settings.paradee_voice
            );
            eprintln!("Warning: {message}");
            if startup_error.is_none() {
                startup_error = Some(message);
            }
            settings.paradee_voice = crate::engine::DEFAULT_PARADEE_VOICE.to_string();
        }
        if !crate::zonos::is_zonos_voice(&settings.zonos_voice) {
            let message = format!(
                "Unknown Zonos voice '{}' in settings; using the default Zonos voice.",
                settings.zonos_voice
            );
            eprintln!("Warning: {message}");
            if startup_error.is_none() {
                startup_error = Some(message);
            }
            settings.zonos_voice = crate::zonos::DEFAULT_ZONOS_VOICE.to_string();
        }
        let model = settings.model;
        let last_piper_voice = if settings.persian_voice.is_piper() {
            settings.persian_voice
        } else {
            PersianVoice::Amir
        };
        Self {
            proxy,
            settings,
            settings_path,
            control,
            api_settings,
            http_server: None,
            http_server_generation: 0,
            status_text: "Ready".to_string(),
            pronunciations,
            models_root,
            model,
            player: None,
            player_generation: 0,
            awaiting_playlist: false,
            prewarming: false,
            load_notice_at: None,
            busy_notified: false,
            download_activity: None,
            watcher: None,
            startup_error,
            tray: None,
            tray_idle_icon: None,
            tray_speaking_icons: Vec::new(),
            tray_frame: None,
            icon_next_at: None,
            status_item: None,
            read_item: None,
            pause_item: None,
            stop_item: None,
            prev_item: None,
            next_item: None,
            launch_at_login_item: None,
            watch_item: None,
            autoread_item: None,
            english_menu: None,
            voice_items: Vec::new(),
            voice_headers: Vec::new(),
            english_voice_menu: None,
            phonon_voice_items: Vec::new(),
            phonon_voice_headers: Vec::new(),
            voice_set_shown: ShownVoiceSet::Kokoro,
            paradee_voice_items: Vec::new(),
            zonos_voice_items: Vec::new(),
            zonos_voice_headers: Vec::new(),
            persian_menu: None,
            persian_model_items: Vec::new(),
            persian_voice_detail: None,
            persian_voice_items: Vec::new(),
            comparison_items: Vec::new(),
            comparison_rates: Vec::new(),
            last_piper_voice,
            speed_items: Vec::new(),
            pause_items: Vec::new(),
            model_items: Vec::new(),
            unload_items: Vec::new(),
            wake_up_device_item: None,
            wake_up_items: Vec::new(),
            output_device: None,
            edit_pron_item: None,
            edit_fa_item: None,
            open_settings_item: None,
            change_shortcuts_item: None,
            http_server_status_item: None,
            http_server_toggle_item: None,
            http_server_network_item: None,
            http_server_configure_item: None,
            quit_item: None,
            show_reader_item: None,
            animate_icon_item: None,
            normalize_text_item: None,
            respell_names_item: None,
            date_order_items: Vec::new(),
            open_reader_item: None,
            reader_model: ReaderModel::new(),
            reader: None,
            reader_painter: None,
            reader_painter_pending: false,
            reader_hide_at: None,
            reader_pinned: false,
            reader_failed_reading: None,
            reader_position: None,
            hotkey_manager: None,
            hotkeys: Vec::new(),
            active: false,
            last_chunk: None,
            paused: false,
            showing_error: false,
            downloading: false,
            pending_text: None,
            exit_code: 0,
            debug_latency,
            last_copy_time: None,
            pending_copy_to_read_ms: None,
        }
    }

    /// Start the clipboard watcher unless already running, forwarding its
    /// events into the loop from a small thread.
    fn start_watcher(&mut self) -> Result<(), String> {
        if self.watcher.is_some() {
            return Ok(());
        }
        let (events_tx, events_rx) = mpsc::channel();
        let watcher = clipboard::watch(events_tx).map_err(|err| err.to_string())?;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            for event in events_rx {
                if proxy.send_event(AppEvent::Clipboard(event)).is_err() {
                    break;
                }
            }
        });
        self.watcher = Some(watcher);
        Ok(())
    }

    /// Persist the settings after a menu-check change; failures show in the
    /// status line.
    fn save_settings(&mut self) {
        if let Ok(mut shared) = self.api_settings.write() {
            shared.clone_from(&self.settings);
        }
        let result = match &self.settings_path {
            Some(path) => self.settings.save(path),
            None => return,
        };
        if let Err(err) = result {
            self.show_error(&err.to_string());
        }
    }

    fn start_http_server(&mut self) -> Result<(), String> {
        self.stop_http_server();
        let path = self.settings_path.as_ref().ok_or_else(|| {
            "Couldn't start HTTP server: settings directory is unavailable.".to_string()
        })?;
        self.http_server_generation = self.http_server_generation.wrapping_add(1);
        let generation = self.http_server_generation;
        let proxy = self.proxy.clone();
        let handle = crate::server::start_http_server(
            &self.settings,
            path,
            self.models_root.clone(),
            self.control.clone(),
            self.api_settings.clone(),
            move |result| {
                let _ = proxy.send_event(AppEvent::HttpServerExited(generation, result));
            },
        )?;
        self.http_server = Some(handle);
        self.update_http_server_menu();
        Ok(())
    }

    fn stop_http_server(&mut self) {
        self.http_server_generation = self.http_server_generation.wrapping_add(1);
        if let Some(server) = self.http_server.take() {
            server.shutdown();
        }
        self.update_http_server_menu();
    }

    fn update_http_server_menu(&self) {
        let running = self
            .http_server
            .as_ref()
            .map(|server| (server.listen_addr(), server.auth_enabled()));
        if let Some(item) = &self.http_server_status_item {
            item.set_text(http_server_status_label(
                running,
                &self.settings.server.listen,
            ));
        }
        if let Some(item) = &self.http_server_toggle_item {
            item.set_text(http_server_toggle_label(running.is_some()));
        }
        if let Some(item) = &self.http_server_network_item {
            item.set_checked(self.settings.server.allows_network_access());
        }
    }

    fn on_http_server_toggle(&mut self) {
        if self.http_server.is_some() {
            self.stop_http_server();
            self.settings.server.enabled = false;
            self.save_settings();
            return;
        }
        match self.start_http_server() {
            Ok(()) => {
                self.settings.server.enabled = true;
                self.save_settings();
            }
            Err(message) => {
                eprintln!("Error: {message}");
                notification::show("Couldn’t start HTTP server", &message);
                self.show_error(&message);
                self.update_http_server_menu();
            }
        }
    }

    fn on_http_server_network_toggled(&mut self) {
        let allow = self
            .http_server_network_item
            .as_ref()
            .is_some_and(CheckMenuItem::is_checked);
        let previous = self.settings.server.listen.clone();
        let next = match self.settings.server.with_network_access(allow) {
            Ok(listen) => listen,
            Err(message) => {
                eprintln!("Error: {message}");
                self.update_http_server_menu();
                self.show_error(&message);
                return;
            }
        };
        if next == previous {
            self.update_http_server_menu();
            return;
        }
        let was_running = self.http_server.is_some();
        self.settings.server.listen = next;
        if was_running && let Err(message) = self.start_http_server() {
            self.settings.server.listen = previous;
            let full_error = match self.start_http_server() {
                Ok(()) => message,
                Err(restore_err) => {
                    self.settings.server.enabled = false;
                    self.save_settings();
                    format!("{message} (failed to restore previous listener: {restore_err})")
                }
            };
            eprintln!("Error: {full_error}");
            notification::show("Couldn’t restart HTTP server", &full_error);
            self.show_error(&full_error);
            self.update_http_server_menu();
            return;
        }
        self.update_http_server_menu();
        self.save_settings();
    }

    fn on_http_server_exited(&mut self, generation: u64, result: Result<(), String>) {
        if generation != self.http_server_generation {
            return;
        }
        self.http_server = None;
        self.update_http_server_menu();
        if let Err(error) = result {
            let message = format!("HTTP server stopped: {error}");
            eprintln!("Error: {message}");
            notification::show("HTTP server stopped", &message);
            self.show_error(&message);
        }
    }

    /// Create the menu and tray icon on the main thread (tray-icon requires
    /// this on macOS). Called once from `resumed`.
    fn create_tray(&mut self) -> Result<(), String> {
        let menu = Menu::new();
        let shortcuts = &self.settings.shortcuts;
        let status_item = MenuItem::new("Ready", false, None);
        let read_item = MenuItem::new(
            "Read Clipboard",
            true,
            menu_accelerator(&shortcuts.read_or_pause),
        );
        let pause_item = MenuItem::new("Pause", false, menu_accelerator(&shortcuts.read_or_pause));
        let stop_item = MenuItem::new("Stop", false, menu_accelerator(&shortcuts.stop));
        let prev_item = MenuItem::new(
            "Previous Sentence",
            false,
            menu_accelerator(&shortcuts.previous),
        );
        let next_item = MenuItem::new("Next Sentence", false, menu_accelerator(&shortcuts.next));
        let open_reader_item = MenuItem::new("Show Reading Panel", true, None);
        // The real OS state, read fresh (not a stored setting).
        let launch_at_login_item =
            CheckMenuItem::new("Launch at Login", true, autostart::is_enabled(), None);
        let watch_item = CheckMenuItem::new(
            "Watch the Clipboard",
            true,
            self.settings.watch_clipboard,
            None,
        );
        let show_reader_item = CheckMenuItem::new(
            "Show Reading Panel While Reading",
            true,
            self.settings.show_reader,
            None,
        );
        let animate_icon_item = CheckMenuItem::new(
            "Animate Icon While Reading",
            true,
            self.settings.animate_icon,
            None,
        );
        let normalize_text_item = CheckMenuItem::new(
            "Read Numbers and Symbols Naturally",
            true,
            self.settings.normalize_text,
            None,
        );
        let respell_names_item = CheckMenuItem::new(
            "Fix Hard Names and Foreign Words",
            true,
            self.settings.respell_names,
            None,
        );
        let date_order_menu = Submenu::new("Date Order (09/10)", true);
        let mut date_order_items = Vec::new();
        for (order, label) in [
            (DateOrder::MonthFirst, "Month First (September 10)"),
            (DateOrder::DayFirst, "Day First (9 October)"),
        ] {
            let item = CheckMenuItem::new(label, true, order == self.settings.date_order, None);
            date_order_menu.append(&item).map_err(menu_build_error)?;
            date_order_items.push((order, item));
        }
        let autoread_item = CheckMenuItem::new(
            "Read Copied Text Automatically",
            self.settings.watch_clipboard,
            self.settings.auto_read,
            None,
        );
        let quit_item = MenuItem::new("Quit Smart Voices", true, None);

        let model_menu = Submenu::new("Model", true);
        let mut model_items = Vec::with_capacity(ModelVariant::ALL.len());
        for variant in ModelVariant::ALL {
            let item = CheckMenuItem::new(
                english_model_menu_label(variant),
                true,
                variant == self.model,
                None,
            );
            model_menu.append(&item).map_err(menu_build_error)?;
            model_items.push((variant, item));
        }

        let english_voice_menu = Submenu::new(english_voice_menu_title(self.model), true);
        // All model voice sets are built; only the selected model's set is
        // appended (the others stay stored for the swap in
        // `update_english_voice_state`).
        let mut voice_headers = Vec::with_capacity(4);
        let mut voice_items = Vec::with_capacity(VOICES.len());
        for (group, ids) in grouped_english_voices() {
            voice_headers.push(MenuItem::new(group.header(), false, None));
            for id in ids {
                let name = voice_short_name(id).unwrap_or_else(|| id.to_string());
                let item = CheckMenuItem::new(name, true, id == self.settings.voice, None);
                voice_items.push((id.to_string(), item));
            }
        }
        let mut phonon_voice_headers = Vec::with_capacity(PhononVoiceGroup::ALL.len());
        let mut phonon_voice_items: Vec<(&'static str, CheckMenuItem)> =
            Vec::with_capacity(PHONON_VOICES.len() + 1);
        phonon_voice_items.push((
            DEFAULT_PHONON_VOICE,
            CheckMenuItem::new(
                "Default",
                true,
                self.settings.phonon_voice == DEFAULT_PHONON_VOICE,
                None,
            ),
        ));
        for group in PhononVoiceGroup::ALL {
            phonon_voice_headers.push(MenuItem::new(group.header(), false, None));
            for voice in PHONON_VOICES.iter().filter(|voice| voice.group == group) {
                let item = CheckMenuItem::new(
                    voice.name,
                    true,
                    voice.id == self.settings.phonon_voice,
                    None,
                );
                phonon_voice_items.push((voice.id, item));
            }
        }
        let mut paradee_voice_items: Vec<(&'static str, CheckMenuItem)> =
            Vec::with_capacity(PARADEE_VOICES.len());
        for id in PARADEE_VOICES {
            let name = voice_display_name(id).unwrap_or_else(|| id.to_string());
            let item = CheckMenuItem::new(name, true, id == self.settings.paradee_voice, None);
            paradee_voice_items.push((id, item));
        }
        let mut zonos_voice_headers = Vec::with_capacity(ZonosVoiceGroup::ALL.len());
        let mut zonos_voice_items: Vec<(&'static str, CheckMenuItem)> =
            Vec::with_capacity(ZONOS_VOICES.len());
        for group in ZonosVoiceGroup::ALL {
            zonos_voice_headers.push(MenuItem::new(group.header(), false, None));
            for voice in ZONOS_VOICES.iter().filter(|voice| voice.group == group) {
                let item = CheckMenuItem::new(
                    voice.label,
                    true,
                    voice.id == self.settings.zonos_voice,
                    None,
                );
                zonos_voice_items.push((voice.id, item));
            }
        }
        let voice_set_shown = ShownVoiceSet::for_model(self.model);
        let active_entries = match voice_set_shown {
            ShownVoiceSet::Phonon => {
                phonon_voice_entries(&phonon_voice_headers, &phonon_voice_items)
            }
            ShownVoiceSet::Paradee => paradee_voice_entries(&paradee_voice_items),
            ShownVoiceSet::Zonos => zonos_voice_entries(&zonos_voice_headers, &zonos_voice_items),
            ShownVoiceSet::Kokoro => kokoro_voice_entries(&voice_headers, &voice_items),
        };
        for entry in active_entries {
            english_voice_menu.append(entry).map_err(menu_build_error)?;
        }

        let english_menu = Submenu::new(
            english_menu_title(self.model, &self.english_active_voice_name()),
            true,
        );
        english_menu.append(&model_menu).map_err(menu_build_error)?;
        english_menu
            .append(&english_voice_menu)
            .map_err(menu_build_error)?;
        english_menu
            .append(&PredefinedMenuItem::separator())
            .map_err(menu_build_error)?;
        english_menu
            .append(&normalize_text_item)
            .map_err(menu_build_error)?;
        english_menu
            .append(&respell_names_item)
            .map_err(menu_build_error)?;
        english_menu
            .append(&date_order_menu)
            .map_err(menu_build_error)?;

        let active = self.settings.persian_voice;
        let persian_model_menu = Submenu::new("Model", true);
        let persian_voice_menu = Submenu::new("Voice", true);
        for menu in [&persian_model_menu, &persian_voice_menu] {
            menu.append(&MenuItem::new(
                crate::voice_guide::SPEED_HEADER,
                false,
                None,
            ))
            .map_err(menu_build_error)?;
        }
        let mut persian_model_items = Vec::with_capacity(PersianModel::ALL.len());
        let mut persian_voice_items = Vec::new();
        for model in PersianModel::ALL {
            let item = CheckMenuItem::new(
                model.menu_label(active, self.last_piper_voice),
                true,
                model == PersianModel::from_voice(active),
                None,
            );
            persian_model_menu.append(&item).map_err(menu_build_error)?;
            persian_model_items.push((model, item));

            // Compare families without first changing the active reader.
            if !persian_voice_items.is_empty() {
                persian_voice_menu
                    .append(&PredefinedMenuItem::separator())
                    .map_err(menu_build_error)?;
            }
            for voice in PERSIAN_VOICES {
                if PersianModel::from_voice(voice) != model
                    || (voice.local_only()
                        && !models::is_installed(&self.models_root, ModelId::Persian(voice)))
                {
                    continue;
                }
                let item =
                    CheckMenuItem::new(persian_voice_label(voice), true, voice == active, None);
                persian_voice_menu.append(&item).map_err(menu_build_error)?;
                persian_voice_items.push((voice, item));
            }
        }

        let persian_menu = Submenu::new(persian_menu_title(active), true);
        let persian_voice_detail = MenuItem::new(active.guide().detail(), false, None);
        persian_menu
            .append(&persian_voice_detail)
            .map_err(menu_build_error)?;
        persian_menu
            .append(&persian_voice_menu)
            .map_err(menu_build_error)?;
        persian_menu
            .append(&persian_model_menu)
            .map_err(menu_build_error)?;
        let mut comparison_items = Vec::new();
        let mut comparison_rates = Vec::new();
        match crate::preview::voices(&self.models_root) {
            Ok(voices) if !voices.is_empty() => {
                let menu = Submenu::new("Compare Clipboard (MP3)", true);
                if voices.len() > 1 {
                    let all = MenuItem::new("All voices", true, None);
                    menu.append(&all).map_err(menu_build_error)?;
                    comparison_items.push((all, voices.clone()));
                }
                for voice in voices {
                    let item = MenuItem::new(voice.label.replace('&', "&&"), true, None);
                    menu.append(&item).map_err(menu_build_error)?;
                    comparison_items.push((item, vec![voice]));
                }
                let quality = Submenu::new("MP3 Quality", true);
                for rate in crate::settings::COMPARISON_RATES {
                    let item = CheckMenuItem::new(
                        format!("{rate} kbps"),
                        true,
                        rate == self.settings.comparison_kbps,
                        None,
                    );
                    quality.append(&item).map_err(menu_build_error)?;
                    comparison_rates.push((rate, item));
                }
                menu.append(&quality).map_err(menu_build_error)?;
                persian_menu.append(&menu).map_err(menu_build_error)?;
            }
            Ok(_) => {}
            Err(message) => {
                eprintln!("Error: {message}");
                notification::show("Voice comparison unavailable", &message);
                let item = MenuItem::new(message, false, None);
                persian_menu.append(&item).map_err(menu_build_error)?;
            }
        }

        let pause_menu = Submenu::new("Pause Length", true);
        let mut pause_items = Vec::new();
        for (value, label) in [
            (0.1, "Short"),
            (0.2, "Normal (default)"),
            (0.5, "Long"),
            (1.0, "Full model pauses"),
        ] {
            let item = CheckMenuItem::new(label, true, value == self.settings.silence_scale, None);
            pause_menu.append(&item).map_err(menu_build_error)?;
            pause_items.push((value, item));
        }
        let speed_menu = Submenu::new("Reading Speed", true);
        let mut speed_items = Vec::with_capacity(SPEEDS.len());
        for speed in SPEEDS {
            let item =
                CheckMenuItem::new(speed_label(speed), true, speed == self.settings.speed, None);
            speed_menu.append(&item).map_err(menu_build_error)?;
            speed_items.push((speed, item));
        }

        let unload_menu = Submenu::new("Free Memory When Idle", true);
        let mut unload_items = Vec::with_capacity(UNLOAD_OPTIONS.len());
        for (minutes, label) in UNLOAD_OPTIONS {
            let item = CheckMenuItem::new(
                label,
                true,
                minutes == self.settings.unload_after_minutes,
                None,
            );
            unload_menu.append(&item).map_err(menu_build_error)?;
            unload_items.push((minutes, item));
        }

        // Identify the current speaker now so the menu is right before the
        // first reading; the player refreshes it whenever audio starts.
        self.output_device = current_output_device();
        let wake_up_menu = Submenu::new("Speaker Wake-Up", true);
        let wake_up_device_item = MenuItem::new(
            wake_up_device_label(self.output_device.as_ref()),
            false,
            None,
        );
        wake_up_menu
            .append(&wake_up_device_item)
            .map_err(menu_build_error)?;
        let current_wake_up = self.current_wake_up_ms();
        let mut wake_up_items = Vec::with_capacity(WAKE_UP_OPTIONS.len());
        for (wake_up_ms, label) in WAKE_UP_OPTIONS {
            let item = CheckMenuItem::new(label, true, wake_up_ms == current_wake_up, None);
            wake_up_menu.append(&item).map_err(menu_build_error)?;
            wake_up_items.push((wake_up_ms, item));
        }
        wake_up_menu
            .append(&MenuItem::new(
                "Silence before reading, so a wireless speaker is awake",
                false,
                None,
            ))
            .map_err(menu_build_error)?;

        let edit_fa_item = MenuItem::new("Persian Pronunciations…", true, None);
        let edit_pron_item = MenuItem::new("Edit Pronunciations…", true, None);
        let open_settings_item = MenuItem::new("Open Settings File…", true, None);

        let http_server_menu = Submenu::new("HTTP Server", true);
        let http_server_status_item = MenuItem::new(
            http_server_status_label(
                self.http_server
                    .as_ref()
                    .map(|server| (server.listen_addr(), server.auth_enabled())),
                &self.settings.server.listen,
            ),
            false,
            None,
        );
        let http_server_toggle_item = MenuItem::new(
            http_server_toggle_label(self.http_server.is_some()),
            true,
            None,
        );
        let http_server_network_item = CheckMenuItem::new(
            "Allow Network Access",
            true,
            self.settings.server.allows_network_access(),
            None,
        );
        let http_server_configure_item = MenuItem::new("Configure…", true, None);
        http_server_menu
            .append(&http_server_status_item)
            .map_err(menu_build_error)?;
        http_server_menu
            .append(&http_server_toggle_item)
            .map_err(menu_build_error)?;
        http_server_menu
            .append(&http_server_network_item)
            .map_err(menu_build_error)?;
        http_server_menu
            .append(&PredefinedMenuItem::separator())
            .map_err(menu_build_error)?;
        http_server_menu
            .append(&http_server_configure_item)
            .map_err(menu_build_error)?;

        let shortcuts_menu = Submenu::new("Shortcuts", true);
        for label in [
            format!("Read / Pause: {}", format_binding(&shortcuts.read_or_pause)),
            format!("Stop: {}", format_binding(&shortcuts.stop)),
            format!("Next Sentence: {}", format_binding(&shortcuts.next)),
            format!("Previous Sentence: {}", format_binding(&shortcuts.previous)),
        ] {
            shortcuts_menu
                .append(&MenuItem::new(label, false, None))
                .map_err(menu_build_error)?;
        }
        let change_shortcuts_item = MenuItem::new("Change Shortcuts…", true, None);
        shortcuts_menu
            .append(&change_shortcuts_item)
            .map_err(menu_build_error)?;
        shortcuts_menu
            .append(&MenuItem::new(
                "Edit settings.toml, then restart to apply",
                false,
                None,
            ))
            .map_err(menu_build_error)?;

        // Top-level order pinned by the `settings_menu_order` test — keep in
        // sync (tray-icon menus can't be inspected in tests).
        let settings_menu = Submenu::new("Settings", true);
        settings_menu
            .append(&english_menu)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&persian_menu)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&PredefinedMenuItem::separator())
            .map_err(menu_build_error)?;
        settings_menu
            .append(&speed_menu)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&pause_menu)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&wake_up_menu)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&PredefinedMenuItem::separator())
            .map_err(menu_build_error)?;
        settings_menu
            .append(&launch_at_login_item)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&watch_item)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&show_reader_item)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&animate_icon_item)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&unload_menu)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&PredefinedMenuItem::separator())
            .map_err(menu_build_error)?;
        settings_menu
            .append(&http_server_menu)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&shortcuts_menu)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&edit_fa_item)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&edit_pron_item)
            .map_err(menu_build_error)?;
        settings_menu
            .append(&open_settings_item)
            .map_err(menu_build_error)?;

        menu.append(&status_item).map_err(menu_build_error)?;
        menu.append(&autoread_item).map_err(menu_build_error)?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(menu_build_error)?;
        menu.append(&read_item).map_err(menu_build_error)?;
        menu.append(&pause_item).map_err(menu_build_error)?;
        menu.append(&stop_item).map_err(menu_build_error)?;
        menu.append(&prev_item).map_err(menu_build_error)?;
        menu.append(&next_item).map_err(menu_build_error)?;
        menu.append(&open_reader_item).map_err(menu_build_error)?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(menu_build_error)?;
        menu.append(&settings_menu).map_err(menu_build_error)?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(menu_build_error)?;
        menu.append(&quit_item).map_err(menu_build_error)?;
        let idle_icon = tray_icon(&icon::speaker())
            .ok_or_else(|| "Couldn't build the tray icon: invalid image data.".to_string())?;
        let speaking_icons: Vec<Icon> = [1, 2, 3]
            .into_iter()
            .map(|waves| tray_icon(&icon::speaking(waves)))
            .collect::<Option<Vec<Icon>>>()
            .ok_or_else(|| "Couldn't build the tray icon: invalid image data.".to_string())?;
        self.tray_idle_icon = Some(idle_icon.clone());
        self.tray_speaking_icons = speaking_icons;
        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Smart Voices")
            .with_menu_on_left_click(true);
        // macOS draws the icon as a template so it adapts to light/dark menu
        // bars; elsewhere the white glyph suits the usual dark trays.
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(idle_icon);
        #[cfg(not(target_os = "macos"))]
        let builder = builder.with_icon(idle_icon);
        let tray = builder
            .build()
            .map_err(|err| format!("Couldn't create the tray icon: {err}."))?;
        self.status_item = Some(status_item);
        self.read_item = Some(read_item);
        self.pause_item = Some(pause_item);
        self.stop_item = Some(stop_item);
        self.prev_item = Some(prev_item);
        self.next_item = Some(next_item);
        self.launch_at_login_item = Some(launch_at_login_item);
        self.watch_item = Some(watch_item);
        self.autoread_item = Some(autoread_item);
        self.english_menu = Some(english_menu);
        self.voice_items = voice_items;
        self.voice_headers = voice_headers;
        self.english_voice_menu = Some(english_voice_menu);
        self.phonon_voice_items = phonon_voice_items;
        self.phonon_voice_headers = phonon_voice_headers;
        self.voice_set_shown = voice_set_shown;
        self.paradee_voice_items = paradee_voice_items;
        self.zonos_voice_items = zonos_voice_items;
        self.zonos_voice_headers = zonos_voice_headers;
        self.persian_menu = Some(persian_menu);
        self.persian_model_items = persian_model_items;
        self.persian_voice_detail = Some(persian_voice_detail);
        self.persian_voice_items = persian_voice_items;
        self.comparison_items = comparison_items;
        self.comparison_rates = comparison_rates;
        self.speed_items = speed_items;
        self.pause_items = pause_items;
        self.model_items = model_items;
        self.unload_items = unload_items;
        self.wake_up_device_item = Some(wake_up_device_item);
        self.wake_up_items = wake_up_items;
        self.edit_fa_item = Some(edit_fa_item);
        self.edit_pron_item = Some(edit_pron_item);
        self.open_settings_item = Some(open_settings_item);
        self.change_shortcuts_item = Some(change_shortcuts_item);
        self.http_server_status_item = Some(http_server_status_item);
        self.http_server_toggle_item = Some(http_server_toggle_item);
        self.http_server_network_item = Some(http_server_network_item);
        self.http_server_configure_item = Some(http_server_configure_item);
        self.quit_item = Some(quit_item);
        self.show_reader_item = Some(show_reader_item);
        self.animate_icon_item = Some(animate_icon_item);
        self.normalize_text_item = Some(normalize_text_item);
        self.respell_names_item = Some(respell_names_item);
        self.date_order_items = date_order_items;
        self.open_reader_item = Some(open_reader_item);
        self.tray = Some(tray);
        self.update_english_voice_state();
        if let Some(err) = self.startup_error.take() {
            self.show_error(&err);
        }
        Ok(())
    }

    fn set_status(&mut self, text: &str) {
        self.showing_error = false;
        self.status_text = text.to_string();
        if let Some(status) = &self.status_item {
            status.set_text(truncate_status(text));
        }
    }

    /// Show an error in the status line and print the full text to stderr.
    fn show_error(&mut self, message: &str) {
        eprintln!("Error: {message}");
        self.status_text = message.to_string();
        self.showing_error = true;
        if let Some(status) = &self.status_item {
            status.set_text(truncate_status(&format!("Error: {message}")));
        }
    }

    /// Enable the transport items only while reading or paused; the
    /// pause item's label follows the state.
    fn update_transport(&self) {
        if let Some(pause) = &self.pause_item {
            pause.set_text(if self.paused { "Resume" } else { "Pause" });
            pause.set_enabled(self.active);
        }
        if let Some(stop) = &self.stop_item {
            stop.set_enabled(self.active || self.pending_text.is_some());
        }
        for item in [&self.prev_item, &self.next_item].into_iter().flatten() {
            item.set_enabled(self.active);
        }
    }

    /// Show tray frame `frame` (`None` = idle icon). The icon is only set
    /// when the frame actually changes. Returns false when setting the icon
    /// failed: the error is shown once and the animation is stopped (no
    /// per-frame retry).
    fn set_tray_frame(&mut self, frame: Option<u8>) -> bool {
        if self.tray_frame == frame {
            return true;
        }
        self.tray_frame = frame;
        let icon = match frame {
            None => self.tray_idle_icon.clone(),
            Some(n) => n
                .checked_sub(1)
                .and_then(|i| self.tray_speaking_icons.get(usize::from(i)))
                .cloned(),
        };
        let result = {
            let (Some(tray), Some(icon)) = (self.tray.as_ref(), icon) else {
                return true;
            };
            #[cfg(target_os = "macos")]
            {
                tray.set_icon_templated(Some(icon))
            }
            #[cfg(not(target_os = "macos"))]
            {
                tray.set_icon(Some(icon))
            }
        };
        if let Err(err) = result {
            self.icon_next_at = None;
            self.show_error(&format!("Couldn't update the tray icon: {err}"));
            return false;
        }
        true
    }

    /// Show the idle tray icon and stop the icon animation.
    fn show_idle_frame(&mut self) {
        self.icon_next_at = None;
        self.set_tray_frame(None);
    }

    /// Show the reading tray icon: animate from frame 1 when the setting is
    /// on, or static frame 3 when it's off. A running animation is left alone
    /// (later chunks must not restart it).
    fn show_reading_frame(&mut self) {
        if self.settings.animate_icon {
            if self.tray_frame.is_none() {
                self.start_icon_animation();
            }
        } else {
            self.icon_next_at = None;
            self.set_tray_frame(Some(3));
        }
    }

    /// Start the reading animation from frame 1 (no deadline when setting
    /// the icon failed).
    fn start_icon_animation(&mut self) {
        if self.set_tray_frame(Some(1)) {
            self.icon_next_at = Some(Instant::now() + ICON_FRAME_PERIOD);
        }
    }

    fn update_comparison_rate(&self) {
        for (rate, item) in &self.comparison_rates {
            item.set_checked(*rate == self.settings.comparison_kbps);
        }
    }

    fn compare_clipboard(&mut self, voices: Vec<crate::preview::Voice>) {
        let text = match clipboard::read_text() {
            Ok(Some(text)) => text,
            Ok(None) => return self.show_error("Copy Persian text before comparing voices."),
            Err(_) => {
                return self.show_error("Can't read the clipboard. Copy the text and try again.");
            }
        };
        let dict = if let Some(path) = pronunciations_path() {
            let (dict, error) = Pronunciations::load(&path);
            if error.is_some() {
                return self.show_error("Check Edit Pronunciations before comparing voices.");
            }
            dict
        } else {
            self.pronunciations.clone()
        };
        let proxy = self.proxy.clone();
        let root = self.models_root.clone();
        let settings = self.settings.clone();
        let worker = std::thread::Builder::new()
            .name("persian-comparison".into())
            .spawn(move || {
                let result = crate::preview::save(&root, &voices, &text, &settings, &dict);
                #[cfg(target_os = "macos")]
                let result = result.and_then(|folder| {
                    if !Command::new("open")
                        .arg(&folder)
                        .status()
                        .is_ok_and(|s| s.success())
                    {
                        return Err(
                            "MP3s saved. Open Music/Smart Voices manually in Finder.".into()
                        );
                    }
                    Ok(folder)
                });
                if proxy
                    .send_event(AppEvent::ComparisonDone(result.map(|_| ())))
                    .is_err()
                {
                    eprintln!("Error: app closed before reporting Persian comparison result");
                    notification::show(
                        "Voice comparison",
                        "App closed. Check Music/Smart Voices for saved MP3s.",
                    );
                }
            });
        if worker.is_err() {
            return self.show_error("Couldn't start the comparison. Restart Smart Voices.");
        }
        for (item, _) in &self.comparison_items {
            item.set_enabled(false);
        }
        self.set_status("Exporting Persian MP3s…");
    }

    /// Read the clipboard aloud (the menu item or a shortcut).
    fn read_clipboard(&mut self) {
        let text = match clipboard::read_text() {
            Ok(Some(text)) if text.chars().count() >= MIN_TEXT_LEN => text,
            Ok(Some(_)) => {
                self.set_status("Nothing to read: the clipboard text is too short.");
                return;
            }
            Ok(None) => {
                self.set_status("Nothing to read: the clipboard has no text.");
                return;
            }
            Err(err) => {
                self.show_error(&err.to_string());
                return;
            }
        };
        self.play_text(text);
    }

    fn play_text(&mut self, text: String) {
        self.prewarming = false;
        self.set_status("Preparing…");
        self.load_notice_at = None;
        self.busy_notified = self.downloading;
        self.reload_pronunciations();
        // Download whichever models this reading needs (English chunks need
        // the English variant, Persian chunks the Persian voice), one after the
        // other, then play. English-only text never downloads the Persian
        // voice.
        let chunks = prepare(&text, &SanitizerOptions::default(), &self.pronunciations);
        self.reader_model.prepare(
            chunks.iter().map(|chunk| chunk.text.clone()).collect(),
            Instant::now(),
        );
        if self.downloading {
            self.pending_text = Some(text);
            if let Some((status, progress)) = self.download_activity.clone() {
                self.set_status(&status);
                self.reader_model.set_activity(status, progress);
            }
            return;
        }
        let missing: Vec<ModelId> = models::models_for_chunks(
            &chunks,
            self.model,
            self.settings.persian_voice,
            &self.settings.phonon_voice,
        )
        .into_iter()
        .filter(|model| !models::is_installed(&self.models_root, *model))
        .collect();
        if !missing.is_empty() {
            // Download on a worker thread, then play; a newer request while
            // a download runs replaces the pending text (and the next check
            // re-computes what is still missing).
            self.pending_text = Some(text);
            if !self.downloading {
                self.start_download(missing);
            }
            return;
        }
        if let Err(message) = self.ensure_player() {
            self.reader_model
                .apply(&PlayerEvent::Error(message.clone()), Instant::now());
            self.show_error(&message);
            notification::show("Couldn’t start reading", &message);
            return;
        }
        self.awaiting_playlist = true;
        if let Some(player) = &self.player {
            if self.debug_latency {
                let copy_ms = self
                    .last_copy_time
                    .map(|start| start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64)
                    .unwrap_or(0);
                self.pending_copy_to_read_ms = Some(copy_ms);
                self.last_copy_time = None;
            }
            player.play(text);
        }
    }

    /// Download the missing models on a worker thread, one after the other,
    /// reporting progress into the loop at most ~2×/s for the status line.
    fn start_download(&mut self, queue: Vec<ModelId>) {
        self.downloading = true;
        self.busy_notified = true;
        // Retire the old controller so its queued events cannot hide download
        // progress or restart the old reading after a new copy.
        if let Some(player) = self.player.take() {
            player.stop();
        }
        self.player_generation = self.player_generation.wrapping_add(1);
        self.awaiting_playlist = false;
        self.prewarming = false;
        self.active = false;
        self.last_chunk = None;
        self.paused = false;
        self.show_idle_frame();
        self.set_status("Downloading voice…");
        self.reader_model
            .set_activity("Downloading voice…".to_string(), None);
        let proxy = self.proxy.clone();
        let root = self.models_root.clone();
        std::thread::spawn(move || {
            for model in queue {
                let _ = proxy.send_event(AppEvent::DownloadStarted(model));
                let mut throttle = ProgressThrottle::default();
                let result = models::download(&root, model, |done, total| {
                    if throttle.should_report(done, total, Instant::now()) {
                        let _ = proxy.send_event(AppEvent::DownloadProgress(model, done, total));
                    }
                });
                if let Err(err) = result {
                    let _ = proxy.send_event(AppEvent::DownloadDone(Err(err.to_string())));
                    return;
                }
            }
            let _ = proxy.send_event(AppEvent::DownloadDone(Ok(())));
        });
    }

    fn on_download_started(&mut self, model: ModelId) {
        self.on_download_progress(model, 0, None);
        notification::show(
            "Downloading voice model",
            &format!("{} — reading will start when it’s ready.", model.label()),
        );
    }

    fn on_download_progress(&mut self, model: ModelId, done: u64, total: Option<u64>) {
        let status = progress_text(download_label(model), done, total);
        let progress = total
            .filter(|total| *total > 0)
            .map(|total| (done as f64 / total as f64).clamp(0.0, 1.0) as f32);
        self.download_activity = Some((status.clone(), progress));
        self.set_status(&status);
        if self.pending_text.is_some() {
            self.reader_model.set_activity(status, progress);
        }
    }

    fn on_download_done(&mut self, result: Result<(), String>) {
        self.downloading = false;
        self.download_activity = None;
        match result {
            Ok(()) => {
                if let Some(text) = self.pending_text.take() {
                    self.play_text(text);
                    // The download already explained this wait.
                    self.busy_notified = true;
                } else {
                    self.set_status("Ready");
                }
            }
            Err(message) => {
                self.pending_text = None;
                self.reader_model
                    .apply(&PlayerEvent::Error(message.clone()), Instant::now());
                self.show_error(&message);
                notification::show("Voice download failed", &message);
            }
        }
    }

    /// Re-read the pronunciations file at the start of every reading so
    /// edits apply without restarting. An invalid file shows a status-line
    /// error and the built-in list is used.
    fn reload_pronunciations(&mut self) {
        let Some(path) = pronunciations_path() else {
            return;
        };
        let (dict, err) = Pronunciations::load(&path);
        if let Some(err) = err {
            self.show_error(&err.to_string());
        }
        self.pronunciations = dict.clone();
        // Queued before `play`, so it applies from the first new chunk.
        if let Some(player) = &self.player {
            player.set_pronunciations(dict);
        }
    }

    /// Create the audio sink and player on first use (and retry after a
    /// failure, e.g. no audio device at startup).
    fn ensure_player(&mut self) -> Result<(), String> {
        if self.player.is_some() {
            return Ok(());
        }
        let sink = AudioSink::new().map_err(|err| err.to_string())?;
        let unload_after = unload_duration(self.settings.unload_after_minutes);
        let persian_voice = self.settings.persian_voice;
        let voice = self.settings.english_voice().to_string();
        let config = PlayerConfig {
            voice,
            speed: self.settings.speed,
            unload_after,
            sanitizer_options: SanitizerOptions::default(),
            pronunciations: self.pronunciations.clone(),
            normalize: self.settings.normalize_options(),
            persian_voice,
            debug_latency: self.debug_latency,
        };
        let models_root = self.models_root.clone();
        let model = self.model;
        let persian_root = models_root.clone();
        let factory = move || -> Result<Box<dyn Synth>, String> {
            crate::player::load_english_engine(&models_root, model)
        };
        let persian_factory = move || -> Result<Box<dyn Synth>, String> {
            crate::player::load_persian_engine(&persian_root, persian_voice)
        };
        let (player, events) =
            Player::spawn(config, Box::new(factory), Box::new(persian_factory), sink);
        self.player_generation = self.player_generation.wrapping_add(1);
        let generation = self.player_generation;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            for event in events {
                if proxy
                    .send_event(AppEvent::Player(generation, event))
                    .is_err()
                {
                    break;
                }
            }
        });
        self.player = Some(player);
        Ok(())
    }

    fn on_player_event(&mut self, event_loop: &ActiveEventLoop, event: PlayerEvent) {
        if self.prewarming {
            match event {
                // The load finished (or the player was already warm and
                // ignored the request; the next reading clears the flag).
                PlayerEvent::State(PlayerState::Idle) => {
                    self.prewarming = false;
                    return;
                }
                PlayerEvent::State(_) => return,
                // A failed load is reported like any other error.
                _ => self.prewarming = false,
            }
        }
        if self.awaiting_playlist {
            if !matches!(event, PlayerEvent::Playlist(_) | PlayerEvent::Error(_)) {
                return;
            }
            self.awaiting_playlist = false;
        }
        self.reader_model.apply(&event, Instant::now());
        self.update_reader(event_loop);
        match event {
            PlayerEvent::State(PlayerState::Loading) => {
                self.active = true;
                self.last_chunk = None;
                self.paused = false;
                self.load_notice_at =
                    (!self.busy_notified).then(|| Instant::now() + Duration::from_secs(3));
                self.set_status("Loading voice…");
                self.show_idle_frame();
            }
            PlayerEvent::State(PlayerState::Playing) => {
                self.load_notice_at = None;
                if self.reader_model.current().is_none() {
                    self.set_status("Preparing…");
                }
                if self.paused {
                    self.paused = false;
                    if let Some((index, count)) = self.last_chunk {
                        self.set_status(&format!("Reading {} of {count}", index + 1));
                    } else {
                        self.set_status("Ready");
                    }
                }
                if self.active {
                    self.show_reading_frame();
                }
            }
            PlayerEvent::State(PlayerState::Paused) => {
                self.paused = true;
                self.set_status("Paused");
                self.show_idle_frame();
            }
            PlayerEvent::State(PlayerState::Idle) => {
                self.load_notice_at = None;
                if !self.showing_error {
                    self.active = false;
                    self.last_chunk = None;
                    self.paused = false;
                    self.set_status("Ready");
                    self.show_idle_frame();
                }
            }
            PlayerEvent::Chunk { index, count, .. } => {
                self.active = true;
                self.last_chunk = Some((index, count));
                let paused = self.reader_model.state() == PlayerState::Paused;
                let (status, animate) = chunk_ui(paused);
                match status {
                    ChunkStatus::Paused => {
                        self.paused = true;
                        self.set_status("Paused");
                    }
                    ChunkStatus::Reading => {
                        self.paused = false;
                        self.set_status(&format!("Reading {} of {count}", index + 1));
                    }
                }
                if animate {
                    self.show_reading_frame();
                } else {
                    self.show_idle_frame();
                }
            }
            PlayerEvent::Playlist(_) => {
                self.last_chunk = None;
                self.active = true;
                self.paused = false;
                self.set_status("Preparing…");
            }
            PlayerEvent::Finished => {
                self.active = false;
                self.last_chunk = None;
                self.paused = false;
                self.set_status("Ready");
                self.show_idle_frame();
            }
            PlayerEvent::Error(message) => {
                self.load_notice_at = None;
                notification::show("Couldn’t read text", &message);
                self.active = false;
                self.last_chunk = None;
                self.paused = false;
                self.pending_copy_to_read_ms = None;
                self.show_idle_frame();
                self.show_error(&message);
            }
            PlayerEvent::OutputDevice { device, wake_up } => {
                if !wake_up.is_zero() {
                    eprintln!(
                        "Waiting {} ms for {} to wake up before reading.",
                        wake_up.as_millis(),
                        device.name
                    );
                }
                self.output_device = Some(device);
                self.update_wake_up_checks();
            }
            PlayerEvent::Latency {
                read_to_first_ms,
                load_ms,
                synth_ms,
                chars,
            } => {
                if self.debug_latency {
                    let copy_ms = self.pending_copy_to_read_ms.take().unwrap_or(0);
                    eprintln!(
                        "latency: copy→read {copy_ms} ms, read→first audio {read_to_first_ms} ms (load {load_ms} ms, synth {synth_ms} ms, {chars} chars)"
                    );
                }
            }
        }
        self.update_transport();
    }

    /// Open the panel window if needed and sync it. A failure shows once
    /// per reading (the menu clears the guard, so opening from there retries).
    fn open_reader(&mut self, event_loop: &ActiveEventLoop) {
        if self.reader.is_none() {
            let now = Instant::now();
            match ReaderWindow::open(
                event_loop,
                &self.reader_model,
                now,
                self.reader_position,
                self.reader_painter.take(),
            ) {
                Ok(window) => self.reader = Some(window),
                Err(message) => {
                    self.show_error(&message);
                    self.reader_failed_reading = Some(self.reader_model.reading_id());
                    return;
                }
            }
        }
        if let Some(reader) = &mut self.reader {
            reader.sync(&self.reader_model, Instant::now());
        }
    }

    /// Open, sync or schedule hiding the panel after a player event.
    fn update_reader(&mut self, event_loop: &ActiveEventLoop) {
        if self.reader_model.should_show(self.settings.show_reader)
            && self.reader_failed_reading != Some(self.reader_model.reading_id())
        {
            self.reader_hide_at = None;
            self.open_reader(event_loop);
        } else if self.reader.is_some() {
            let now = Instant::now();
            if let Some(reader) = &mut self.reader {
                reader.sync(&self.reader_model, now);
            }
            if !self.reader_pinned
                && !self.reader_model.is_active()
                && self.reader_hide_at.is_none()
            {
                self.reader_hide_at = Some(now + Duration::from_secs(3));
            }
        }
    }

    /// Close the panel through every path (×, hide timer, setting off, draw
    /// failure): remember the position, drop the window (freeing the fonts),
    /// and clear the hide timer and the pinned flag.
    fn close_reader(&mut self) {
        if let Some(reader) = self.reader.take() {
            let (position, painter) = reader.into_parts();
            self.reader_position = position.or(self.reader_position);
            let mut painter = painter;
            painter.set_playlist(&[]);
            self.reader_painter = Some(painter);
        }
        self.reader_hide_at = None;
        self.reader_pinned = false;
    }

    fn prewarm_reader_painter(&mut self) {
        if self.reader_painter.is_some() || self.reader_painter_pending {
            return;
        }
        self.reader_painter_pending = true;
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            let _ = proxy.send_event(AppEvent::ReaderPainter(Box::new(Painter::new())));
        });
    }

    /// "Show Reading Panel" menu item: show the panel even when idle, and keep
    /// it open (pinned) instead of auto-hiding it.
    fn open_reader_pinned(&mut self, event_loop: &ActiveEventLoop) {
        self.reader_model.undismiss();
        self.reader_pinned = true;
        self.reader_failed_reading = None;
        self.reader_hide_at = None;
        self.open_reader(event_loop);
    }

    /// The Settings check already holds its new state (muda flips it on click).
    fn on_show_reader_toggled(&mut self, event_loop: &ActiveEventLoop) {
        let checked = self
            .show_reader_item
            .as_ref()
            .is_some_and(CheckMenuItem::is_checked);
        self.settings.show_reader = checked;
        self.save_settings();
        if checked {
            self.update_reader(event_loop);
        } else if !self.reader_pinned {
            self.close_reader();
        }
    }

    /// Exactly one date order stays checked.
    fn update_date_order_checks(&self) {
        for (order, item) in &self.date_order_items {
            item.set_checked(*order == self.settings.date_order);
        }
    }

    /// What a reading is doing, for the HTTP API and CLI.
    fn control_status(&self) -> Value {
        let state = if self.paused {
            "paused"
        } else if self.active {
            "playing"
        } else if self.awaiting_playlist || self.downloading || self.pending_text.is_some() {
            "loading"
        } else {
            "idle"
        };
        let chunks = self.reader_model.chunks().to_vec();
        let index = self.last_chunk.map(|(index, _)| index);
        PlaybackStatus {
            state,
            status: self.status_text.clone(),
            index,
            text: index.and_then(|index| chunks.get(index).cloned()),
            chunks,
            error: self.showing_error.then(|| self.status_text.clone()),
        }
        .to_json("tray")
    }

    /// Carry out an API or CLI request the way the matching menu item does.
    fn on_control(
        &mut self,
        event_loop: &ActiveEventLoop,
        request: ControlRequest,
    ) -> Result<Value, ControlError> {
        match request {
            ControlRequest::Play(text) => self.play_text(text),
            ControlRequest::ReadClipboard => self.read_clipboard(),
            ControlRequest::Pause => {
                if let Some(player) = &self.player {
                    player.pause();
                }
            }
            ControlRequest::Resume => {
                if let Some(player) = &self.player {
                    player.resume();
                }
            }
            ControlRequest::Toggle => self.on_shortcut_action(ShortcutAction::ReadOrPause),
            ControlRequest::Stop => self.on_shortcut_action(ShortcutAction::Stop),
            ControlRequest::Next => self.on_shortcut_action(ShortcutAction::Next),
            ControlRequest::Previous => self.on_shortcut_action(ShortcutAction::Previous),
            ControlRequest::Jump(index) => {
                let count = self.reader_model.chunks().len();
                if index >= count {
                    return Err(ControlError::new(
                        400,
                        "invalid_request",
                        format!("index must be below the chunk count ({count})"),
                    ));
                }
                if let Some(player) = &self.player {
                    player.jump(index);
                }
            }
            ControlRequest::Status => {}
            ControlRequest::ShowPanel => self.open_reader_pinned(event_loop),
            ControlRequest::Quit => {
                if let Some(player) = &self.player {
                    player.stop();
                }
                event_loop.exit();
            }
            ControlRequest::ApplySettings(settings) => {
                if let Err(message) = self.apply_settings(event_loop, *settings) {
                    return Err(ControlError::new(500, "http_server", message));
                }
            }
        }
        Ok(self.control_status())
    }

    /// Make new settings take effect as if each one had been picked in the
    /// menu, and leave the menu showing them.
    fn apply_settings(
        &mut self,
        event_loop: &ActiveEventLoop,
        new: Settings,
    ) -> Result<(), String> {
        let old_server = self.settings.server.clone();
        let was_running = self.http_server.is_some();
        if new.model != self.model {
            self.on_model_selected(new.model);
        }
        if new.voice != self.settings.voice {
            self.on_voice_selected(&new.voice);
        }
        if new.phonon_voice != self.settings.phonon_voice
            && let Some(id) = self
                .phonon_voice_items
                .iter()
                .map(|(id, _)| *id)
                .find(|id| *id == new.phonon_voice)
        {
            self.on_phonon_voice_selected(id);
        }
        if new.paradee_voice != self.settings.paradee_voice
            && let Some(id) = self
                .paradee_voice_items
                .iter()
                .map(|(id, _)| *id)
                .find(|id| *id == new.paradee_voice)
        {
            self.on_paradee_voice_selected(id);
        }
        if new.zonos_voice != self.settings.zonos_voice
            && let Some(id) = self
                .zonos_voice_items
                .iter()
                .map(|(id, _)| *id)
                .find(|id| *id == new.zonos_voice)
        {
            self.on_zonos_voice_selected(id);
        }
        if new.persian_voice != self.settings.persian_voice {
            self.on_persian_voice_selected(new.persian_voice);
        }
        if new.speed != self.settings.speed {
            self.on_speed_selected(new.speed);
        }
        if new.unload_after_minutes != self.settings.unload_after_minutes {
            self.on_unload_selected(new.unload_after_minutes);
        }
        for (value, item) in &self.pause_items {
            item.set_checked(*value == new.silence_scale);
        }
        if new.watch_clipboard != self.settings.watch_clipboard {
            if let Some(item) = &self.watch_item {
                item.set_checked(new.watch_clipboard);
            }
            self.on_watch_toggled();
        }
        if let Some(item) = &self.autoread_item {
            item.set_checked(new.auto_read);
        }
        if new.show_reader != self.settings.show_reader {
            if let Some(item) = &self.show_reader_item {
                item.set_checked(new.show_reader);
            }
            self.on_show_reader_toggled(event_loop);
        }
        if new.animate_icon != self.settings.animate_icon {
            if let Some(item) = &self.animate_icon_item {
                item.set_checked(new.animate_icon);
            }
            self.on_animate_icon_toggled();
        }
        if let Some(item) = &self.normalize_text_item {
            item.set_checked(new.normalize_text);
        }
        if let Some(item) = &self.respell_names_item {
            item.set_checked(new.respell_names);
        }
        // Watching may have failed to start; that stays off. Everything else
        // takes the new values, including keys with no live effect.
        let watching = self.settings.watch_clipboard;
        self.settings = new;
        self.settings.watch_clipboard = watching;
        self.update_comparison_rate();
        self.update_date_order_checks();
        if let Some(player) = &self.player {
            player.set_normalize(self.settings.normalize_options());
        }
        if self.settings.server.enabled {
            let needs_start =
                !was_running || old_server.runtime_config_differs(&self.settings.server);
            if needs_start && let Err(message) = self.start_http_server() {
                self.settings.server = old_server;
                let full_error = if was_running {
                    match self.start_http_server() {
                        Ok(()) => message,
                        Err(restore_err) => {
                            self.settings.server.enabled = false;
                            format!(
                                "{message} (failed to restore previous listener: {restore_err})"
                            )
                        }
                    }
                } else {
                    self.settings.server.enabled = false;
                    message
                };
                self.save_settings();
                self.update_http_server_menu();
                eprintln!("Error: {full_error}");
                notification::show("Couldn’t start HTTP server", &full_error);
                self.show_error(&full_error);
                return Err(full_error);
            }
        } else if was_running {
            self.stop_http_server();
        }
        self.update_http_server_menu();
        self.save_settings();
        Ok(())
    }

    /// The normalizer checks already hold their new state (muda flips them on
    /// click). Applies from the next chunk of a running reading.
    fn on_normalizer_toggled(&mut self) {
        let is_checked =
            |item: &Option<CheckMenuItem>| item.as_ref().is_some_and(CheckMenuItem::is_checked);
        self.settings.normalize_text = is_checked(&self.normalize_text_item);
        self.settings.respell_names = is_checked(&self.respell_names_item);
        self.save_settings();
        if let Some(player) = &self.player {
            player.set_normalize(self.settings.normalize_options());
        }
    }

    /// The Animate Icon check already holds its new state (muda flips it on
    /// click).
    fn on_animate_icon_toggled(&mut self) {
        let checked = self
            .animate_icon_item
            .as_ref()
            .is_some_and(CheckMenuItem::is_checked);
        self.settings.animate_icon = checked;
        self.save_settings();
        // A reading frame is showing: switch right away (paused keeps the
        // idle icon and picks the new mode up on resume).
        if self.tray_frame.is_some() {
            if checked {
                self.start_icon_animation();
            } else {
                self.icon_next_at = None;
                self.set_tray_frame(Some(3));
            }
        }
    }

    fn on_clipboard_event(&mut self, event: ClipboardEvent) {
        match event {
            ClipboardEvent::Changed { .. } => {
                // A copy made just before Watch was unchecked may still be in
                // flight; ignore it.
                if !self.settings.watch_clipboard {
                    return;
                }
                if self.debug_latency {
                    self.last_copy_time = Some(Instant::now());
                }
                if self.settings.auto_read {
                    self.read_clipboard();
                } else {
                    // Warm the voice in the background so the manual read is
                    // fast. A failure here (e.g. no audio device) stays silent;
                    // the manual read reports it.
                    if !self.reader_model.is_active()
                        && self.pending_text.is_none()
                        && self.ensure_player().is_ok()
                        && let Some(player) = &self.player
                    {
                        self.prewarming = true;
                        player.prewarm();
                    }
                }
            }
            ClipboardEvent::Error(message) => {
                // The watcher thread is gone; drop it so enabling Watch
                // starts a fresh one.
                self.watcher = None;
                self.show_error(&message);
            }
        }
    }

    fn on_tray_event(&mut self, _event: TrayIconEvent) {
        // The menu opens on either click, like other tray apps; actions run
        // from the menu items and shortcuts.
    }

    fn on_menu_event(&mut self, event_loop: &ActiveEventLoop, event: MenuEvent) {
        let id = event.id();
        if let Some((rate, _)) = self
            .comparison_rates
            .iter()
            .find(|(_, item)| id == item.id())
        {
            self.settings.comparison_kbps = *rate;
            self.update_comparison_rate();
            self.save_settings();
            return;
        }
        if let Some((item, voices)) = self
            .comparison_items
            .iter()
            .find(|(item, _)| id == item.id())
        {
            if item.is_enabled() {
                self.compare_clipboard(voices.clone());
            }
            return;
        }
        if self.read_item.as_ref().is_some_and(|item| id == item.id()) {
            self.read_clipboard();
        } else if self.pause_item.as_ref().is_some_and(|item| id == item.id()) {
            if let Some(player) = &self.player {
                if self.paused {
                    player.resume();
                } else {
                    player.pause();
                }
            }
        } else if self.stop_item.as_ref().is_some_and(|item| id == item.id()) {
            self.stop_reading();
        } else if self.prev_item.as_ref().is_some_and(|item| id == item.id()) {
            if let Some(player) = &self.player {
                player.previous();
            }
        } else if self.next_item.as_ref().is_some_and(|item| id == item.id()) {
            if let Some(player) = &self.player {
                player.next();
            }
        } else if self
            .open_reader_item
            .as_ref()
            .is_some_and(|item| id == item.id())
        {
            self.open_reader_pinned(event_loop);
        } else if self
            .launch_at_login_item
            .as_ref()
            .is_some_and(|item| id == item.id())
        {
            self.on_launch_at_login_toggled();
        } else if self.watch_item.as_ref().is_some_and(|item| id == item.id()) {
            self.on_watch_toggled();
        } else if self
            .show_reader_item
            .as_ref()
            .is_some_and(|item| id == item.id())
        {
            self.on_show_reader_toggled(event_loop);
        } else if self
            .animate_icon_item
            .as_ref()
            .is_some_and(|item| id == item.id())
        {
            self.on_animate_icon_toggled();
        } else if let Some(order) = self
            .date_order_items
            .iter()
            .find(|(_, item)| id == item.id())
            .map(|(order, _)| *order)
        {
            self.settings.date_order = order;
            self.update_date_order_checks();
            if let Some(player) = &self.player {
                player.set_normalize(self.settings.normalize_options());
            }
            self.save_settings();
        } else if self
            .normalize_text_item
            .as_ref()
            .is_some_and(|item| id == item.id())
            || self
                .respell_names_item
                .as_ref()
                .is_some_and(|item| id == item.id())
        {
            self.on_normalizer_toggled();
        } else if self
            .autoread_item
            .as_ref()
            .is_some_and(|item| id == item.id())
        {
            let checked = self
                .autoread_item
                .as_ref()
                .is_some_and(CheckMenuItem::is_checked);
            self.settings.auto_read = checked;
            self.save_settings();
        } else if let Some(voice) = self
            .voice_items
            .iter()
            .find(|(_, item)| id == item.id())
            .map(|(voice, _)| voice.clone())
        {
            self.on_voice_selected(&voice);
        } else if let Some(id) = self
            .paradee_voice_items
            .iter()
            .find(|(_, item)| id == item.id())
            .map(|(id, _)| *id)
        {
            self.on_paradee_voice_selected(id);
        } else if let Some(id) = self
            .zonos_voice_items
            .iter()
            .find(|(_, item)| id == item.id())
            .map(|(id, _)| *id)
        {
            self.on_zonos_voice_selected(id);
        } else if let Some(id) = self
            .phonon_voice_items
            .iter()
            .find(|(_, item)| id == item.id())
            .map(|(id, _)| *id)
        {
            self.on_phonon_voice_selected(id);
        } else if let Some(model) = self
            .persian_model_items
            .iter()
            .find(|(_, item)| id == item.id())
            .map(|(model, _)| *model)
        {
            self.on_persian_model_selected(model);
        } else if let Some(voice) = self
            .persian_voice_items
            .iter()
            .find(|(_, item)| id == item.id())
            .map(|(voice, _)| *voice)
        {
            self.on_persian_voice_selected(voice);
        } else if let Some(value) = self
            .pause_items
            .iter()
            .find(|(_, item)| id == item.id())
            .map(|(v, _)| *v)
        {
            self.settings.silence_scale = value;
            for (v, item) in &self.pause_items {
                item.set_checked(*v == value);
            }
            self.save_settings();
        } else if let Some(speed) = self
            .speed_items
            .iter()
            .find(|(_, item)| id == item.id())
            .map(|(speed, _)| *speed)
        {
            self.on_speed_selected(speed);
        } else if let Some(variant) = self
            .model_items
            .iter()
            .find(|(_, item)| id == item.id())
            .map(|(variant, _)| *variant)
        {
            self.on_model_selected(variant);
        } else if let Some(minutes) = self
            .unload_items
            .iter()
            .find(|(_, item)| id == item.id())
            .map(|(minutes, _)| *minutes)
        {
            self.on_unload_selected(minutes);
        } else if let Some(wake_up_ms) = self
            .wake_up_items
            .iter()
            .find(|(_, item)| id == item.id())
            .map(|(wake_up_ms, _)| *wake_up_ms)
        {
            self.on_wake_up_selected(wake_up_ms);
        } else if self
            .http_server_toggle_item
            .as_ref()
            .is_some_and(|item| id == item.id())
        {
            self.on_http_server_toggle();
        } else if self
            .http_server_network_item
            .as_ref()
            .is_some_and(|item| id == item.id())
        {
            self.on_http_server_network_toggled();
        } else if self
            .http_server_configure_item
            .as_ref()
            .is_some_and(|item| id == item.id())
        {
            self.open_settings_file();
        } else if self
            .edit_pron_item
            .as_ref()
            .is_some_and(|item| id == item.id())
        {
            self.open_pronunciations();
        } else if self
            .edit_fa_item
            .as_ref()
            .is_some_and(|item| id == item.id())
        {
            if let Some(path) = self
                .settings_path
                .as_ref()
                .map(|p| p.with_file_name(crate::persian::FILE))
            {
                if !path.exists()
                    && let Err(msg) = crate::persian::Dictionary::default().save(&path)
                {
                    self.show_error(&msg);
                    return;
                }
                self.open_in_editor(&path);
            } else {
                self.show_error("Cannot locate the settings folder.");
            }
        } else if self
            .open_settings_item
            .as_ref()
            .is_some_and(|item| id == item.id())
            || self
                .change_shortcuts_item
                .as_ref()
                .is_some_and(|item| id == item.id())
        {
            // Change Shortcuts… opens the settings file too: shortcuts apply
            // on the next launch.
            self.open_settings_file();
        } else if self.quit_item.as_ref().is_some_and(|item| id == item.id()) {
            if let Some(player) = &self.player {
                player.stop();
            }
            event_loop.exit();
        }
    }

    /// The Launch at Login check already holds its new state (muda flips
    /// it on click). It mirrors the real OS state, so after a failure the
    /// check is re-synced to what the OS actually has.
    fn on_launch_at_login_toggled(&mut self) {
        let checked = self
            .launch_at_login_item
            .as_ref()
            .is_some_and(CheckMenuItem::is_checked);
        if let Err(err) = autostart::set_enabled(checked) {
            self.show_error(&err.to_string());
        }
        let enabled = autostart::is_enabled();
        if let Some(item) = &self.launch_at_login_item {
            item.set_checked(enabled);
        }
    }

    /// The Watch check already holds its new state (muda flips it on click).
    fn on_watch_toggled(&mut self) {
        let checked = self
            .watch_item
            .as_ref()
            .is_some_and(CheckMenuItem::is_checked);
        self.settings.watch_clipboard = checked;
        if checked {
            match self.start_watcher() {
                Ok(()) => {
                    if let Some(watcher) = &self.watcher {
                        watcher.set_enabled(true);
                    }
                }
                Err(message) => {
                    // Stay unchecked: the setting never changed on disk.
                    if let Some(watch) = &self.watch_item {
                        watch.set_checked(false);
                    }
                    self.settings.watch_clipboard = false;
                    self.show_error(&message);
                    return;
                }
            }
        } else if let Some(watcher) = &self.watcher {
            watcher.set_enabled(false);
        }
        // Auto-read needs the watcher; disable the switch while off.
        if let Some(autoread) = &self.autoread_item {
            autoread.set_enabled(self.settings.watch_clipboard);
        }
        self.save_settings();
    }

    /// A voice item was clicked (muda already flipped its check; re-sync all
    /// of them so exactly one stays checked).
    fn on_voice_selected(&mut self, voice: &str) {
        self.settings.voice = voice.to_string();
        if let Some(player) = &self.player {
            player.set_voice(voice);
        }
        self.update_voice_checks();
        self.update_english_menu_labels();
        self.save_settings();
    }

    fn update_voice_checks(&self) {
        for (voice, item) in &self.voice_items {
            item.set_checked(*voice == self.settings.voice);
        }
    }

    /// A Phonon voice item was clicked (muda already flipped its check;
    /// re-sync all of them so exactly one stays checked).
    fn on_phonon_voice_selected(&mut self, id: &'static str) {
        self.settings.phonon_voice = id.to_string();
        if let Some(player) = &self.player {
            player.set_voice(id);
        }
        self.update_phonon_voice_checks();
        self.update_english_menu_labels();
        self.save_settings();
    }

    fn update_phonon_voice_checks(&self) {
        for (id, item) in &self.phonon_voice_items {
            item.set_checked(*id == self.settings.phonon_voice);
        }
    }

    /// A Paradee voice item was clicked (muda already flipped its check;
    /// re-sync all of them so exactly one stays checked).
    fn on_paradee_voice_selected(&mut self, id: &'static str) {
        self.settings.paradee_voice = id.to_string();
        if let Some(player) = &self.player {
            player.set_voice(id);
        }
        self.update_paradee_voice_checks();
        self.update_english_menu_labels();
        self.save_settings();
    }

    fn update_paradee_voice_checks(&self) {
        for (id, item) in &self.paradee_voice_items {
            item.set_checked(*id == self.settings.paradee_voice);
        }
    }

    /// A Zonos voice item was clicked (muda already flipped its check;
    /// re-sync all of them so exactly one stays checked).
    fn on_zonos_voice_selected(&mut self, id: &'static str) {
        self.settings.zonos_voice = id.to_string();
        if let Some(player) = &self.player {
            player.set_voice(id);
        }
        self.update_zonos_voice_checks();
        self.update_english_menu_labels();
        self.save_settings();
    }

    fn update_zonos_voice_checks(&self) {
        for (id, item) in &self.zonos_voice_items {
            item.set_checked(*id == self.settings.zonos_voice);
        }
    }

    fn english_active_voice_name(&self) -> String {
        english_active_voice_name(&self.settings, self.model)
    }

    fn update_english_menu_labels(&self) {
        if let Some(menu) = &self.english_menu {
            menu.set_text(english_menu_title(
                self.model,
                &self.english_active_voice_name(),
            ));
        }
        if let Some(menu) = &self.english_voice_menu {
            menu.set_text(english_voice_menu_title(self.model));
        }
    }

    /// A Persian model item was clicked in `Settings → Persian → Model`.
    fn on_persian_model_selected(&mut self, model: PersianModel) {
        if PersianModel::from_voice(self.settings.persian_voice) == model {
            self.update_persian_menu_state();
            return;
        }
        let voice = model.target(self.settings.persian_voice, self.last_piper_voice);
        self.on_persian_voice_selected(voice);
    }

    /// A Persian voice item was clicked (muda already flipped its check;
    /// re-sync all of them so exactly one stays checked). Applies from the
    /// next chunk; if its model isn't installed it downloads on the next
    /// Persian reading (existing flow).
    fn on_persian_voice_selected(&mut self, voice: PersianVoice) {
        if voice.is_piper() {
            self.last_piper_voice = voice;
        }
        self.settings.persian_voice = voice;
        if let Some(player) = &self.player {
            player.set_persian_voice(voice);
        }
        self.update_persian_menu_state();
        self.save_settings();
    }

    fn update_persian_menu_state(&mut self) {
        let active_model = PersianModel::from_voice(self.settings.persian_voice);
        for (model, item) in &self.persian_model_items {
            item.set_checked(*model == active_model);
            item.set_text(model.menu_label(self.settings.persian_voice, self.last_piper_voice));
        }
        for (voice, item) in &self.persian_voice_items {
            item.set_checked(*voice == self.settings.persian_voice);
        }
        if let Some(detail) = &self.persian_voice_detail {
            detail.set_text(self.settings.persian_voice.guide().detail());
        }
        if let Some(menu) = &self.persian_menu {
            menu.set_text(persian_menu_title(self.settings.persian_voice));
        }
    }

    fn on_speed_selected(&mut self, speed: f32) {
        self.settings.speed = speed;
        if let Some(player) = &self.player {
            player.set_speed(speed);
        }
        self.update_speed_checks();
        self.save_settings();
    }

    fn update_speed_checks(&self) {
        for (speed, item) in &self.speed_items {
            item.set_checked(*speed == self.settings.speed);
        }
    }

    fn on_model_selected(&mut self, variant: ModelVariant) {
        if variant != self.model {
            if let Some(player) = &self.player {
                player.stop();
            }
            // Dropping the player shuts down its controller thread, freeing
            // the old engine; the new variant loads on the next play (and
            // downloads first if it isn't installed, via the existing flow).
            self.player = None;
            self.player_generation = self.player_generation.wrapping_add(1);
            self.awaiting_playlist = false;
            self.prewarming = false;
            self.load_notice_at = None;
            if self.pending_text.is_none() {
                self.reader_model
                    .apply(&PlayerEvent::State(PlayerState::Idle), Instant::now());
            }
            self.model = variant;
            self.settings.model = variant;
            self.active = false;
            self.last_chunk = None;
            self.paused = false;
            if let Some((status, _)) = self.download_activity.clone() {
                self.set_status(&status);
            } else {
                self.set_status("Ready");
            }
            self.update_transport();
            self.save_settings();
        }
        self.update_model_checks();
        self.update_english_voice_state();
        self.update_english_menu_labels();
    }

    fn update_model_checks(&self) {
        for (variant, item) in &self.model_items {
            item.set_checked(*variant == self.model);
        }
    }

    /// Ordered submenu entries of one English voice set.
    fn voice_set_entries(&self, set: ShownVoiceSet) -> Vec<&dyn IsMenuItem> {
        match set {
            ShownVoiceSet::Kokoro => kokoro_voice_entries(&self.voice_headers, &self.voice_items),
            ShownVoiceSet::Phonon => {
                phonon_voice_entries(&self.phonon_voice_headers, &self.phonon_voice_items)
            }
            ShownVoiceSet::Paradee => paradee_voice_entries(&self.paradee_voice_items),
            ShownVoiceSet::Zonos => {
                zonos_voice_entries(&self.zonos_voice_headers, &self.zonos_voice_items)
            }
        }
    }

    /// Sync the "English Voice" submenu with the selected model: it lists
    /// only that model's voices (Kokoro for Fast/Small, the catalog for
    /// Phonon, the four voices for Paradee). A change of family swaps the
    /// whole set; Fast↔Small shows the same set and is a no-op.
    fn update_english_voice_state(&mut self) {
        let want = ShownVoiceSet::for_model(self.model);
        if want == self.voice_set_shown {
            return;
        }
        let result = match &self.english_voice_menu {
            Some(menu) => {
                let old = self.voice_set_entries(self.voice_set_shown);
                let new = self.voice_set_entries(want);
                swap_voice_sets(menu, &old, &new)
            }
            None => return,
        };
        match result {
            Ok(()) => self.voice_set_shown = want,
            Err(err) => {
                let message = format!("Couldn't update the English Voice menu: {err}");
                eprintln!("Warning: {message}");
                self.show_error(&message);
            }
        }
    }

    fn on_unload_selected(&mut self, minutes: u32) {
        self.settings.unload_after_minutes = minutes;
        if let Some(player) = &self.player {
            player.set_unload_after(unload_duration(minutes));
        }
        self.update_unload_checks();
        self.save_settings();
    }

    /// Save the wake-up silence for the current output device (only that
    /// device: other speakers keep their own setting).
    fn on_wake_up_selected(&mut self, wake_up_ms: u32) {
        let Some(device) = self.output_device.clone() else {
            self.update_wake_up_checks();
            self.show_error(
                "Couldn't tell which speaker is in use. Read something on it first, then choose again.",
            );
            return;
        };
        self.settings
            .set_wake_up_ms(&device.name, device.id.as_deref(), wake_up_ms);
        self.update_wake_up_checks();
        self.save_settings();
    }

    /// The saved wake-up silence for the current output device (0 = none).
    fn current_wake_up_ms(&self) -> u32 {
        self.output_device
            .as_ref()
            .and_then(|device| {
                self.settings
                    .output_profile(&device.name, device.id.as_deref())
            })
            .map_or(0, |profile| profile.wake_up_ms)
    }

    fn update_wake_up_checks(&self) {
        let current = self.current_wake_up_ms();
        for (wake_up_ms, item) in &self.wake_up_items {
            item.set_checked(*wake_up_ms == current);
        }
        if let Some(item) = &self.wake_up_device_item {
            item.set_text(wake_up_device_label(self.output_device.as_ref()));
        }
    }

    fn update_unload_checks(&self) {
        for (minutes, item) in &self.unload_items {
            item.set_checked(*minutes == self.settings.unload_after_minutes);
        }
    }

    /// Open `pronunciations.toml` in the OS default editor, creating it first
    /// if it doesn't exist yet.
    fn open_pronunciations(&mut self) {
        let Some(path) = pronunciations_path() else {
            self.show_error(
                "Couldn't open the pronunciations file: no settings path is available.",
            );
            return;
        };
        if !path.exists()
            && let Err(err) = self.pronunciations.save(&path)
        {
            self.show_error(&err.to_string());
            return;
        }
        self.open_in_editor(&path);
    }

    /// Open `settings.toml` in the OS default editor, writing the current
    /// settings first if the file is missing.
    fn open_settings_file(&mut self) {
        let Some(path) = self.settings_path.clone() else {
            self.show_error("Couldn't open the settings file: no settings path is available.");
            return;
        };
        if !path.exists()
            && let Err(err) = self.settings.save(&path)
        {
            self.show_error(&err.to_string());
            return;
        }
        self.open_in_editor(&path);
    }

    fn open_in_editor(&mut self, path: &Path) {
        if let Err(err) = open_command(path).spawn() {
            self.show_error(&format!("Couldn't open {}: {err}", path.display()));
        }
    }

    /// Register the four global shortcuts from settings. Runs once on the
    /// main thread. A binding that fails to parse or register (empty = off,
    /// taken by another app) shows an error but never stops the app or the
    /// other shortcuts.
    fn register_shortcuts(&mut self) {
        // On Wayland, global-hotkey's X11 grab can't see keys from native
        // Wayland apps; bind through the XDG GlobalShortcuts portal instead.
        #[cfg(target_os = "linux")]
        if std::env::var("WAYLAND_DISPLAY").is_ok() {
            self.register_portal_shortcuts();
            return;
        }
        let manager = match GlobalHotKeyManager::new() {
            Ok(manager) => manager,
            Err(err) => {
                self.show_error(&format!("Global shortcuts couldn't be set up: {err}"));
                return;
            }
        };
        let bindings = [
            (
                ShortcutAction::ReadOrPause,
                self.settings.shortcuts.read_or_pause.clone(),
            ),
            (ShortcutAction::Stop, self.settings.shortcuts.stop.clone()),
            (ShortcutAction::Next, self.settings.shortcuts.next.clone()),
            (
                ShortcutAction::Previous,
                self.settings.shortcuts.previous.clone(),
            ),
        ];
        for (action, text) in bindings {
            let hotkey = match parse_binding(&text) {
                Ok(None) => continue,
                Ok(Some(hotkey)) => hotkey,
                Err(err) => {
                    self.show_error(&format!("Shortcut \"{text}\" couldn't be set: {err}"));
                    continue;
                }
            };
            if let Err(err) = manager.register(hotkey) {
                self.show_error(&format!("Shortcut \"{text}\" couldn't be set: {err}"));
                continue;
            }
            self.hotkeys.push((hotkey.id(), action));
        }
        self.hotkey_manager = Some(manager);
    }

    /// Bind the four shortcuts through the XDG portal on a dedicated
    /// thread (Linux/Wayland only); activations and failures come back as
    /// loop events and run the same actions as the X11 path.
    #[cfg(target_os = "linux")]
    fn register_portal_shortcuts(&mut self) {
        let shortcuts = self.settings.shortcuts.clone();
        let proxy = self.proxy.clone();
        let activations = proxy.clone();
        std::thread::spawn(move || {
            if let Err(message) = crate::shortcuts::portal::run(&shortcuts, move |action| {
                let _ = activations.send_event(AppEvent::PortalShortcut(action));
            }) {
                let _ = proxy.send_event(AppEvent::PortalError(message));
            }
        });
    }

    fn on_shortcut(&mut self, event: GlobalHotKeyEvent) {
        if event.state() != HotKeyState::Pressed {
            return;
        }
        let action = self
            .hotkeys
            .iter()
            .find(|(id, _)| *id == event.id())
            .map(|(_, action)| *action);
        if let Some(action) = action {
            self.on_shortcut_action(action);
        }
    }

    fn stop_reading(&mut self) {
        self.pending_text = None;
        self.prewarming = false;
        self.load_notice_at = None;
        self.awaiting_playlist = false;
        self.reader_model
            .apply(&PlayerEvent::State(PlayerState::Idle), Instant::now());
        if let Some(player) = &self.player {
            player.stop();
        }
    }

    fn on_shortcut_action(&mut self, action: ShortcutAction) {
        match Some(action) {
            Some(ShortcutAction::ReadOrPause) => {
                if self.paused {
                    if let Some(player) = &self.player {
                        player.resume();
                    }
                } else if self.active {
                    if let Some(player) = &self.player {
                        player.pause();
                    }
                } else {
                    self.read_clipboard();
                }
            }
            Some(ShortcutAction::Stop) => self.stop_reading(),
            Some(ShortcutAction::Next) => {
                if let Some(player) = &self.player {
                    player.next();
                }
            }
            Some(ShortcutAction::Previous) => {
                if let Some(player) = &self.player {
                    player.previous();
                }
            }
            None => {}
        }
    }
}

impl ApplicationHandler<AppEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // Zero CPU when idle: wake only for new events.
        event_loop.set_control_flow(ControlFlow::Wait);
        self.prewarm_reader_painter();
        if self.tray.is_some() {
            return;
        }
        if let Err(message) = self.create_tray() {
            eprintln!("Error: {message}");
            self.exit_code = 1;
            event_loop.exit();
        } else {
            self.register_shortcuts();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::Player(generation, event) => {
                if generation == self.player_generation {
                    self.on_player_event(event_loop, event);
                }
            }
            AppEvent::Clipboard(event) => self.on_clipboard_event(event),
            AppEvent::Tray(event) => self.on_tray_event(event),
            AppEvent::Menu(event) => self.on_menu_event(event_loop, event),
            AppEvent::Shortcut(event) => self.on_shortcut(event),
            #[cfg(target_os = "linux")]
            AppEvent::PortalShortcut(action) => self.on_shortcut_action(action),
            #[cfg(target_os = "linux")]
            AppEvent::PortalError(message) => self.show_error(&message),
            AppEvent::DownloadStarted(model) => self.on_download_started(model),
            AppEvent::DownloadProgress(model, done, total) => {
                self.on_download_progress(model, done, total)
            }
            AppEvent::DownloadDone(result) => self.on_download_done(result),
            AppEvent::ComparisonDone(result) => {
                for (item, _) in &self.comparison_items {
                    item.set_enabled(true);
                }
                match result {
                    Ok(()) => self.set_status("MP3s saved in Music/Smart Voices"),
                    Err(message) => {
                        notification::show("Voice comparison", &message);
                        self.show_error(&message);
                    }
                }
            }
            AppEvent::ReaderPainter(result) => {
                self.reader_painter_pending = false;
                match *result {
                    Ok(painter) if self.reader.is_none() => self.reader_painter = Some(painter),
                    Ok(_) => {}
                    Err(err) => eprintln!("Warning: Couldn't prewarm the reading panel: {err}"),
                }
            }
            AppEvent::HttpServerExited(generation, result) => {
                self.on_http_server_exited(generation, result);
            }
            AppEvent::Control(request, reply) => {
                let result = self.on_control(event_loop, request);
                // Run the same refresh as every event before answering, so the
                // reply describes the state the client will see.
                self.update_transport();
                self.update_reader(event_loop);
                if reply.send(result).is_err() {
                    eprintln!("error: control client went away before its reply");
                }
                return;
            }
        }
        self.update_transport();
        self.update_reader(event_loop);
    }

    fn window_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(reader) = &mut self.reader else {
            return;
        };
        if reader.id() != window_id {
            return;
        }
        match reader.handle(&event, &self.reader_model) {
            PanelAction::None => {}
            PanelAction::Close => {
                self.reader_model.dismiss();
                self.close_reader();
            }
            PanelAction::Jump(index) => {
                if let Some(player) = &self.player {
                    player.jump(index);
                }
                reader.restore_previous_focus();
            }
            PanelAction::Previous => {
                if let Some(player) = &self.player {
                    player.previous();
                }
                reader.restore_previous_focus();
            }
            PanelAction::PlayPause => {
                if let Some(player) = &self.player {
                    if self.paused {
                        player.resume();
                    } else {
                        player.pause();
                    }
                }
                reader.restore_previous_focus();
            }
            PanelAction::Next => {
                if let Some(player) = &self.player {
                    player.next();
                }
                reader.restore_previous_focus();
            }
            PanelAction::DrawFailed(message) => {
                self.show_error(&message);
                self.reader_failed_reading = Some(self.reader_model.reading_id());
                self.close_reader();
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if self.load_notice_at.is_some_and(|deadline| deadline <= now) {
            self.load_notice_at = None;
            self.busy_notified = true;
            notification::show(
                "Loading voice",
                "Reading will start when the voice is ready.",
            );
        }
        if let Some(hide_at) = self.reader_hide_at
            && hide_at <= now
        {
            if self.reader.as_ref().is_some_and(ReaderWindow::is_hovered) {
                self.reader_hide_at = Some(now + Duration::from_secs(3));
            } else {
                self.close_reader();
            }
        }
        if let Some(reader) = &mut self.reader {
            reader.sync(&self.reader_model, now);
        }
        if let Some(next_at) = self.icon_next_at
            && next_at <= now
        {
            let next = match self.tray_frame {
                Some(1) => 2,
                Some(2) => 3,
                _ => 1,
            };
            if self.set_tray_frame(Some(next)) {
                self.icon_next_at = Some(now + ICON_FRAME_PERIOD);
            }
        }
        let redraw_at = if self.reader.is_some() {
            self.reader_model.next_redraw(now)
        } else {
            None
        };
        event_loop.set_control_flow(next_wake(&[
            self.reader_hide_at,
            redraw_at,
            self.icon_next_at,
            self.load_notice_at,
        ]));
    }
}

/// Status kind for a `Chunk` event: a jump while paused stays "Paused",
/// otherwise the chunk reads as "Reading i of n".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChunkStatus {
    Paused,
    Reading,
}

/// Decide the `Chunk` UI update from the paused state: the status kind plus
/// whether to show the reading (animating) icon.
fn chunk_ui(paused: bool) -> (ChunkStatus, bool) {
    if paused {
        (ChunkStatus::Paused, false)
    } else {
        (ChunkStatus::Reading, true)
    }
}

/// Event-loop deadline: wake for the earliest pending deadline, or plain
/// `Wait` when there are none (zero wakeups when idle).
fn next_wake(deadlines: &[Option<Instant>]) -> ControlFlow {
    deadlines
        .iter()
        .flatten()
        .min()
        .map_or(ControlFlow::Wait, |at| ControlFlow::WaitUntil(*at))
}

/// Build a tray icon from 32×32 RGBA bytes (`None` on invalid data).
fn tray_icon(rgba: &[u8]) -> Option<Icon> {
    Icon::from_rgba(rgba.to_vec(), icon::SIZE, icon::SIZE).ok()
}

/// Ordered "English Voice" submenu entries of the Kokoro set: per group, the
/// disabled header then that group's voice checks.
fn kokoro_voice_entries<'a>(
    headers: &'a [MenuItem],
    items: &'a [(String, CheckMenuItem)],
) -> Vec<&'a dyn IsMenuItem> {
    let mut entries: Vec<&dyn IsMenuItem> = Vec::with_capacity(headers.len() + items.len());
    for ((_group, ids), header) in grouped_english_voices().into_iter().zip(headers.iter()) {
        entries.push(header);
        for id in ids {
            let (_, item) = items
                .iter()
                .find(|(voice, _)| voice == id)
                .expect("a voice item is built for every Kokoro id");
            entries.push(item);
        }
    }
    entries
}

/// Ordered "English Voice" submenu entries of the Phonon set: the "Default"
/// check first, then per group the disabled header and that group's voices.
fn phonon_voice_entries<'a>(
    headers: &'a [MenuItem],
    items: &'a [(&'static str, CheckMenuItem)],
) -> Vec<&'a dyn IsMenuItem> {
    let mut entries: Vec<&dyn IsMenuItem> = Vec::with_capacity(headers.len() + items.len());
    let (_, default) = items.first().expect("the Default item is built first");
    entries.push(default);
    for (group, header) in PhononVoiceGroup::ALL.into_iter().zip(headers.iter()) {
        entries.push(header);
        for voice in PHONON_VOICES.iter().filter(|voice| voice.group == group) {
            let (_, item) = items
                .iter()
                .find(|(id, _)| *id == voice.id)
                .expect("a voice item is built for every catalog voice");
            entries.push(item);
        }
    }
    entries
}

/// Ordered "English Voice" submenu entries of the Paradee set: its four
/// voice checks in model order (no group headers).
fn paradee_voice_entries<'a>(
    items: &'a [(&'static str, CheckMenuItem)],
) -> Vec<&'a dyn IsMenuItem> {
    items
        .iter()
        .map(|(_, item)| item as &dyn IsMenuItem)
        .collect()
}

/// Ordered "English Voice" submenu entries of the Zonos set: per group the
/// disabled header and that group's voices.
fn zonos_voice_entries<'a>(
    headers: &'a [MenuItem],
    items: &'a [(&'static str, CheckMenuItem)],
) -> Vec<&'a dyn IsMenuItem> {
    let mut entries: Vec<&dyn IsMenuItem> = Vec::with_capacity(headers.len() + items.len());
    for (group, header) in ZonosVoiceGroup::ALL.into_iter().zip(headers.iter()) {
        entries.push(header);
        for voice in ZONOS_VOICES.iter().filter(|voice| voice.group == group) {
            let (_, item) = items
                .iter()
                .find(|(id, _)| *id == voice.id)
                .expect("a voice item is built for every Zonos voice");
            entries.push(item);
        }
    }
    entries
}

/// Swap the "English Voice" submenu's voice set: remove every entry of the
/// old set, then insert the new set's entries at positions 0..n (the voices
/// are the whole submenu).
fn swap_voice_sets(
    menu: &Submenu,
    old: &[&dyn IsMenuItem],
    new: &[&dyn IsMenuItem],
) -> Result<(), tray_icon::menu::Error> {
    for entry in old {
        menu.remove(*entry)?;
    }
    for (position, entry) in new.iter().enumerate() {
        menu.insert(*entry, position)?;
    }
    Ok(())
}

/// Status-line label for a running model download.
fn download_label(model: ModelId) -> &'static str {
    match model {
        ModelId::English(ModelVariant::Fast) => "Downloading English voice (Fast)",
        ModelId::English(ModelVariant::Small) => "Downloading English voice (Small)",
        ModelId::English(ModelVariant::Phonon) => "Downloading Phonon",
        ModelId::English(ModelVariant::Paradee) => "Downloading Paradee",
        ModelId::English(ModelVariant::Zonos) => "Downloading Zonos",
        ModelId::Persian(_) => "Downloading Persian voice",
        ModelId::PhononVoices => "Downloading Phonon voices",
        ModelId::Misaki => "Downloading English pronunciation data",
        ModelId::EspeakData => "Downloading English espeak-ng data",
    }
}

/// Short model name shown in `Settings → English (<Model> · <Voice>)`.
fn english_model_short_name(variant: ModelVariant) -> &'static str {
    match variant {
        ModelVariant::Fast => "Kokoro Fast",
        ModelVariant::Small => "Kokoro Small",
        ModelVariant::Paradee => "Paradee",
        ModelVariant::Phonon => "Phonon",
        ModelVariant::Zonos => "Zonos",
    }
}

/// Label for each English model choice in `Settings → English → Model`.
fn english_model_menu_label(variant: ModelVariant) -> &'static str {
    match variant {
        ModelVariant::Fast => "Kokoro Fast (~350 MB)",
        ModelVariant::Small => "Kokoro Small (~130 MB, low memory)",
        ModelVariant::Paradee => "Paradee (~9 MB, fastest)",
        ModelVariant::Phonon => "Phonon (~103 MB, high quality)",
        ModelVariant::Zonos => "Zonos (~1.1 GB, studio quality)",
    }
}

/// Title of the model-dependent voice submenu under `Settings → English`.
fn english_voice_menu_title(variant: ModelVariant) -> &'static str {
    match variant {
        ModelVariant::Fast | ModelVariant::Small => "Voice (Kokoro)",
        ModelVariant::Paradee => "Voice (Paradee)",
        ModelVariant::Phonon => "Voice (Phonon)",
        ModelVariant::Zonos => "Voice (Zonos)",
    }
}

/// Display name of the currently active English voice for `model`.
fn english_active_voice_name(settings: &Settings, model: ModelVariant) -> String {
    match model {
        ModelVariant::Fast | ModelVariant::Small => {
            voice_short_name(&settings.voice).unwrap_or_else(|| settings.voice.clone())
        }
        ModelVariant::Paradee => voice_short_name(&settings.paradee_voice)
            .unwrap_or_else(|| settings.paradee_voice.clone()),
        ModelVariant::Phonon => {
            if settings.phonon_voice == DEFAULT_PHONON_VOICE {
                "Default".to_string()
            } else {
                crate::phonon::find_voice(&settings.phonon_voice)
                    .map(|v| v.name.to_string())
                    .unwrap_or_else(|| settings.phonon_voice.clone())
            }
        }
        ModelVariant::Zonos => ZONOS_VOICES
            .iter()
            .find(|v| v.id == settings.zonos_voice)
            .map(|v| v.label.split(" (").next().unwrap_or(v.label).to_string())
            .unwrap_or_else(|| settings.zonos_voice.clone()),
    }
}

/// Dynamic title of `Settings → English (…)`.
fn english_menu_title(model: ModelVariant, voice_name: &str) -> String {
    format!(
        "English ({} · {voice_name})",
        english_model_short_name(model)
    )
}

fn persian_voice_name(voice: PersianVoice) -> String {
    let family = match PersianModel::from_voice(voice) {
        PersianModel::Pokka => "Pokka",
        PersianModel::TinyAvaV2 => "Tiny Ava v2",
        PersianModel::PocketV2 if voice == PersianVoice::PocketV2 => {
            return "Pocket v2 · Dorna Radio".into();
        }
        PersianModel::PocketV2 => "Pocket v2",
        PersianModel::PocketV1 => return voice.short_label().into(),
        PersianModel::Piper => "Piper",
    };
    format!("{family} · {}", voice.short_label())
}

fn persian_menu_title(voice: PersianVoice) -> String {
    format!("Persian ({})", persian_voice_name(voice))
}

fn persian_voice_label(voice: PersianVoice) -> String {
    format!(
        "{} — {}",
        persian_voice_name(voice),
        voice.guide().summary()
    )
}

/// Status line at the top of Settings → HTTP Server.
fn http_server_status_label(running: Option<(&str, bool)>, configured_listen: &str) -> String {
    match running {
        Some((addr, true)) => format!("Running on {addr} (token auth)"),
        Some((addr, false)) => format!("Running on {addr}"),
        None => format!("Stopped ({configured_listen})"),
    }
}

/// Action label for Settings → HTTP Server's start/stop button.
fn http_server_toggle_label(running: bool) -> &'static str {
    if running { "Stop" } else { "Start" }
}

/// Top-level titles of the `Settings` submenu in display order (`None` =
/// separator), mirroring the append order in `create_tray`. The built menu
/// can't be inspected in tests, so the test below pins this list against the
/// layout instead.
#[cfg(test)]
fn settings_menu_order() -> [Option<&'static str>; 17] {
    [
        Some("English"),
        Some("Persian"),
        None,
        Some("Reading Speed"),
        Some("Pause Length"),
        Some("Speaker Wake-Up"),
        None,
        Some("Launch at Login"),
        Some("Watch the Clipboard"),
        Some("Show Reading Panel While Reading"),
        Some("Animate Icon While Reading"),
        Some("Free Memory When Idle"),
        None,
        Some("HTTP Server"),
        Some("Shortcuts"),
        Some("Edit Pronunciations…"),
        Some("Open Settings File…"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_status_fits_tray_with_percent_and_bytes() {
        for model in [
            ModelId::English(ModelVariant::Fast),
            ModelId::English(ModelVariant::Small),
            ModelId::English(ModelVariant::Phonon),
            ModelId::English(ModelVariant::Zonos),
            ModelId::Persian(PersianVoice::Mana),
            ModelId::Persian(PersianVoice::PocketV2),
            ModelId::PhononVoices,
        ] {
            let status = progress_text(download_label(model), 147_000_000, Some(350_000_000));
            assert_eq!(truncate_status(&status), status);
            assert!(status.contains("42% (147.0 of 350.0 MB)"));
        }
    }

    #[test]
    fn short_status_is_unchanged() {
        assert_eq!(truncate_status("Ready"), "Ready");
        assert_eq!(truncate_status(&"x".repeat(80)), "x".repeat(80));
    }

    #[test]
    fn long_status_is_cut_at_a_char_boundary() {
        let text = format!("Error: {}", "é".repeat(100));
        let cut = truncate_status(&text);
        assert_eq!(cut.chars().count(), 80);
        assert!(cut.starts_with("Error: é"));
    }

    #[test]
    fn speed_labels_use_multiplier_sign() {
        assert_eq!(speed_label(0.75), "0.75×");
        assert_eq!(speed_label(1.0), "1×");
        assert_eq!(speed_label(1.25), "1.25×");
        assert_eq!(speed_label(1.5), "1.5×");
        assert_eq!(speed_label(1.75), "1.75×");
        assert_eq!(speed_label(2.0), "2×");
    }

    #[test]
    fn unload_duration_maps_zero_to_keep_loaded() {
        assert_eq!(unload_duration(0), None);
        assert_eq!(unload_duration(5), Some(Duration::from_secs(300)));
        assert_eq!(unload_duration(60), Some(Duration::from_secs(3600)));
    }

    #[test]
    fn chunk_ui_splits_paused_and_reading() {
        assert_eq!(chunk_ui(true), (ChunkStatus::Paused, false));
        assert_eq!(chunk_ui(false), (ChunkStatus::Reading, true));
    }

    #[test]
    fn next_wake_picks_earliest_or_waits() {
        let now = Instant::now();
        let soon = now + Duration::from_secs(1);
        let later = now + Duration::from_secs(3);
        assert_eq!(next_wake(&[]), ControlFlow::Wait);
        assert_eq!(next_wake(&[None, None, None]), ControlFlow::Wait);
        assert_eq!(
            next_wake(&[Some(later), None, None]),
            ControlFlow::WaitUntil(later)
        );
        assert_eq!(
            next_wake(&[None, Some(soon), None]),
            ControlFlow::WaitUntil(soon)
        );
        assert_eq!(
            next_wake(&[None, None, Some(soon)]),
            ControlFlow::WaitUntil(soon)
        );
        assert_eq!(
            next_wake(&[Some(later), Some(soon), None]),
            ControlFlow::WaitUntil(soon)
        );
        assert_eq!(
            next_wake(&[Some(soon), Some(later), Some(soon)]),
            ControlFlow::WaitUntil(soon)
        );
    }

    #[test]
    fn default_bindings_show_accelerators_and_garbage_shows_none() {
        use crate::settings::Shortcuts;
        let defaults = Shortcuts::default();
        for binding in [
            &defaults.read_or_pause,
            &defaults.stop,
            &defaults.next,
            &defaults.previous,
        ] {
            assert!(menu_accelerator(binding).is_some(), "{binding}");
        }
        assert_eq!(menu_accelerator(""), None);
        assert_eq!(menu_accelerator("ctrl+Space+alt"), None);
    }

    #[test]
    fn http_server_menu_labels_reflect_running_auth_and_stopped_states() {
        assert_eq!(
            http_server_status_label(None, "127.0.0.1:7341"),
            "Stopped (127.0.0.1:7341)"
        );
        assert_eq!(
            http_server_status_label(Some(("0.0.0.0:7341", false)), "0.0.0.0:7341"),
            "Running on 0.0.0.0:7341"
        );
        assert_eq!(
            http_server_status_label(Some(("0.0.0.0:7341", true)), "0.0.0.0:7341"),
            "Running on 0.0.0.0:7341 (token auth)"
        );
        assert_eq!(http_server_toggle_label(false), "Start");
        assert_eq!(http_server_toggle_label(true), "Stop");
    }

    #[test]
    fn language_model_and_voice_menu_labels_match_active_selection() {
        let mut settings = Settings::default();
        assert_eq!(
            english_menu_title(
                ModelVariant::Fast,
                &english_active_voice_name(&settings, ModelVariant::Fast)
            ),
            "English (Kokoro Fast · Heart)"
        );
        assert_eq!(
            english_voice_menu_title(ModelVariant::Fast),
            "Voice (Kokoro)"
        );
        assert_eq!(
            english_voice_menu_title(ModelVariant::Small),
            "Voice (Kokoro)"
        );
        assert_eq!(
            english_voice_menu_title(ModelVariant::Paradee),
            "Voice (Paradee)"
        );
        assert_eq!(
            english_voice_menu_title(ModelVariant::Phonon),
            "Voice (Phonon)"
        );
        assert_eq!(
            english_voice_menu_title(ModelVariant::Zonos),
            "Voice (Zonos)"
        );
        assert_eq!(
            english_menu_title(
                ModelVariant::Zonos,
                &english_active_voice_name(&settings, ModelVariant::Zonos)
            ),
            "English (Zonos · Savannah)"
        );
        settings.phonon_voice = "NbpkqMVS3CJeq2j8".into();
        assert_eq!(
            english_menu_title(
                ModelVariant::Phonon,
                &english_active_voice_name(&settings, ModelVariant::Phonon)
            ),
            "English (Phonon · Zoey)"
        );

        assert_eq!(
            PersianModel::from_voice(PersianVoice::PocketDariush),
            PersianModel::PocketV2
        );
        assert_eq!(
            PersianModel::from_voice(PersianVoice::ManaDariush),
            PersianModel::TinyAvaV2
        );
        assert_eq!(
            persian_menu_title(PersianVoice::Mana),
            "Persian (Tiny Ava v2 · Mana)"
        );
        assert_eq!(
            persian_menu_title(PersianVoice::PocketV2),
            "Persian (Pocket v2 · Dorna Radio)"
        );
        assert_eq!(
            persian_menu_title(PersianVoice::RezaIbrahim),
            "Persian (Piper · Reza Ibrahim)"
        );
    }

    #[test]
    fn persian_picker_distinguishes_speakers_and_family_shortcuts_follow_selection() {
        use PersianVoice::*;
        let labels = PERSIAN_VOICES.map(persian_voice_label);
        assert_eq!(
            labels
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            labels.len()
        );
        assert_eq!(
            persian_voice_label(Mana),
            "Tiny Ava v2 · Mana — Female · Clear, even tone · Pixel ≈12.4× · Mac ≈5.8×"
        );
        assert_eq!(
            persian_voice_label(Pocket),
            "Pocket v1 — Female · Light, higher pitch · Mac ≈1.3×"
        );
        assert_eq!(
            PersianModel::Pokka.target(PokkaRaviMini, Amir),
            PokkaRaviMini
        );
        assert_eq!(PersianModel::Pokka.target(Pocket, Amir), PokkaMana);
        assert!(
            PersianModel::Pokka
                .menu_label(PokkaRaviMini, Amir)
                .starts_with("Pokka · Ravi Mini (~132 MB) — Male · Natural, brisk")
        );
        assert_eq!(PersianModel::Piper.target(Mana, Ganji), Ganji);
        assert!(
            PersianModel::Piper
                .menu_label(Mana, Ganji)
                .contains("Ganji (~67 MB per voice) — Male · Warm, steady")
        );
    }

    #[test]
    fn settings_menu_groups_by_language_then_playback_and_app() {
        assert_eq!(
            settings_menu_order(),
            [
                Some("English"),
                Some("Persian"),
                None,
                Some("Reading Speed"),
                Some("Pause Length"),
                Some("Speaker Wake-Up"),
                None,
                Some("Launch at Login"),
                Some("Watch the Clipboard"),
                Some("Show Reading Panel While Reading"),
                Some("Animate Icon While Reading"),
                Some("Free Memory When Idle"),
                None,
                Some("HTTP Server"),
                Some("Shortcuts"),
                Some("Edit Pronunciations…"),
                Some("Open Settings File…"),
            ]
        );
    }
}
