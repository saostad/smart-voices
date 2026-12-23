---
language: fa
tags:
- g2p
- persian
- homograph-disambiguation
datasets:
- MahtaFetrat/HomoRich-G2P-Persian
---

# Dorna G2P 3

A Persian homograph classifier for [Smart Voices](https://github.com/saostad/smart-voices).
It chooses phonemes for 286 ambiguous spellings in context. A base grapheme-to-phoneme engine still supplies ordinary words and low-confidence readings. Use Pocket v2 or Tiny Ava to synthesize speech. The acoustic model stays separate.

## Training and evaluation

The [HomoRich dataset](https://huggingface.co/datasets/MahtaFetrat/HomoRich-G2P-Persian) is used with its recommended train and test split. See config.json for the pinned revision, SHA-256 digests and hyperparameters. The trainer keeps a target only when it occurs once, removes duplicate train sentences and excludes tokenized test sentences from training. There were 357,377 retained source sentences plus 51 weighted examples covering colloquial speech, singers and ambiguous terms. A per-spelling logistic regression classifier scores nearby words, immediate neighbours, adjacent word pairs and sentence boundaries. The trainer discounts individual context words shared by multiple overlapping features. We selected the weights on a validation subset of the training split (first SHA-256 byte of space-joined UTF-8 tokens below 26), then refit on the entire training split.

Of 93,595 eligible deduplicated test cases, 93,570 had a model entry. Choosing the most frequent training reading got 53,511 correct. The contextual classifier got 89,789 correct (95.96%), up from 87,516 with the previous classifier. At the deployment margin, it handled 72,498 cases with 72,081 correct (99.42%). Accuracy describes reading selection on these targets only. The other cases go to the existing G2P engine. No acoustic quality or speaker similarity was measured. The artist and phrase dictionaries are curated starting points and may need regional or personal adjustments.

## Reproduce

Use Python 3.12 in a virtual environment in this folder. Set DORNA_TRAIN_PYTHON to its Python executable if Cargo uses a different interpreter. Building a verified snapshot does not require the training packages.

```sh
python3 -m pip install -r requirements.txt
python3 train.py --data /tmp/homorich --output /tmp/context.json
```

In the Smart Voices source tree, the model file is assets/persian/context.json. Rebuild the app to embed a new model. The Rust implementation in src/persian.rs scores the learned weights and resolves user corrections, artist metadata, phrases and explicit short vowels. The TSV files use one reading per word in Pocket v2 notation. An optional trailing 1 indicates an ezafe. Run the persian_phones example with tab-separated artist and sentence on standard input for a silent trace.

## Personal corrections

In Smart Voices open Settings → Persian Pronunciations and add a block below the commented examples. Save the file. The next reading uses it. Omit profile to apply a rule everywhere. The ordinary Edit Pronunciations file also accepts Persian spelling with vowel marks.

```toml
[[entry]]
written = "ابی"
phones = "?ebi"
profile = "radio"
example = "این آهنگ با صدای ابی است"
```

The control API exposes GET and PUT /v1/persian with an entry array, and GET /v1/persian/revision. PUT replaces the whole list after validation. Speech requests can supply persianProfile and persianArtist. The local radio regenerates Persian clips when the revision changes. Invalid edits must be fixed before Persian synthesis resumes.

Corrections remain local. To train privately, append `--corrections /path/to/persian-pronunciations.toml`. Use a sentence containing the target once. The trainer treats opted-in examples across profiles as global evidence. Only words with enough examples of competing readings produce classifier entries. Exact dictionary rules work independently. Keep privately trained weights local since context features contain individual words.

### Shared speech updates

Edit [speech.json](../../assets/persian/speech.json) for corrections shared with Readly.
Increase its numeric dotted version on every change. Schema 1 uses unmarked Persian
word keys and one Pocket phone group per value. A trailing 1 denotes ezafe.
Personal dictionaries, explicit vowel marks and longer phrases take precedence.
The public file must contain only approved readings and takes. Private corrections,
reading text and training examples stay local.

The pocket24k map is keyed by a whole phone group. Each value is a clean,
base64-encoded mono PCM16 little-endian take at 24 kHz, at most one second.
Pocket v2 uses it between its normal overlapping chunk boundaries, even offline.
Other voices use their own speaker. The cadence factors scale the configured
sentence fall for the previous syllable, final level and opening pitch threshold.
Setting the fall to zero bypasses both edges.

Both apps embed a baseline. After validation, a single push to Smart Voices main
makes the version available to Readly and to Smart Voices installations with
`pocket.speech_update_hours` enabled. Each reads the same public file, validates
it and caches it locally. The tray and server pin the profile for each synthesis.
The profile bytes are part of the Persian revision so Dorna Radio rebuilds its
announcements before switching the catalog. Use a higher version even to revert
a correction. Test before pushing because the live data URL follows main.

To ship the latest baseline with an offline build of Readly, include the same
file under app/src/main/resources/app/readly/persian when packaging Readly.
Engine code, the context model and new schemas still require app releases.

### One speech engine for desktop, radio and Android

The Readly library in [persian-core](../../persian-core) compiles the same Pocket,
Tiny Ava, G2P, intonation, noise reduction and mastering sources as the desktop
app. Platform playback and cancellation use the C ABI. The build produces
`dorna.json` and `dorna-android-arm64.zip` alongside the installers. The manifest
pins the Smart Voices commit, core revision and digest of each packaged file.
The radio server includes the core ID in the voice revision so it regenerates
audio after a code, model or public dictionary change.

Add approved, public examples to `training/persian/examples.tsv`. On a change
to the training inputs the release job trains the context model, checks its
held-out score against the reference, and supplies the same bytes to all builds.
An unchanged public snapshot is verified by digest. Use Python 3.11+ to reproduce
the build locally from the project root.

```sh
python3 persian-core/bundle.py train "$HOME/.cache/dorna-training"
cargo test
bash persian-core/android.sh
```

### Mana duration and pitch

[Tensor overrides](../../assets/persian/mana-heads.json) adapt [Tiny Ava v2 by mehdi-hf](https://huggingface.co/mehdi-hf/tiny-ava/tree/3640815e1b1b428421b48f4a4b760e678f27dd39), distributed under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The changes affect the first output of the duration and prosody projections (386 trained coefficients including biases). Training used aligned speech from [Farsi ASR](https://huggingface.co/datasets/farsi-asr/farsi-asr-dataset/tree/59f14ee2ffce2f9e454d80f2b6d29016dd513492/radio), archive Iran_Dastavard_Iran_SalamSobhBekheir. Recording groups were kept separate across training, validation and testing. No private speaker reference is included.

The desktop and Android libraries bind the four tensors when opening the original graph. Replacing those tensors in the original ONNX yields SHA-256 d4b3f70491f88447589cf494d770393b858b999fa02e3fb21187e83c35ff91f8. Keep the model digest and initializer names in sync when changing the base model.

For a new acoustic checkpoint, publish a compatible ONNX file first, then
update its URL, size and SHA-256 in `assets/persian/models.json`. Prefer an
immutable Hugging Face revision. Preserve `original` to identify pre-migration
installations. A changed digest selects a separate install folder. This workflow
does not train an acoustic voice from articles, private dictionaries or listener
recordings. A change to the native interface requires a new ABI and reader support.
