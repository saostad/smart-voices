//! Silent diagnostic. Input is one artist, tab, and announcement per line.
use smart_voices::{
    lang::Lang,
    persian,
    pipeline::spoken_text,
    pocket::{g2p::G2p, normalize_fa::marked, text_v2::split_sentences},
    pronounce::Pronunciations,
};
use std::io::{self, BufRead};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut g = G2p::load()?;
    let replacements = Pronunciations::with_defaults();
    for line in io::stdin().lock().lines() {
        let line = line?;
        let (name, text) = line
            .split_once('\t')
            .ok_or("Expected artist, tab and announcement")?;
        let spoken = spoken_text(text, Lang::Persian, &replacements, Default::default());
        let mut words = vec![];
        for sentence in split_sentences(&marked(&spoken)) {
            words.extend(
                persian::with_request(Default::default(), "radio", name, || {
                    persian::pronounce(&mut g, &sentence)
                })?
                .0,
            );
        }
        println!("{}", words.join(" "));
    }
    Ok(())
}
