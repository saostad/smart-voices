"""Build the shared, indexed Persian spellings from CMUdict. No network or TTS.

Source: https://github.com/cmusphinx/cmudict/tree/74790861f652b15e4ac49015a90074ad62a27690
Run python3 training/english/lexicon.py /path/to/cmudict.dict in Smart Voices.
The upstream license is distributed with the data and in the file trailer.
"""
import hashlib
from pathlib import Path
import re
import struct
import sys

DATA = Path(__file__).resolve().parents[2] / "assets/persian"
SOURCE = "81917843c7f44ce2b094ac63873c2c7a4cf802040792c455ba3ca406891c3d22"
CONSONANTS = {
    "B": "ب", "CH": "چ", "D": "د", "DH": "د", "F": "ف", "G": "گ",
    "HH": "ه", "JH": "ج", "K": "ک", "L": "ل", "M": "م", "N": "ن",
    "NG": "نگ", "P": "پ", "R": "ر", "S": "س", "SH": "ش", "T": "ت",
    "TH": "ت", "V": "و", "W": "و", "Y": "ی", "Z": "ز", "ZH": "ژ",
}
# Standalone and following a consonant. Preserve short vowels in spelling
# instead of leaving the reader to infer them from a Persian homograph.
VOWELS = {
    "AA": ("آ", "ا"), "AE": ("اَ", "َ"), "AH": ("اَ", "َ"), "AO": ("آ", "ا"),
    "AW": ("آو", "او"), "AY": ("آی", "ای"), "EH": ("اِ", "ِ"),
    "ER": ("اِر", "ِر"), "EY": ("اِی", "ِی"), "IH": ("اِ", "ِ"),
    "IY": ("ای", "ی"), "OW": ("او", "و"), "OY": ("اُی", "ُوی"),
    "UH": ("اُ", "ُ"), "UW": ("او", "و"),
}


def spelling(sequence):
    phones = [v.rstrip("012") for v in sequence]
    pieces = []
    for i, phone in enumerate(phones):
        previous = phones[i - 1] if i else ""
        after = phones[i + 1] if i + 1 < len(phones) else ""
        if phone in CONSONANTS:
            # The nasal already carries the velar stop. Before /k/ only
            # the nasal is needed ("bank", "think").
            if phone == "NG" and after == "K":
                pieces.append("ن")
                continue
            if phone == "G" and previous == "NG":
                continue
            if not i and phone == "S" and after in {"K", "T", "P"}:
                pieces.append("اِ")
            if phone == "Y" and after == "IY":
                pieces.append("یِ")
            else:
                pieces.append(CONSONANTS[phone])
            continue
        # ER ends in a written ر. The following vowel attaches directly
        # ("history", "natural"), with no second syllable onset.
        standalone = not i or (previous in VOWELS and previous != "ER")
        if phone == "AH" and not after:
            value = "ا"
        elif sequence[i] == "AH0" and after == "L" and previous == "ER":
            value = "َ"
        elif phone == "AH" and sequence[i].endswith("0"):
            # English reduced syllables, including the common -tion ending.
            value = "اِ" if standalone else "ِ"
        elif phone == "IH" and after == "NG":
            value = "ای" if standalone else "ی"
        elif phone == "IY" and not after and standalone and previous:
            value = "یی"
        elif phone == "ER" and previous in ("AW", "AY", "EY", "IH"):
            value = "ِر"
        elif phone == "AO" and after == "R":
            value = "اُ" if standalone else "ُ"
        else:
            value = VOWELS[phone][0 if standalone else 1]
        pieces.append(value)
    return "".join(pieces)


def generate(source):
    data = source.read_bytes()
    if hashlib.sha256(data).hexdigest() != SOURCE:
        raise ValueError("Expected the pinned CMUdict dictionary. Check its revision.")
    rows = {}
    for line in data.decode("utf-8").splitlines():
        key, *phones = line.partition("#")[0].split()
        # The unsuffixed entry is CMUdict's first reading. The front end
        # splits hyphenated compounds and handles initialisms separately.
        if not re.fullmatch("[a-z]+(?:'[a-z]+)*", key) or len(key) == 1:
            continue
        if key in rows or not phones:
            raise ValueError(f"Invalid entry for {key}")
        rows[key] = spelling(phones)
    # Little-endian count and n+1 absolute byte offsets, then sorted records.
    # Both apps binary search the bytes without allocating a large hash map.
    payload = bytearray()
    table = bytearray(struct.pack("<I", len(rows)))
    start = 4 * (len(rows) + 2)
    for word, result in sorted(rows.items()):
        if not result or not result[0].isalpha():
            raise ValueError(f"Missing syllable onset for {word}")
        table.extend(struct.pack("<I", start + len(payload)))
        payload.extend((word + "\t" + result).encode())
    table.extend(struct.pack("<I", start + len(payload)))
    license_text = (DATA / "cmudict-LICENSE").read_bytes()
    (DATA / "english-fa.bin").write_bytes(table + payload + b"\n" + license_text)
    print(f"Built {len(rows):,} readings")
    return rows


if __name__ == "__main__":
    generate(Path(sys.argv[1]))
