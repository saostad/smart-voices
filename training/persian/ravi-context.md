# Ravi contextual readings

The reader uses the encoder in the existing local Ravi pack. It shares one run
per clause between the homograph classifier and ezafe recognition. The radio
profile retains its existing independent reading path. The distributed files
contain no speaker, user dictionary, audio or encoder.

## Weight layout

The trained parameters live in `assets/persian/ravi-context.bin`, little-endian
float32. The matching JSON describes the layer width, normalization epsilon,
lexical class offsets in floats and output spellings. In order the arrays are

* layer normalization scale and bias, each with 768 values
* the hidden projection, 160 rows of 768 values, followed by 160 biases
* binary output weights and bias, 160 values followed by one scalar
* individual homograph classifiers, one row per reading with 768 weights and
  a final intercept. A low margin leaves the spelling unchanged.

The input to the heads is the average of the early output over a word's
subtokens. In this pack it represents layers 7 through 11 of the frozen
FaBERT encoder, revision `4cad2850ab81452041924fad29010ec0361322b6`.
The heads reuse the project's previous training run on the public
[HomoRich corpus](https://huggingface.co/datasets/MahtaFetrat/HomoRich-G2P-Persian)
at the revision in `config.json`. The link head was fitted on 793,588
word boundaries, with 89,164 validation positions. This release connects
the existing head and selected lexical projections to the spelling reader.
The acoustic model is unchanged.

## Verification

Use `smart-voices persian-phones --ravi` with one UTF-8 sentence per line
to check the `written` field on an installation with the private Ravi pack.
For example, compare «هواشناسی هشدار داد» with «هشدار سیل صادر شد»,
«قیمت امروز تغییر نکرد» with «قیمت امروز طلا را بخوان», and both instances
of «مرد» in «او مرد خوبی بود، ولی پدرش سال گذشته مرد.»

The score is a cue about a word boundary. The reader can also use protected
spelling, familiar word pairs and a pause before a separate object or
time phrase. The acoustic model can still pronounce an unwritten link or miss
a written mark. Listen to both sides of a contrast before attributing a gain
to the voice. A speech transcript can omit both short vowels and ezafe.
