//! The optional private Mana → Dariush converter lives in the user's model
//! directory. Only the local Unix socket can receive pronunciation requests.
use crate::player::Synth;
use std::path::Path;

#[cfg(not(unix))]
pub fn load(_: &Path) -> Result<Box<dyn Synth>, String> {
    Err("The local Dariush converter requires a Unix socket.".into())
}

#[cfg(unix)]
pub use local::load;

#[cfg(unix)]
mod local {
    use super::*;
    use crate::{
        persian,
        player::SynthesizedAudio,
        pocket::{
            g2p::G2p,
            normalize_fa::{is_persian_letter, marked},
            text_v2::split_sentences,
        },
        tiny_ava as ipa,
    };
    use serde_json::{Value, json};
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
        path::PathBuf,
        time::Duration,
    };

    #[derive(serde::Deserialize)]
    struct Pack {
        timeout_seconds: u64,
        max_pcm_bytes: u64,
    }
    struct Voice {
        socket: PathBuf,
        pack: Pack,
        g: G2p,
    }

    fn failed<T>(_: T) -> String {
        eprintln!("error: local Mana voice service failed");
        "Cannot use the local Dariush converter. Check the installed voice pack and its service."
            .into()
    }
    pub fn load(dir: &Path) -> Result<Box<dyn Synth>, String> {
        let pack: Pack =
            serde_json::from_slice(&std::fs::read(dir.join("voice.json")).map_err(failed)?)
                .map_err(failed)?;
        if pack.timeout_seconds == 0 || pack.max_pcm_bytes == 0 || pack.max_pcm_bytes == u64::MAX {
            return Err(failed(()));
        }
        Ok(Box::new(Voice {
            socket: dir.join("voice.sock"),
            pack,
            g: G2p::load().map_err(failed)?,
        }))
    }

    // Preserve word boundaries for multi-word place names in the voice pack.
    fn sentence(raw: &str, g: &mut G2p) -> Result<Vec<Value>, String> {
        let (phones, counts) = persian::pronounce(g, raw).map_err(failed)?;
        let mut words = Vec::new();
        let mut remaining = phones.iter();
        let mut counts = counts.into_iter();
        let mut state = ipa::StressState::default();
        for word in raw.split_whitespace() {
            let n = if word.chars().any(is_persian_letter) {
                counts.next().ok_or_else(|| failed(()))?
            } else {
                0
            };
            let mut pieces = Vec::new();
            for ph in remaining.by_ref().take(n) {
                let tokens: Vec<_> = ipa::ge2pe_word_to_ipa_in_context(ph, &mut state)
                    .into_iter()
                    .map(|(p, s)| (ipa::SYMBOLS[p as usize], s))
                    .collect();
                pieces.push(json!([ph, tokens]));
            }
            if pieces.len() != n {
                return Err(failed(()));
            }
            if word.ends_with(['.', '،', '؛', '؟', '!', ':']) {
                state.on_punct();
            }
            words.push(json!([word, pieces]));
        }
        if remaining.next().is_some() || counts.next().is_some() {
            return Err(failed(()));
        }
        Ok(words)
    }

    impl Synth for Voice {
        fn synthesize(
            &mut self,
            text: &str,
            _: &str,
            speed: f32,
        ) -> Result<SynthesizedAudio, String> {
            let lines = split_sentences(&marked(text))
                .iter()
                .map(|part| sentence(part, &mut self.g))
                .collect::<Result<Vec<_>, _>>()?;
            let request = json!({"lines":lines, "speed":speed,"radio":persian::radio_request()});
            let mut conn = UnixStream::connect(&self.socket).map_err(failed)?;
            let timeout = Some(Duration::from_secs(self.pack.timeout_seconds));
            conn.set_read_timeout(timeout).map_err(failed)?;
            conn.set_write_timeout(timeout).map_err(failed)?;
            serde_json::to_writer(&mut conn, &request).map_err(failed)?;
            conn.write_all(b"\n").map_err(failed)?;
            let mut header = [0; 8];
            conn.read_exact(&mut header).map_err(failed)?;
            let size = u64::from_le_bytes(header);
            if size == 0 || size > self.pack.max_pcm_bytes || !size.is_multiple_of(4) {
                return Err(failed(()));
            }
            let mut raw = vec![0u8; usize::try_from(size).map_err(failed)?];
            conn.read_exact(&mut raw).map_err(failed)?;
            let samples: Vec<_> = raw
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(f32::from_le_bytes)
                .collect();
            if !samples.iter().all(|x| x.is_finite()) {
                return Err(failed(()));
            }
            Ok(SynthesizedAudio {
                samples,
                sample_rate: 24000,
            })
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::local::load;
    #[test]
    fn missing_pack_cannot_select_another_speaker() {
        assert!(load(std::path::Path::new("tests/fixtures/uninstalled-voice")).is_err());
    }
}
