# Smart Voices

Smart Voices reads copied text aloud on Linux, Windows, and macOS. Copy text
anywhere and hear it read right away — Markdown from ChatGPT, Claude, or Grok
is spoken like a person would read it. It's a tiny tray app (about 20 MB)
that uses almost no CPU or memory when idle.

How it works: the app watches your clipboard, cleans up Markdown for speech
(tables read row by row, lists with ordinals, code announced instead of
spelled out, links shortened to site names, emoji removed), and reads it with
an on-device voice. Persian text automatically switches to your chosen
Persian voice. Speech generation runs on your computer.

## Downloads

Get the latest build from the
[Releases page](https://github.com/saostad/smart-voices/releases/latest).
Every push to `main` publishes a new release with:

- Windows: `smart-voices-windows-x86_64-setup.exe` — an installer that adds
  Smart Voices to the Start menu and to Apps & features for uninstalling. It
  isn't code-signed, so SmartScreen may warn: click More info → Run anyway.
- macOS (Apple Silicon): `smart-voices-macos-arm64.dmg` — open it and drag
  Smart Voices into Applications. The app is signed but not notarized by
  Apple, so the first time right-click it and choose Open.

There is no Linux download; [build from source](#building-from-source) there.

On first launch the app sits in your tray (menu bar on macOS). The first
reading downloads the voice model (see sizes below), then plays.

## First run: voice downloads

Models download automatically when first needed:

The tray status and reading panel show which voice is downloading, with a
percentage and downloaded/total MB when the server provides the size. Without
a size, they show the MB received. A desktop notification announces each model
download once; reading starts automatically when it finishes. New copies
replace the text waiting to be read. Stop cancels the pending reading while
letting the download finish for next time.

| Model | Size | When |
|---|---|---|
| Fast (default English voice) | ~350 MB | First English reading |
| Small (slower, low-memory English) | ~130 MB | Only if you pick it in Settings |
| English pronunciation data (Kokoro/Paradee) | ~18 MB | First Kokoro or Paradee English reading (including upgrades) |
| Paradee (tiny, fastest English) | ~9 MB | Only if you pick it in Settings |
| English espeak-ng data (Paradee) | ~7 MB | First Paradee English reading |
| Phonon (best-quality English) | ~103 MB | Only if you pick it in Settings |
| Phonon voices (37 English voices) | ~9.5 MB | First reading with a Phonon voice other than Default |
| Zonos (studio-quality English, for fast computers) | ~1.1 GB | Only if you pick it in Settings |
| Persian voice (Tiny Ava v2 · Mana, default) | ~36 MB | First Persian reading (English-only use never downloads it) |
| Persian voice (Pokka · Mana) | ~487 MB | Also used by the private full Ravi profile |
| Persian voice (Pokka · Ravi Mini) | ~132 MB | Mini weights, requires the private Ravi profile |
| Persian voice (Pocket v1 or v2) | ~230 MB | Only if you pick a Pocket voice in Settings |
| Persian voice (Piper, smaller) | ~67 MB | Only if you pick a Piper voice in Settings |

You can also pre-download from a terminal:
`smart-voices download`, `smart-voices download --model small`,
`smart-voices download --model paradee`, `smart-voices download --model phonon`,
`smart-voices download --model zonos`, or `smart-voices download --persian`.
These commands print download progress in the terminal too.

## The tray menu

By default every new copy is read aloud automatically, and a new copy stops
the current reading and reads the new text. Click the tray icon to open the
menu: a status line (`Ready`, `Downloading English voice (Fast)… 42%`,
`Loading voice…`, `Preparing…`, `Reading 3 of 12`, `Paused`, …),
`Read Copied Text Automatically` (the main on/off switch), `Read Clipboard`,
`Pause`/`Resume`, `Stop`, `Previous`/`Next Sentence`, `Show Reading Panel`,
the `Settings` submenu, and `Quit`.

While reading, a small panel shows the text with the current word
highlighted; click a paragraph to jump there, or use its Previous / Pause /
Next buttons. Close it to hide it for that reading.
The panel also opens during downloads and voice loading if automatic display
is enabled, and shows download progress before audio starts. Voice loads that
take more than three seconds trigger one desktop notification. Download,
voice-loading, and playback failures appear in the tray status, the panel,
and a desktop notification. Notifications follow your desktop's notification
permissions and Do Not Disturb settings.

The `Settings` submenu holds everything customizable:

- `English (<Model> · <Voice>)` — everything for English speech:
  - `Model` — Kokoro Fast, Kokoro Small, Paradee, Phonon or Zonos; switching
    reloads the voice and updates the `Voice` submenu beneath it.
  - `Voice (<Model>)` — the selected model's voices: 28 Kokoro voices grouped by
    accent and gender for Kokoro Fast/Small, 4 distilled Kokoro voices for
    Paradee, Default plus 37 catalog voices in American, British and Characters
    groups for Phonon, or 10 voices in American, British · Irish and Characters
    groups for Zonos.
  - `Read Numbers and Symbols Naturally` — say numbers, dates, money, codes,
    units and symbols the way a person would.
  - `Fix Hard Names and Foreign Words` — off by default; respell about 25,000
    hard names and foreign words. It helps names a voice gets badly wrong and
    can hurt ones it already says well.
  - `Date Order (09/10)` — month first (the default) or day first, for dates
    that could be either. A date elsewhere in the text that can only be one way,
    like 25/10, settles it for that text.
- `Persian (<Model>)` — everything for Persian speech:
  - `Voice` lets you compare and select speakers across all Persian models.
    Each row gives the voice, its sound and its generation speed relative
    to full Ravi on each device. For example, Ravi Mini produces about
    twice as much speech per second on Pixel 11 Pro and 2.6 times as much
    on Mac Studio. Reading Speed controls playback separately. The selected
    voice also shows the estimated time to generate ten seconds of speech.
  - `Model` shows the speaker each shortcut selects and the approximate
    model size. Tiny Ava v2 starts with Mana. Piper remembers your last choice.
  - Sound descriptions are listening impressions. Speed estimates use the same
    four Persian passages after warm-up at normal speed. Pixel 11 Pro figures
    match Readly. Mac Studio figures use the median throughput of three runs
    in Smart Voices. Desktop-only voices show just the Mac estimate.
  - Pokka ships with Mana
    (`pokka-mana`). Its optional Ravi speaker (`pokka-ravi`) shares the same
    weights. Install a private Ravi profile with its pronunciation model at
    `models/pokka-ravi/ravi.pokka` and restart to use it in the menu,
    CLI and local HTTP API. Keep the Mana download for full Ravi.
    Ravi Mini (`pokka-ravi-mini`) reads the same private profile with
    [Pokka Mini Q8 weights](https://huggingface.co/bgub/pokka/resolve/b446ce463298e0b45565b8885c6ab5d74b5e141e/pokka-mini-web/model.safetensors)
    in `models/pokka-ravi-mini/model.safetensors`. Restart after adding the
    weights. Mini works without the full Mana download. All speech and
    pronunciation processing stays on the device.
    Pocket v2 adds Dariush
    when `models/pocket-v2-dariush/dariush.onnx` is installed. Tiny Ava v2
    shares a single model between Mana (`tiny-ava-v2`), Parisa
    (`tiny-ava-v2-parisa`) and the private Dariush · Fast
    (`tiny-ava-v2-dariush`). Fast requires `models/tiny-ava-v2-dariush/dariush.ava`
    and the matching Mana download. Each AVA1 file contains its base model
    hash, voice index, log pitch offset and the learned waveform weights.
    Restart after installing a private pack. All Dariush options stay local.
    The Pocket and studio API IDs are `pocket-v2-dariush` and `mana-dariush`.
    The last one requires `models/mana-dariush/voice.json` with positive
    `timeout_seconds` and `max_pcm_bytes`, plus a private `voice.sock` in
    that directory. Each connection takes one UTF-8 JSON line with
    pronunciation `lines`, `speed` and a `radio` flag. It returns a little-endian
    u64 byte count and mono float32 little-endian PCM at 24 kHz.
    English words in Persian sentences stay with the selected Persian voice.
    The reader checks its pronunciation list, then looks up English sounds
    in 124,075 offline [CMUdict](https://github.com/cmusphinx/cmudict/tree/74790861f652b15e4ac49015a90074ad62a27690) entries.
    Ravi and Ravi Mini keep English phrases together during ezafe prediction.
    The voice can still have a Persian accent or choose a different reading
    of a word with multiple meanings. Unlisted words use a spelling rule and
    a notice identifies the approximation. See the [CMUdict license](assets/persian/cmudict-LICENSE)
    and [reproducible dictionary build](training/english/lexicon.py).
    To fix a word, open `Edit Pronunciations…` and add it with its Persian spelling.
  - `Compare Clipboard (MP3)` appears when the models folder contains trusted,
    single-voice Pocket v2 `.onnx` files in `pocket-previews/`. Restart after
    adding files. Copy Persian text and select a voice or `All voices` to
    export level-matched AI samples to `Music/Smart Voices/` using ffmpeg.
    `MP3 Quality` sets `comparison_kbps` (128, 192 by default, or 256). Installed
    Pocket v2 and Tiny Ava are included for comparison. Auditions use the
    current pronunciation rules without inserting stock recordings into
    local voices. They never start playback or change the selected reader.
- `Reading Speed` — 0.75× to 2×.
- `Pause Length` — Short, Normal, Long, or Full model pauses.
- `Speaker Wake-Up` — for the speaker in use right now (named at the top of
  the submenu), play ¼–3 seconds of silence before reading so a Bluetooth
  speaker that sleeps when idle doesn't cut off the first words. Each speaker
  keeps its own choice, so built-in speakers stay at `Off`. Saved in
  `settings.toml` as `[output_devices."JBL Flip 5"]` / `wake_up_ms = 500`
  (0–5000); on Linux the PipeWire / PulseAudio sink name also works as the
  key.
- `Launch at Login` — start with your computer (reflects the real system
  state).
- `Watch the Clipboard` — turn clipboard watching off entirely.
- `Show Reading Panel While Reading` — show the panel automatically while
  reading.
- `Animate Icon While Reading` — animate the tray icon while reading.
- `Free Memory When Idle` — free the voice memory after 1–60 minutes, or
  `Never`. The timer counts from when reading stops or is paused; resuming a
  paused reading after that reloads the voice first. On macOS the app runs
  with `MallocLargeCache=0` so freed memory goes back to the system: the app
  bundle sets it for Finder and Dock launches, and other starts (login item,
  command line) restart once with it. Set `MallocLargeCache` yourself to skip
  this.
- `HTTP Server` — start or stop the desktop app's HTTP API server (persisted as
  `server.enabled`), toggle `Allow Network Access` (`0.0.0.0` vs `127.0.0.1`
  while keeping the configured port), or open `settings.toml` (`Configure…`) to
  customize the port, `server.token_file`, concurrency, or limits.
- `Shortcuts` — shows the current bindings; change them in `settings.toml`
  and restart.
- `Edit Pronunciations…` / `Open Settings File…` — teach the app words
  (SQL → "sequel"); edits apply on the next reading.

## Shortcuts

Global shortcuts work everywhere, even when another app is focused:

| Action | macOS | Linux / Windows |
|---|---|---|
| Read / Pause | ⌃⌥Space | Ctrl+Alt+Space |
| Stop | ⌃⌥. | Ctrl+Alt+. |
| Next Sentence | ⌃⌥→ | Ctrl+Alt+→ |
| Previous Sentence | ⌃⌥← | Ctrl+Alt+← |

Set a binding to `""` in `settings.toml` to disable it.

## Where things live

| | macOS | Linux | Windows |
|---|---|---|---|
| Settings | `~/Library/Application Support/smart-voices/settings.toml` | `~/.config/smart-voices/settings.toml` | `%APPDATA%\smart-voices\settings.toml` |
| Pronunciations | same folder, `pronunciations.toml` | same folder | same folder |
| Voice models | `~/Library/Application Support/smart-voices/models/` | `~/.local/share/smart-voices/models/` | `%APPDATA%\smart-voices\models\` |

Run `smart-voices persian-phones` with UTF-8 text on standard input to inspect
Persian pronunciations without speaking. Each input line produces one JSON
record with the engine core ID, dictionary revision and ordered phonemes.
Use `--radio` to include radio-specific dictionary entries. With the private
Ravi pack installed, use `smart-voices persian-phones --ravi` to see the
actual written prompts sent to Ravi, one JSON record per line. The `written`
field includes inferred ezafe, short vowels and phrase boundaries. A prompt
is a pronunciation aid. Verify the resulting audio before judging a reading.

Shared corrections live in `assets/persian/speech.json` for individual words (increase the profile
version) and `assets/persian/phrases.tsv` for context-specific readings.
Private dictionary entries stay on this computer.

Override the settings file with the `SMART_VOICES_CONFIG` environment
variable (full file path) and the models folder with `SMART_VOICES_MODELS`.

## Linux notes

- On GNOME, install the "AppIndicator and KStatusNotifierItem Support"
  extension to see the tray icon. On Debian/Ubuntu,
  `scripts/package-deb.sh` turns a release build into a `.deb` that installs
  everything for you. Otherwise copy `smart-voices` and the libraries beside
  it to `~/.local/bin`, and `packaging/linux/smart-voices.desktop` to
  `~/.local/share/applications` (and to `~/.config/autostart` to start at
  login).
- Clipboard watching needs X11 or XWayland. On pure Wayland without XWayland,
  use the tray icon / shortcuts to read instead.
- Global shortcuts use the XDG GlobalShortcuts portal on Wayland sessions
  (your desktop may ask you to confirm them once; needs GNOME 48+, KDE 6, or
  similar) and a classic key grab on X11.

## Building from source

You need a Rust toolchain (stable), CMake, a C/C++ compiler, and libclang (for espeak-ng bindings). From the repository root:

```sh
scripts/fetch-onnxruntime.sh
cargo build --release
```

The binary lands at `target/release/smart-voices`. Keep `libonnxruntime.so*`
(Linux), `libonnxruntime*.dylib` (macOS), or `onnxruntime.dll` (Windows)
beside it. The fetch script verifies pinned archives from sherpa-onnx
v1.13.8 and copies only ONNX Runtime 1.28.2; no sherpa libraries are used.
espeak-ng 1.52 is compiled from source and linked statically through
`espeak-rs-sys`; on Windows it uses the static CRT. On
Linux, install the audio headers first:
`sudo apt-get install libasound2-dev pkg-config cmake libclang-dev`. On macOS,
`scripts/bundle-macos.sh` wraps the binary in `Smart Voices.app` and signs it
with the "Smart Voices Code Signing" certificate from your keychain (override
the name with `SMART_VOICES_SIGN_IDENTITY`). Every build signed with the same
certificate keeps its macOS permissions and menu bar setting; without it the
script warns and falls back to an ad-hoc signature, and
`SMART_VOICES_REQUIRE_SIGNING=1` makes that an error. CI imports the same
certificate from the `MACOS_SIGNING_P12` and `MACOS_SIGNING_P12_PASSWORD`
repository secrets.

Local bundles take their version from the newest release tag in the checkout's
history (`git pull` brings new tags), stamped into `Cargo.toml` for the build
only. Without a tag the script warns and uses the `Cargo.toml` version.

## Command line

Running `smart-voices` with no arguments starts the tray app. Everything in the
tray menu is also available from the command line and the [HTTP API](#http-api):

| Tray menu | Command | HTTP API |
|---|---|---|
| Read Clipboard | `read-clipboard` | `POST /v1/playback {"clipboard":true}` |
| A new copy is read | `play TEXT`, `play -`, `play --file PATH` | `POST /v1/playback {"text":"…"}` |
| Pause / Resume | `pause`, `resume`, `toggle` | `POST /v1/playback/pause`, `/resume`, `/toggle` |
| Stop | `stop` | `POST /v1/playback/stop` |
| Previous / Next Sentence | `previous`, `next` | `POST /v1/playback/previous`, `/next` |
| Click a paragraph in the panel | `jump N` (from 1) | `POST /v1/playback/jump {"index":N}` (from 0) |
| Status line, panel text | `status [--json]` | `GET /v1/playback` |
| Show Reading Panel | `show-panel` | `POST /v1/panel` (tray only) |
| Quit | `quit` | `POST /v1/quit` |
| Every Settings entry | `config get`, `config set`, `config reset` | `GET`, `PATCH /v1/settings` |
| Launch at Login | `config set autostart true` | `GET`, `PUT /v1/autostart` |
| Edit Pronunciations | `config get`, `set`, `reset pronunciations` | `GET`, `PUT`, `DELETE /v1/pronunciations` |
| Open Settings File, Change Shortcuts | `config path`, `config set shortcuts.stop …` | `GET`, `PATCH /v1/settings` |
| Voice download progress | `download` | `POST`, `GET /v1/downloads` |
| Voice lists | `voices` | `GET /v1/capabilities` |

The commands in the first rows act on the running tray app, or on
`smart-voices serve` if there's no tray, so `smart-voices pause` pauses whatever
is reading. `config set` applies right away on a running app, except `server.*`,
`shortcuts.*` and `pocket.speech_*`, which need a restart. Set `SMART_VOICES_URL` and
`SMART_VOICES_TOKEN` to control a service on another machine.

Smart Voices, Readly and Dorna Radio share [Persian speech data](training/persian/README.md#shared-speech-updates).
To enable background updates, run `smart-voices config set pocket.speech_update_hours 24`
and restart the tray or server. The default of zero disables requests. A check
at startup and every configured interval fetches only the public speech file
from GitHub. Text, local dictionaries and recordings on your device stay local.
Under `[pocket]`, `speech_timeout_seconds` defaults to 30 and `speech_max_bytes`
to 8388608 (the format limit). Both must be positive. The last verified version
stays available offline. `GET /v1/persian/revision` reports `speechVersion` and
`speechUpdate`, including `fallback` after a failed check.

These commands need nothing running (handy for scripts and testing):

- `smart-voices speak "<text>"` — read text aloud (`--voice`, `--speed`,
  `--model fast|small|phonon|paradee|zonos`, `--persian-voice tiny-ava-v2|tiny-ava-v2-parisa|tiny-ava-v2-dariush|pocket-v2-dariush|mana-dariush|pocket-v2|pocket|amir|gyro|reza_ibrahim|ganji|ganji_adabi`, `--verbose`).
  With `--model phonon`, `--voice` takes a catalog voice name (e.g. `Zoey`) or `default`;
  with `--model paradee`, it takes one of its four voice names; with
  `--model zonos`, one of its voice names (e.g. `Savannah`).
- `smart-voices clean [<file>]` — print how text would be cleaned for speech,
  one chunk per line (reads stdin without a file).
- `smart-voices download` — fetch voice models up front (`--model`,
  `--persian`).
- `smart-voices watch` — print each copy and, with `--auto-read`, read it
  aloud (Ctrl+C quits).

## Performance

Measured on an M1 Pro Mac: idle tray uses about 11–50 MB and 0% CPU (the
voice unloads after 15 idle minutes); synthesis runs at about 0.2×
real-time (5× faster than playback). From copy to first sound takes about
0.3–0.5 seconds while the voice is loaded, and about 1.5 seconds right after
it was unloaded.

Kokoro and Paradee also download English pronunciation data (~18 MB, once):
the original misaki US/British dictionaries (Apache-2.0) and misaki-rs POS
tagger (MIT). Only the voice's regional dictionaries are loaded. Unknown words
and numeric words use the same statically linked espeak-ng as Persian Piper.
Paradee (Apache-2.0, distilled from Kokoro) additionally downloads the
standalone espeak-ng data bundle (~7 MB) because its own files contain no
`espeak-ng-data` directory.

### Zonos (studio quality, for fast computers)

Zonos is [ZONOS3-Mini](https://huggingface.co/Zyphra/ZONOS3-Mini) by Zyphra
(Apache-2.0): the most natural English voice here, with a ~1.1 GB download
and about 1.4 GB of memory while loaded. It runs in `zonos3-server`, Zyphra's
native runtime, which ships next to the app (about 6 MB; built from a pinned
commit by `scripts/build-zonos3.sh`) and only starts when Zonos is the
selected model. The app starts it on a free localhost port, and it stops when
the voice unloads or the app quits. On Linux and Windows it runs on the CPU
and needs AVX2 (most CPUs from 2013 on); on Apple Silicon it uses the GPU.
Persian text still uses the Persian voice.

On a 2015 quad-core laptop CPU (i7-6700HQ) it synthesizes a paragraph in
about 0.6–0.7× its playback time, and the runtime takes about 2 seconds to
start; newer machines are much faster.

`settings.toml` takes a `[zonos]` table:

| Key | Default | Meaning |
|---|---|---|
| `startup_timeout_secs` | 120 | Seconds to wait for the runtime to load the model (1–3600) |
| `request_timeout_secs` | 600 | Seconds to wait for one sentence's audio (1–3600) |
| `use_gpu` | `true` on macOS, else `false` | Run on the GPU (Metal); CPU-only builds ignore it |
| `server_path` | empty | A `zonos3-server` to use instead of the bundled one, e.g. your own CUDA or Vulkan build |
| `batch_slots` | 1 | Generation slots the runtime reserves (1–64); one reader needs one, more slow startup and reading |
| `decoder_lanes` | 1 | Parallel waveform decoders (1–16); more compete with generation for the CPU |
| `rate_bytes_per_sec` | 15 | Speaking rate asked of the model for long text, in UTF-8 bytes per second (5–30) |
| `chunk_overhead_secs` | 0.25 | Extra seconds each sentence gets, so one-word sentences aren't rushed (0–2) |
| `laci` | `true` | Zyphra's LACI guard, which redoes skipped text and invented audio |

Without a speaking rate the model guesses how long a short sentence lasts and
often keeps talking after it ("Sure!" came out as two seconds of made-up
words), so the app always asks for one. Reading Speed is applied after
synthesis, like Phonon: asking the model to speak faster than its natural
rate makes it drop words.

`SMART_VOICES_ZONOS3_SERVER` also points at another runtime when
`server_path` is empty. The voice is `zonos_voice` (default `savannah`).

`settings.toml` takes a `[pocket]` table for the Persian Pocket voices:

| Key | Default | Meaning |
|---|---|---|
| `max_tokens` | 50 | Longest chunk sent to the model, in tokens (8–50); higher means fewer, longer pieces |
| `min_tokens` | 8 | Shortest chunk the planner aims for, in tokens (1–`max_tokens`); higher means fewer tiny pieces |
| `temperature` | 0.3 | Sampling randomness (0–1.5); higher means more varied, less predictable speech |
| `decode_steps` | 0 | Sampler decode steps (0–4); higher may improve quality at more cost, and 0 uses the model's own value |
| `eos_threshold` | -2 | End-of-speech logit threshold (-10–10); higher means the model stops sooner |
| `frames_after_eos` | 0 | Frames generated after the end-of-speech signal (0–10); higher means a longer tail |
| `g2p_window_chars` | 120 | Characters per pronunciation window for long sentences (40–1000); higher means fewer, longer windows |
| `sentence_fall_semitones` | 3 | Pocket v2 full stops target this many semitones below the recent voice pitch (0–6). Set 0 to disable. |
| `sentence_fall_ms` | 300 | Maximum length of the final voiced passage to shape (100–600 ms). |
| `pitch_floor_hz` | 100 | Lowest pitch to track for statement endings (60–180 Hz). |
| `pitch_ceiling_hz` | 400 | Highest pitch to track (200–600 Hz). |
| `voicing_threshold` | 0.63 | Minimum normalized correlation for a voiced frame (0.5–1). |
| `noise_db` | 8 | Maximum noise reduction in dB (0–15). |
| `noise_floor_db` | -34 | Noise ceiling in dBFS at the radio reference level (-65 to -30). |
| `presence_db` | 2.5 | Speech clarity in dB (0–5). |

The private Pokka Ravi reader uses these additional `[pocket]` settings in Smart Voices and Readly. It checks each bounded sentence before playing it. Isolated advice keeps a full stop after a weather warning. Dorna Radio already checks its own takes and receives dry audio.

| Key | Default | Meaning |
|---|---|---|
| `ravi_ezafe_confidence` | 94 | Minimum score (%) for predicted ezafe links, 80–99. Higher values give fewer automatic links. Written marks and fixed phrases take priority. |
| `ravi_advice_pause_ms` | 360 | Gap after a warning, in milliseconds (100–700) |
| `ravi_phrase_chars` | 120 | Full Ravi splits long passages near punctuation and clause boundaries (60–300 characters, 0 disables splitting). |
| `ravi_buffer_seconds` | 20 | Extra desktop playback lookahead for short Ravi phrases (0–40 seconds, 0 disables the extra queue). Playback starts with the first available audio. |
| `ravi_pitch_hz` | 180 | Maximum sustained median pitch (110–320 Hz) |
| `ravi_pitch_ms` | 800 | Pitch analysis window (300–3000 ms) |
| `ravi_periodicity` | 55 | Minimum periodicity for a voiced frame (20–85%) |
| `ravi_voiced` | 32 | Minimum voiced share of the window (10–90%) |
| `ravi_attempts` | 3 | Maximum performances per sentence (1–3). A rejected take stays out of the audio. If all fail, the reader reports the error. |
| `ravi_mini_temperature` | 0.32 | Ravi Mini sampling temperature (0–1.5) |
| `ravi_mini_seed` | 2177 | Ravi Mini initial sampling seed (unsigned 32-bit integer) |
| `ravi_mini_stride` | 1 | Ravi Mini seed increment for a new take (positive unsigned 32-bit integer) |
| `ravi_ms_per_char` | 215 | Length budget per character (100–600 ms), plus the voice profile’s buffer allowance |

Pokka Ravi, Tiny Ava, Pocket and Pocket v2 apply the same speech cleanup as Readly. Set both noise reduction
and clarity to zero to bypass it. Requests with `persianProfile: "radio"` supply the
original take to Dorna, which applies the mix once before adding music.

Pocket v2 applies the contour only at full stops and keeps the original duration.
Questions, commas and already low endings keep their original inflection.

`smart-voices synth … --set pocket.max_tokens 30` tries a value for one run without saving it.

`settings.toml` accepts `silence_scale = 0.2` (0.01–10, also available as
Pause Length in the tray), `pause_min_seconds = 0.2` (positive finite seconds),
and `pause_amplitude = 0.01` (0–1). The latter two control pause detection.

Piper inference scales are read from the tarball’s `<voice>.onnx.json` file
(the Persian ONNX files do not contain those metadata fields).

Playback resampling also accepts `resample_cutoff_ratio = 0.99` (0–1,
exclusive of 0) and `resample_filter_zeros = 6` (1–64) in settings.toml.
These retain the old resampler’s cutoff and window defaults.

### Command-line audio export and settings

Generate audio without a tray, desktop session, or audio output device:

```sh
smart-voices synth "Hello world." -o hello.wav
smart-voices synth --file article.md -o article.flac --speed 1.25
printf 'Hello world.' | smart-voices synth -o - --format mp3 > hello.mp3
smart-voices speak "Hello world." --out hello.ogg --model phonon
smart-voices synth "Hello." -o float.wav --float --sample-rate 48000
smart-voices synth "Hello." -o hello.wav --silence-scale 0.5 --set resample_filter_zeros 12
```

Input is one quoted text argument, `--file PATH`, or stdin (text `-`, or
omitted when piped). Markdown cleanup, pronunciation rules, language detection,
Persian voice selection and chunk pauses match playback. Use `--` before text
starting with `--`. Existing `speak TEXT` still plays through speakers.

WAV and raw PCM (`.pcm` / `.raw`) are built in: mono, signed 16-bit
little-endian by default, or IEEE float32 with `--float`. FLAC, MP3 and Ogg
Opus (`.ogg` / `.opus`) require **ffmpeg on PATH**, with the `flac`,
`libmp3lame` and `libopus` encoders respectively. No substitute format is
written if an encoder is missing. These external encoders add no bundled
dependencies or licensing changes to the app binary; your ffmpeg distribution
has its own license. Its default compression settings apply. Output extension
selects the format; `--format` must agree if supplied. Stdout and extensionless
paths require `--format`. Progress/errors go to stderr; stdout contains audio
only for `--out -`. Output uses the first chunk's sample rate by default;
mixed-rate chunks are resampled with the configured filter.

Export requires installed models and never downloads them implicitly. Discover
models/voices with `smart-voices voices` or `voices --model phonon`; install
with `smart-voices download --model phonon` (or another model), and
`download --persian-voice pocket-v2` for Persian. All settings use saved defaults.
Override any Settings key for one export with `--key-name VALUE` or
`--set dotted.key VALUE`. For example `--phonon-voice default`,
`--persian-voice amir`, `--pause-min-seconds 0.1`, or
`--set shortcuts.stop ""`. Desktop-only settings have no effect on file export.

```sh
smart-voices config list                 # All values and voice/model catalogs
smart-voices config list --json          # Machine-readable values
smart-voices config get shortcuts.stop
smart-voices config set speed 1.25
smart-voices config set shortcuts.stop 'ctrl+alt+Q'
smart-voices config set autostart true   # OS Launch at Login setting
smart-voices config get pronunciations
smart-voices config set pronunciations '[{"written":"SQL","spoken":"sequel","case_sensitive":false,"whole_word":true}]'
smart-voices config get pronunciations.path
smart-voices config reset speed
smart-voices config reset                # Reset settings.toml, keeping dictionary/login item
smart-voices config path
```

Settings changes are validated by the same service used when loading/saving UI
settings. Speed must be 0.5–2; voice/model values must be catalog IDs. Shortcut
values use the app's existing shortcut parser; an empty string disables one.
Pronunciation set replaces the full dictionary; reset restores built-in rules.
Autostart reset disables Launch at Login. Restart a running tray app after
editing settings: it holds settings in memory and may overwrite external edits.
Pronunciations reload at the next reading; autostart updates the OS immediately.
`SMART_VOICES_CONFIG` selects an alternate settings file (the pronunciation file
is adjacent); `SMART_VOICES_MODELS` selects the models directory.
Run `smart-voices --help` for the complete CLI usage.

## HTTP API

Run a service with warm, lazy-loaded engines. `/v1/speak` needs no audio device,
and models are downloaded only when you ask with `POST /v1/downloads`:

```sh
smart-voices download --model fast
smart-voices download --persian-voice pocket-v2
smart-voices serve
curl http://127.0.0.1:7341/v1/health
curl http://127.0.0.1:7341/v1/capabilities
curl http://127.0.0.1:7341/v1/speak -H 'Content-Type: application/json' \
  -d '{"text":"Hello world.","format":"ogg"}' -o hello.ogg
curl http://127.0.0.1:7341/v1/speak -H 'Content-Type: application/json' \
  -d '{"text":"سلام دنیا.","language":"fa","format":"wav"}' -o persian.wav
curl http://127.0.0.1:7341/v1/speak -H 'Content-Type: application/json' \
  -d '{"text":"Hello.","timings":true}'
```

Authentication is optional on **every** listen address. Prefer localhost or a
Tailscale address. When no token is configured, anything that can reach the
port can use the service. For a Docker BFF, configure host access explicitly
(e.g. host.docker.internal with a host-gateway mapping on Linux), bind a
reachable interface and protect it with a firewall and/or token. Bearer tokens
over plain HTTP are not encrypted; use Tailscale or a trusted TLS proxy.

```sh
umask 077
openssl rand -hex 32 > "$HOME/.config/smart-voices/http-token"
smart-voices serve --listen 127.0.0.1:7341 \
  --token-file "$HOME/.config/smart-voices/http-token"
# Health is always public, even with a token:
curl http://127.0.0.1:7341/v1/health
curl http://127.0.0.1:7341/v1/capabilities \
  -H "Authorization: Bearer $(cat "$HOME/.config/smart-voices/http-token")"
curl http://127.0.0.1:7341/v1/speak \
  -H "Authorization: Bearer $(cat "$HOME/.config/smart-voices/http-token")" \
  -H 'Content-Type: application/json' \
  -d '{"text":"Hello.","format":"wav"}' -o hello.wav
```

The token file is trimmed and read once at startup; an empty file is an error.
Restart after changing it. Tokens, request text and audio are never logged.
Startup logs address/auth/limits; each request logs method/path/status/time and
character count. SIGINT/SIGTERM stop admission and drain accepted jobs.

All flags override the matching persisted `server.*` key for this run only.
For example, `smart-voices config set server.max_chars 20000`.
The settings table and defaults are:

| Flag | Settings key | Default | Validation |
|---|---|---|---|
| (tray only) | server.enabled | false | boolean; start/stop the HTTP server from the desktop app |
| --listen | server.listen | 127.0.0.1:7341 | IP address:port (IPv6 in brackets) |
| --token-file | server.token_file | "" (auth off) | readable nonempty file when set |
| --max-concurrency | server.max_concurrency | 1 | positive integer |
| --read-timeout-secs | server.read_timeout_secs | 10 | positive seconds, at most u32::MAX; total headers/body deadline |
| --max-header-bytes | server.max_header_bytes | 16384 | positive integer |
| --accept-poll-ms | server.accept_poll_ms | 10 | positive milliseconds, at most u32::MAX; accept/shutdown polling interval |
| --linger-drain-bytes | server.linger_drain_bytes | 1048576 | positive integer |
| --linger-secs | server.linger_secs | 2 | positive seconds, at most u32::MAX |
| --max-lingering-rejections | server.max_lingering_rejections | 4 | positive integer |
| --max-handlers | server.max_handlers | 16 | positive integer; simultaneous request handlers |
| --max-queue | server.max_queue | 4 | nonnegative integer |
| --max-chars | server.max_chars | 20000 | positive Unicode character count |
| --max-body-bytes | server.max_body_bytes | 1048576 (1 MiB) | positive integer |
| --idle-unload-secs | server.idle_unload_secs | 1200 | nonnegative integer; 0 keeps engines warm |
| (tray only) | server.tray_listen | 127.0.0.1:0 | IP address:port; port 0 picks a free port |
| (tray only) | server.tray_accept_poll_ms | 250 | positive milliseconds, at most u32::MAX |

`GET /v1/health` returns contract/version/ready/missing/auth/modelsLoaded.
It is always unauthenticated. `ready` is true only when the configured English
model (including support data) and Persian voice are installed; `missing` lists
the missing model labels (empty when ready). This uses filesystem checks only.
Request body reads run in separate handlers bounded by `max_handlers`; overflow
returns 429 without reading its body. Headers and body share a total read deadline
(`read_timeout_secs`); header size is bounded by `max_header_bytes`.
Connections close after one response; send `Content-Length` for request bodies.
Chunked transfer encoding is rejected with 400. Shutdown drains admitted synthesis
jobs, not uploads.
`GET /v1/capabilities` lists English and Persian models, installation state,
voices, available encoders, languages and limits. Each Persian model includes
a `guide` with `gender`, `sound`, `mac` and, for voices shared with Readly,
`pixel`. Each benchmark reports `device`, `relative` (speed vs Ravi) and
`secondsForTen` (estimated seconds to generate ten seconds of speech).
WAV is built in. Ogg Opus and MP3 require ffmpeg with libopus/libmp3lame.

`POST /v1/speak` accepts JSON only; unknown fields are rejected:

| Field | Meaning |
|---|---|
| text | Required, nonempty after cleanup |
| language | auto (default), en, fa; auto switches per chunk as the CLI does |
| voice | Persian voice id overrides persian_voice for this request; otherwise an English voice id for the configured model. See /v1/capabilities for valid ids; never persisted |
| speed | Optional 0.5–2 multiplier |
| format | ogg (default, Opus), wav, mp3 |
| input | markdown (default sanitizer), plain (whitespace cleanup only) |
| maxChars | Optional positive limit no greater than the service limit |
| timings | false (default) returns audio; true returns JSON with base64 audio |
| model | English model for this request: fast, small, phonon, paradee or zonos; never persisted |
| normalizeText | Read numbers and symbols naturally; overrides the setting for this request |
| respellNames | Respell hard names and foreign words; overrides the setting for this request |
| dateOrder | month_first or day_first; overrides the setting for this request |
| silenceScale | Pause length multiplier, 0.01–10; overrides the setting for this request |

Explicit en/fa reject chunks detected in the other language with code 7;
use auto for mixed text. Per-request settings never modify settings.toml.
Audio responses include Content-Type, X-Contract, X-Duration-Sec, X-Voice,
X-Model, X-Language (en/fa/mixed), X-Sample-Rate. Mixed metadata joins voice
and model IDs with commas. Timings JSON includes contract, version, mimeType,
durationSec, language, voice, model, sampleRate, audioBase64, words and
wordsAvailable. The engines have no real timestamps: words is [] and
wordsAvailable is false, rather than estimated timestamps.

Every error uses
`{"contract":1,"error":{"code":2,"kind":"invalid_request","message":"..."}}`.
Clients should branch on code, which is null for transport/auth errors.

| HTTP | code | Meaning |
|---|---|---|
| 400 | 2 | Bad JSON, unknown field, invalid enum/range |
| 401 | null | Missing/wrong bearer token; WWW-Authenticate: Bearer |
| 404 / 405 | null | Unknown route / wrong method |
| 413 | 5 | Body or effective character limit exceeded |
| 415 | 4 | Non-JSON content type or requested encoder unavailable |
| 422 | 4 | Empty text after cleanup |
| 422 | 7 | Requested language cannot serve detected text |
| 429 | null | Queue full; Retry-After: 1 (seconds) |
| 500 | 6 | Synthesis or encoding failed |
| 503 | 3 | Required model missing; message gives the exact download command |

### Control routes

`smart-voices serve` and the tray app both serve these, so the CLI and other
clients can do what the tray menu does. The tray listens on `server.tray_listen`
(default: a free local port) and always requires a token: it generates one
unless `server.token_file` is set, and publishes its address and token in
`tray.control.json` next to the settings file, readable only by you. `serve`
publishes `serve.control.json` the same way.

Control routes are stricter than `/v1/speak`, because they change settings and
play sound: any request with an `Origin` header gets 403, so a web page can't
reach them, and without a token only this machine may call them (403 otherwise).
`POST`, `PUT`, `PATCH` and `DELETE` need `Content-Type: application/json`.

| Route | Body | Result |
|---|---|---|
| `GET /v1/playback` | | Playback status |
| `POST /v1/playback` | `{"text":"…"}` or `{"clipboard":true}` | Starts reading aloud; status |
| `POST /v1/playback/pause`, `resume`, `toggle`, `stop`, `next`, `previous` | `{}` | Status |
| `POST /v1/playback/jump` | `{"index":N}` | Goes to chunk N (from 0); status |
| `GET /v1/settings` | | `settings` (flat, dotted keys), `paths`, `restartRequired` |
| `PATCH /v1/settings` | `{"speed":1.25,"date_order":"day_first"}` | Saves and applies all or none |
| `GET`, `PUT`, `DELETE /v1/pronunciations` | PUT: `{"entries":[{"written":"GUI","spoken":"gooey"}]}` | `entries`; DELETE resets to defaults |
| `GET`, `PUT /v1/autostart` | PUT: `{"enabled":true}` | `enabled` |
| `POST /v1/downloads` | `{"model":"phonon"}` and/or `{"persianVoice":"amir"}` | 202; downloads in the background |
| `GET /v1/downloads` | | `active`, and each job's `state`, `doneBytes`, `totalBytes`, `error` |
| `POST /v1/panel` | `{}` | Opens the reading panel; 409 on `serve`, which has no window |
| `POST /v1/quit` | `{}` | Stops the host |

Playback status is `{contract, host, state, status, index, count, text, chunks,
error}`, with `state` one of `idle`, `loading`, `playing` or `paused`. On `serve`,
playback opens the audio device on the first reading, and a missing voice returns
503 instead of downloading; the tray downloads it, as a copied text does.

If `serve` and the tray both run, each reads on its own: the CLI talks to the
tray first.

For a systemd user service, copy
`packaging/linux/smart-voices-serve.service` to
`~/.config/systemd/user/`, adjust ExecStart to your binary path, then run
`systemctl --user daemon-reload` and
`systemctl --user enable --now smart-voices-serve.service`.
Set server defaults with `config set` before starting it.

Early HTTP rejections send the full response and FIN, then discard incoming bytes
until EOF, `server.linger_drain_bytes`, or `server.linger_secs`. Overflow
rejections run outside the accept loop, bounded by `server.max_lingering_rejections`.
If both handler and rejection capacity are exhausted, new sockets are closed
without a response and a warning is logged. Fully consumed requests close immediately.

## Credits

The English text normalizer (`src/normalize.rs`) and name lexicon
(`assets/respell.tsv`) are ported from
[Underdog Woof](https://huggingface.co/ConwayResearch/Underdog-Woof), under the
Underdog Non-Commercial License 1.0: free for non-commercial use with credit.
Any commercial use of this app would need a license from Underdog or both
features removed.

The default Persian voice is powered by
[tiny-ava](https://huggingface.co/mehdi-hf/tiny-ava) (Mehdi Allahyari /
OncillaAI, CC BY 4.0).
