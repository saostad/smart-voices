"""Assemble one revision of the offline voice data and Android engine."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import zipfile

ROOT = Path(__file__).resolve().parents[1]
DATA = ROOT / "assets/persian"
TRAIN = ROOT / "training/persian"
SHARED = ("src/persian.rs", "src/lang.rs", "src/latin_fa.rs", "src/tiny_ava.rs",
          "src/pocket/*.rs", "assets/ge2pe/*.onnx", "assets/latin_fa.tsv",
          "assets/persian/*", "persian-core/src/*.rs", "persian-core/Cargo.*",
          "persian-core/build.rs", "persian-core/android.sh")


def digest(paths, context=None):
    result = hashlib.sha256()
    for path in sorted(paths):
        result.update(path.relative_to(ROOT).as_posix().encode() + b"\0")
        source = context if path == DATA / "context.json" and context else path
        data = source.read_bytes()
        if path.suffix != ".onnx":
            data = data.replace(b"\r\n", b"\n")
        result.update(hashlib.sha256(data).digest())
    return result.hexdigest()


def revision(context=None):
    return digest((p for pattern in SHARED for p in ROOT.glob(pattern) if p.is_file()), context)


def train(cache, output=None):
    # Only committed public examples enter CI. The private corrections file
    # supported by train.py is deliberately never passed to this job.
    inputs = digest(TRAIN / name for name in ("config.json", "train.py", "examples.tsv"))
    baseline = json.loads((TRAIN / "snapshot.json").read_text())
    current = DATA / "context.json"
    if inputs == baseline["inputs"]:
        if hashlib.sha256(current.read_bytes()).hexdigest() != baseline["context"]:
            raise ValueError("Context model changed without matching training sources")
        return current
    cache.mkdir(parents=True, exist_ok=True)
    generated = cache / (inputs + ".json")
    subprocess.run([sys.executable, str(TRAIN / "train.py"), "--data", str(cache / "data"),
                    "--output", str(generated)], check=True)
    result = json.loads(generated.read_bytes())["metrics"]
    reference = json.loads(current.read_bytes())["metrics"]
    if result["correct"] * reference["test"] < reference["correct"] * result["test"]:
        raise ValueError("Held-out pronunciation accuracy regressed")
    # Each Cargo build owns its output. No edits in the source tree.
    if output is not None:
        output.write_bytes(generated.read_bytes().replace(b"\r\n", b"\n"))
        return output
    return generated


def pack(lib, commit, out):
    if not re.fullmatch("[0-9a-f]{40}", commit):
        raise ValueError("Expected the exact Smart Voices git commit")
    if lib.read_bytes()[:4] != b"\x7fELF":
        raise ValueError("Missing Android library")
    out.mkdir(parents=True, exist_ok=True)
    files = {name: DATA / name for name in ("artists.tsv", "context.json", "marked.tsv",
                                            "phrases.tsv", "speech.json", "models.json")}
    files["libdorna.so"] = lib
    files["context.json"] = train(out / "train")
    engine = revision(files["context.json"])
    if engine.encode() not in lib.read_bytes():
        raise ValueError("Android library and voice data are from different builds")
    bundle = out / "dorna-android-arm64.zip"
    with zipfile.ZipFile(bundle, "w", zipfile.ZIP_DEFLATED) as archive:
        for name, src in files.items():
            archive.write(src, name)
    record = dict(abi=1, core=engine, source=commit,
                  speech=json.loads(files["speech.json"].read_bytes())["version"],
                  sha256=hashlib.sha256(bundle.read_bytes()).hexdigest(),
                  files={n: hashlib.sha256(f.read_bytes()).hexdigest() for n, f in files.items()})
    (out / "dorna.json").write_text(json.dumps(record, sort_keys=True, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="operation", required=True)
    commands.add_parser("revision")
    commands.add_parser("cargo").add_argument("out",type=Path)
    commands.add_parser("train").add_argument("cache", type=Path)
    package = commands.add_parser("pack")
    package.add_argument("lib", type=Path)
    package.add_argument("commit")
    package.add_argument("out", type=Path)
    args = parser.parse_args()
    if args.operation == "cargo":
        context = train(args.out, args.out / "context.json")
        print("cargo:rustc-env=DORNA_CONTEXT_PATH=" + str(context.resolve()))
        print("cargo:rustc-env=DORNA_CORE_ID=" + revision(context))
    elif args.operation == "train":
        print(train(args.cache))
    elif args.operation == "pack":
        pack(args.lib, args.commit, args.out)
    else:
        print(revision())
