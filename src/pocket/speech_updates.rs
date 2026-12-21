//! Shared Persian speech *data* only. Never upload input, load code or replace a model.
use super::{
    settings::PocketSettings,
    speech::{DATA, Profile},
};
use std::{
    fs,
    io::Read,
    path::Path,
    sync::{Arc, LazyLock, RwLock},
    time::Duration,
};

const SOURCE: &str =
    "https://raw.githubusercontent.com/saostad/smart-voices/main/assets/persian/speech.json";
const CACHE: &str = "persian-speech.json";

struct Store {
    active: Arc<Profile>,
    status: &'static str,
}

impl Store {
    fn bundled() -> Self {
        Self {
            active: Arc::new(Profile::parse(DATA.to_vec()).expect("bundled Persian speech")),
            status: "bundled",
        }
    }

    fn restore(&mut self, path: &Path, limit: u32) -> Result<(), &'static str> {
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err("unreadable speech cache"),
        };
        let profile = bounded(file, limit)?;
        if profile.number > self.active.number {
            self.active = Arc::new(profile);
            self.status = "cached";
        }
        Ok(())
    }

    fn install(&mut self, profile: Profile, path: &Path) -> Result<(), &'static str> {
        if profile.number < self.active.number {
            return Err("older speech version");
        }
        if profile.number == self.active.number {
            if profile.raw != self.active.raw {
                return Err("changed data without a version increase");
            }
            self.status = "current";
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|_| "cannot create speech cache folder")?;
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&tmp, &profile.raw)
            .and_then(|()| fs::rename(&tmp, path))
            .map_err(|_| "cannot save speech update")?;
        self.active = Arc::new(profile);
        self.status = "updated";
        Ok(())
    }
}

static STORE: LazyLock<RwLock<Store>> = LazyLock::new(|| RwLock::new(Store::bundled()));

pub(crate) fn snapshot() -> (Arc<Profile>, &'static str) {
    let store = STORE.read().expect("speech data lock");
    (store.active.clone(), store.status)
}

pub(crate) fn current() -> Arc<Profile> {
    snapshot().0
}

fn bounded(reader: impl Read, limit: u32) -> Result<Profile, &'static str> {
    let mut bytes = Vec::new();
    reader
        .take(u64::from(limit) + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "incomplete speech data")?;
    if bytes.len() > limit as usize {
        return Err("speech data exceeds size limit");
    }
    Profile::parse(bytes)
}

fn fetch(settings: &PocketSettings) -> Result<Profile, &'static str> {
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(settings.speech_timeout_seconds.into()))
        .build();
    let response = agent
        .get(SOURCE)
        .call()
        .map_err(|_| "speech update unavailable")?;
    if response.status() != 200 {
        return Err("unexpected speech update response");
    }
    bounded(response.into_reader(), settings.speech_max_bytes)
}

fn report(reason: &'static str) {
    let mut store = STORE.write().expect("speech data lock");
    store.status = "fallback";
    let version = store.active.version().to_owned();
    drop(store);
    let message =
        format!("Keeping Persian speech {version}. Check your connection and Pocket settings.");
    eprintln!(
        "warn: fallback: true, attempted=persian_speech_update, reason={reason}, taken=keep_{version}. {message}"
    );
    crate::notification::show("Persian speech update failed", &message);
}

/// One-shot CLI reads the last verified version, with no network request.
pub(crate) fn restore(path: &Path, settings: &PocketSettings) {
    let restored = STORE
        .write()
        .expect("speech data lock")
        .restore(&path.with_file_name(CACHE), settings.speech_max_bytes);
    if let Err(reason) = restored {
        report(reason);
    }
}

/// Load locally before accepting requests. Only the tray or standalone server polls.
pub(crate) fn start(path: &Path, settings: &PocketSettings) {
    restore(path, settings);
    if settings.speech_update_hours == 0 {
        return;
    }
    let path = path.with_file_name(CACHE);
    let settings = settings.clone();
    if std::thread::Builder::new()
        .name("persian-speech-updates".into())
        .spawn(move || {
            loop {
                let result = fetch(&settings).and_then(|profile| {
                    STORE
                        .write()
                        .expect("speech data lock")
                        .install(profile, &path)
                });
                if let Err(reason) = result {
                    report(reason);
                }
                std::thread::sleep(Duration::from_secs(
                    u64::from(settings.speech_update_hours) * 3600,
                ));
            }
        })
        .is_err()
    {
        report("cannot start speech update worker");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persian::Dictionary;
    use serde_json::json;

    fn sample(version: &str) -> Profile {
        let mut value: serde_json::Value = serde_json::from_slice(DATA).unwrap();
        value["version"] = json!(version);
        value["words"]["آواز"] = json!("AvAz");
        Profile::parse(serde_json::to_vec(&value).unwrap()).unwrap()
    }

    #[test]
    fn new_data_survives_offline_restart_and_advances_radio_revision_only_after_save() {
        let folder = std::env::temp_dir().join(format!("sv-speech-test-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        let path = folder.join(CACHE);
        let max = PocketSettings::default().speech_max_bytes;
        let mut store = Store::bundled();
        let old = store.active.clone();
        let dict = Dictionary::default();
        let revision = |profile: &Profile| dict.revision_with_speech(b"test", &profile.raw);
        store.install(bounded(DATA, max).unwrap(), &path).unwrap();
        assert_eq!(store.status, "current");
        assert!(!path.exists());
        store.install(sample("999999.10"), &path).unwrap();
        assert_ne!(revision(&old), revision(&store.active));
        assert_eq!(old.reading("آواز"), None);
        assert_eq!(store.active.reading("آواز").as_deref(), Some("AvAz"));
        assert!(store.install(sample("999999.9"), &path).is_err());
        assert!(
            store
                .install(sample("999999.11"), &path.join("rejected"))
                .is_err()
        );
        assert!(bounded(&DATA[..DATA.len() / 2], max).is_err());
        assert!(bounded(DATA, DATA.len() as u32 - 1).is_err());
        assert_eq!(store.active.version(), "999999.10");
        let mut offline = Store::bundled();
        offline.restore(&path, max).unwrap();
        assert_eq!(offline.status, "cached");
        assert_eq!(revision(&store.active), revision(&offline.active));
        fs::write(&path, b"broken").unwrap();
        assert!(offline.restore(&path, max).is_err());
        assert_eq!(offline.active.version(), "999999.10");
        fs::remove_dir_all(folder).unwrap();
    }
}
