"""Train the contextual Persian G2P component from the pinned public split."""
import argparse
import collections
import csv
import hashlib
import json
from pathlib import Path
import re
import urllib.request

HERE = Path(__file__).resolve().parent
PHONES = str.maketrans("/a@$c", "aA?SC")
TOKENS = re.compile("[آابپتثجچحخدذرزژسشصضطظعغفقکگلمنوهیئ‌]+")
FOLD = str.maketrans("يك", "یک")


def samples(path):
    with path.open(encoding="utf-8-sig", newline="") as f:
        for row in csv.DictReader(f):
            label = row["Mapped Homograph Phoneme"].translate(PHONES)
            if not re.fullmatch("[a-zA-Z?;]+", label):
                continue
            word = row["Homograph Grapheme"].translate(FOLD)
            tokens = TOKENS.findall(row["Grapheme"].translate(FOLD))
            if tokens.count(word) == 1:
                yield word, label, tuple(tokens)


def features(tokens, i, radius):
    for j in range(max(0, i-radius), min(len(tokens), i+radius+1)):
        if j == i:
            continue
        yield "*" + tokens[j]
        if abs(i-j) == 1:
            yield ("<" if j < i else ">") + tokens[j]
    # Adjacent pairs distinguish phrases even when either word alone
    # is ambiguous. Keep these keys in sync with both inference clients.
    if i >= 2:
        yield "[" + tokens[i-2] + " " + tokens[i-1]
    if i+2 < len(tokens):
        yield "]" + tokens[i+1] + " " + tokens[i+2]
    if 0 < i < len(tokens)-1:
        yield "=" + tokens[i-1] + " " + tokens[i+1]
    if i == 0:
        yield "^"
    if i + 1 == len(tokens):
        yield "$"


def build(rows, config):
    import numpy as np
    from sklearn.feature_extraction import DictVectorizer
    from sklearn.linear_model import LogisticRegression
    from threadpoolctl import threadpool_limits

    grouped = collections.defaultdict(list)
    counts = collections.defaultdict(collections.Counter)
    for word, label, tokens, weight in rows:
        counts[word][label] += weight
        grouped[word].append((tokens, label, weight))

    model, majorities = {}, {}
    with threadpool_limits(limits=1):
        for word, examples in grouped.items():
            labels = sorted(k for k, n in counts[word].items() if n >= config["min_examples"])
            if len(labels) < 2:
                continue
            majorities[word] = max(labels, key=counts[word].get)
            X, y, weights = [], [], []
            freq = collections.Counter()
            for tokens, label, weight in examples:
                if label not in labels:
                    continue
                keys = set(features(tokens, tokens.index(word), config["radius"]))
                freq.update(keys)
                X.append(keys)
                y.append(labels.index(label))
                weights.append(weight)

            def scale(key):
                return config["bag_weight"] if key.startswith("*") else 1.0

            vectorizer = DictVectorizer(dtype=np.float64)
            matrix = vectorizer.fit_transform(
                {k: scale(k) for k in keys if freq[k] >= config["min_feature_count"]}
                for keys in X
            )
            fit = LogisticRegression(alpha=config["alpha"], solver="lbfgs",
                                     max_iter=config["max_iterations"], tol=config["tolerance"])
            fit.fit(matrix, np.asarray(y), sample_weight=weights)
            coef, prior = fit.coef_, fit.intercept_
            # Binary fits have just one logit. Symmetric scores preserve the margin.
            if len(labels) == 2:
                coef = np.vstack([-coef, coef]) * .5
                prior = np.r_[-prior, prior] * .5
            # Fold feature scaling into weights so runtime scoring stays additive.
            votes = {}
            for key, index in vectorizer.vocabulary_.items():
                scores = coef[:, index] * scale(key)
                scores = np.round(scores - scores.min(), 3)
                if scores.max() > config["weight_floor"]:
                    votes[key] = scores.tolist()
            model[word] = dict(labels=labels, prior=prior.round(4).tolist(), features=votes)
    return model, majorities


