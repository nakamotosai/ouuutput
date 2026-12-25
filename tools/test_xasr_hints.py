"""Native hint regression: score the bundled model's own public 2.wav.
No microphone, personal dictionary, session logs or user audio are used.
Run from a source checkout with the model fetched and the bundled Python.
"""
import argparse
from pathlib import Path
import sys
import wave

import numpy as np
import sherpa_onnx


def main():
    root = Path(__file__).resolve().parents[1]
    parser = argparse.ArgumentParser()
    parser.add_argument("--package", type=Path, default=root)
    opts = parser.parse_args()
    sys.path.insert(0, str(opts.package / "tools"))
    import xasr_vocab
    from asr_sidecar import pick, _native_projections

    model = next((opts.package / "models").glob("sherpa-onnx-x-asr-160ms-*2026-06-05"))
    fixture = root / "models" / model.name / "test_wavs" / "2.wav"
    with wave.open(str(fixture), "rb") as source:
        assert (source.getframerate(), source.getnchannels(), source.getsampwidth()) == (16000, 1, 2)
        samples = np.frombuffer(source.readframes(source.getnframes()), dtype="<i2")
        signal = np.pad(samples.astype(np.float32) / 32768, (0, 16000))
    assert xasr_vocab.marked_han(model)
    with xasr_vocab.vocab_for(model) as (unit, vocab):
        rec = sherpa_onnx.OnlineRecognizer.from_transducer(
            tokens=str(model / "tokens.txt"), encoder=pick(model, "encoder"),
            decoder=pick(model, "decoder"), joiner=pick(model, "joiner"),
            num_threads=2, decoding_method="modified_beam_search",
            modeling_unit=unit, bpe_vocab=vocab, hotwords_score=xasr_vocab.HINT_SCORE,
            enable_endpoint_detection=False,
        )
    techs=["AGENTS.md","C++","C#",".NET","GPT-4o","foo_bar","node.js","OpenAI API"]
    expected=[p for word in techs for p in _native_projections(word)]
    filt=xasr_vocab.phrase_filter(model)
    # A zh/en tokenizer has no kana pieces; an unsupported phrase must not
    # disable otherwise valid technical hints.
    filtered=filt("/".join(expected+["テスト","日本語","不认识"]))
    assert set(filtered.split("/"))==set(expected+["不认识"]), filtered
    tech_stream=rec.create_stream(hotwords=xasr_vocab.encode(filtered))
    tech_stream.accept_waveform(16000,signal)
    tech_stream.input_finished()
    while rec.is_ready(tech_stream):
        rec.decode_stream(tech_stream)
    actual=rec.get_result_all(tech_stream)
    assert "不认识" in actual.text and "AGENTS" not in actual.text.upper(), actual.text
    native_scores=dict(zip(actual.tokens,actual.context_scores))
    assert all(native_scores.get(" "+c,0)>0 for c in "不认识"),native_scores
    print("PASS actual native BPE accepts all technical projections, skips unsupported Japanese pieces, preserves fixture hint score.")
    # One phrase in the fixture, one absent. Native errors may be silent,
    # so a ready signal or an empty stderr is not sufficient evidence.
    for hints in ["不认识/机器学习/CLAUDE", None]:
        stream = rec.create_stream(hotwords=xasr_vocab.encode(hints))
        stream.accept_waveform(16000, signal)
        stream.input_finished()
        while rec.is_ready(stream):
            rec.decode_stream(stream)
        result = rec.get_result_all(stream)
        assert "不认识" in result.text, result.text
        assert "CLAUDE" not in result.text.upper(), "absent name was inserted"
        if hints:
            scores = dict(zip(result.tokens, result.context_scores))
            assert all(scores.get(" " + token, 0) > 0 for token in "不认识"), scores
        else:
            assert not any(result.context_scores), result.context_scores
    print("PASS: native per-token scores with hints, no residual bias after removal.")


if __name__ == "__main__":
    main()
