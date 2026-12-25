"""Hotword support for the bundled X-ASR transducer.

tokens.txt contains IDs. sherpa's BPE encoder expects SentencePiece scores
instead. The upstream zip contains bpe.model but omits the text vocabulary.
Only export a matching piece table; never guess scores or modify model files.
"""
from contextlib import contextmanager
import io
import math
from pathlib import Path
import re
import struct
import tempfile

# Soft per-token preference, not a replacement. A stronger value can push a
# genuine near-homophone out of the beam even when the context is correct.
HINT_SCORE = 0.4


def _size(stream):
    # Length-delimited fields in sentencepiece_model.proto. Bound each read
    # even when a third-party model has been substituted.
    n = 0
    for shift in range(0, 21, 7):
        byte = stream.read(1)
        if not byte:
            break
        n |= (byte[0] & 127) << shift
        if byte[0] < 128 and n <= 65536:
            return n
    raise ValueError("invalid SentencePiece field length")


def export(model_dir, destination):
    """Read ModelProto.pieces (field 1) in ID order, verifying every token.

    The packaged model stores each piece's text (field 1) then float32 score
    (field 2). Fail closed on other layouts; normal ASR can run without hints.
    """
    root = Path(model_dir)
    rows = []
    with (root / "bpe.model").open("rb") as model, (root / "tokens.txt").open(encoding="utf8") as tokens:
        for i, line in enumerate(tokens):
            if i >= 100000 or model.read(1) != b"\x0a":
                raise ValueError("invalid piece sequence")
            piece = io.BytesIO(model.read(_size(model)))
            if piece.read(1) != b"\x0a":
                raise ValueError("missing piece")
            word = piece.read(_size(piece)).decode("utf8")
            if line.split() != [word, str(i)] or piece.read(1) != b"\x15":
                raise ValueError("model and tokens do not match")
            score, = struct.unpack("<f", piece.read(4))
            if not math.isfinite(score):
                raise ValueError("nonfinite piece score")
            rows.append(f"{word}\t{score:.9g}\n")
        if not rows or model.read(1) == b"\x0a":
            raise ValueError("incomplete token list")
    Path(destination).write_text("".join(rows), encoding="utf8", newline="\n")
    return len(rows)


def marked_han(model_dir):
    """X-ASR prefixes every Han character with its own word boundary."""
    path = Path(model_dir) / "tokens.txt"
    with path.open(encoding="utf8") as source:
        return sum(bool(re.match(r"^▁[\u4e00-\u9fff]\s", line)) for line in source) >= 256


def encode(phrases):
    """Separate Chinese word pieces *within* each slash-delimited phrase."""
    if not phrases:
        return None
    words = []
    for phrase in phrases.split("/"):
        pieces = " ".join(re.sub(r"([\u4e00-\u9fff])", r" \1 ", phrase).split())
        if pieces:
            words.append(pieces)
    return "/".join(words) or None


def phrase_filter(model_dir):
    """Keep only phrases whose actual BPE pieces can cover every token.
    Reject an unsupported phrase independently instead of poisoning the entire
    native hotword list. No guessed token IDs, no model writes.
    """
    from functools import lru_cache
    try:
        pieces = {line.split()[0] for line in (Path(model_dir)/"tokens.txt").read_text(encoding="utf8").splitlines() if line.strip()}
    except (OSError,UnicodeError):
        return lambda _hints:None
    @lru_cache(maxsize=8192)
    def covered(word):
        word="▁"+word
        reachable=[False]*(len(word)+1)
        reachable[0]=True
        for i in range(len(word)):
            if reachable[i]:
                for j in range(i+1,len(word)+1):
                    if word[i:j] in pieces:
                        reachable[j]=True
        return reachable[-1]
    def filter_phrases(hints):
        if not hints:
            return None
        result=[]
        for phrase in hints.split("/"):
            encoded=encode(phrase)
            if encoded and all(covered(word) for word in encoded.split()):
                result.append(phrase)
        return "/".join(dict.fromkeys(result)) or None
    return filter_phrases

@contextmanager
def vocab_for(model_dir):
    """The native recognizer only needs the score table during construction."""
    md = Path(model_dir)
    vocab = md / "bpe.vocab"
    if vocab.is_file():
        yield "bpe", str(vocab)
    elif (md / "bpe.model").is_file():
        # Source builds: this temporary file contains only public model pieces.
        # Portable builds already have a verified bpe.vocab.
        with tempfile.TemporaryDirectory(prefix="ouuutput-bpe-") as tmp:
            path = Path(tmp) / "bpe.vocab"
            try:
                export(md, path)
            except (OSError, ValueError, struct.error):
                # Preserve third-party legacy model behavior where possible.
                yield "bpe", str(md / "tokens.txt")
            else:
                yield "bpe", str(path)
    else:
        yield "cjkchar", ""


if __name__ == "__main__":
    import sys
    directory = Path(sys.argv[1])
    if (directory / "bpe.model").is_file() and not (directory / "bpe.vocab").is_file():
        print("BPE vocabulary:", export(directory, directory / "bpe.vocab"), "pieces")