def evaluate(model, majorities, test, config):
    total = right = selected = hits = baseline = 0
    for word, label, tokens in test:
        if word not in model:
            continue
        entry = model[word]
        scores = entry["prior"].copy()
        labels = entry["labels"]
        baseline += majorities[word] == label
        for f in sorted(set(features(tokens, tokens.index(word), config["radius"]))):
            if f in entry["features"]:
                scores = [a+b for a, b in zip(scores, entry["features"][f], strict=True)]
        first, second = sorted(scores, reverse=True)[:2]
        ok = labels[scores.index(first)] == label
        total += 1
        right += ok
        if first-second >= config["min_margin"]:
            selected += 1
            hits += ok
    return dict(test=total, correct=right, majority_correct=baseline,
                confident=selected, confident_correct=hits)


def corrections(path):
    import tomllib
    """Keep exact phrases in the runtime lexicon, learn from their individual words."""
    for index, rule in enumerate(tomllib.loads(path.read_text()).get("entry", []), 1):
        words, phones = rule["written"].split(), rule["phones"].split()
        sentence = rule.get("example") or rule["written"]
        tokens = TOKENS.findall(sentence.translate(FOLD))
        if len(words) != len(phones) or not any(
                tokens[i:i+len(words)] == words for i in range(len(tokens))):
            raise ValueError(f"Correction {index} must occur in the example and align with its phones")
        for word, label in zip(words, phones, strict=True):
            if tokens.count(word) != 1:
                raise ValueError(f"Correction {index} needs a unique target in its example")
            if label.endswith("1"):
                label = label.removesuffix("ye1").removesuffix("e1")
            yield word, label, sentence


def train(args):
    cfg = json.loads(args.config.read_text())
    args.data.mkdir(parents=True, exist_ok=True)
    for key, sha in cfg["sha256"].items():
        path = args.data / (key+".csv")
        if not path.exists():
            url = ("https://huggingface.co/datasets/MahtaFetrat/HomoRich-G2P-Persian/resolve/"
                   + cfg["revision"] + "/recommended_split/" + key + "_set.csv")
            urllib.request.urlretrieve(url, path)
        if hashlib.sha256(path.read_bytes()).hexdigest() != sha:
            raise ValueError("Incorrect checksum: " + key)
    test = list(dict.fromkeys(samples(args.data / "test.csv")))
    held_out = {tokens for _, _, tokens in test}
    seen = held_out.copy()
    examples = list(csv.reader((HERE / "examples.tsv").read_text().splitlines(), delimiter="\t"))
    if args.corrections:
        examples.extend(corrections(args.corrections))
    def rows():
        for word, label, tokens in samples(args.data / "train.csv"):
            if tokens not in seen:
                seen.add(tokens)
                yield word, label, tokens, 1
        for word, label, sentence in examples:
            tokens = tuple(TOKENS.findall(sentence.translate(FOLD)))
            if tokens.count(word) != 1 or not re.fullmatch("[a-zA-Z?;]+", label):
                raise ValueError("An example needs one target and a valid reading")
            if tokens in held_out:
                raise ValueError("A custom example is in the test split. Use a new sentence.")
            yield word, label, tokens, cfg["example_weight"]
    count = len(seen)
    model, majorities = build(rows(), cfg)
    result = evaluate(model, majorities, test, cfg)
    if not result["confident"] or result["correct"] <= result["majority_correct"]:
        raise ValueError("Training did not beat the majority baseline")
    result.update(training_sentences=len(seen)-count, words=len(model), test_candidates=len(test))
    print(json.dumps(result))
    artifact = dict(version=cfg["version"], radius=cfg["radius"], min_margin=cfg["min_margin"],
                    metrics=result, words=model)
    args.output.write_text(json.dumps(artifact, ensure_ascii=False, sort_keys=True,
                                      separators=(",", ":"))+"\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--data", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--config", type=Path, default=HERE / "config.json")
    parser.add_argument("--corrections", type=Path, help="private local training only")
    train(parser.parse_args())
