"""Benchmark 16 kHz artificial WAVs from make_mixed_fixtures.ps1. No live input.
One model per process for comparable peak working sets. Optional --pace replays
at audio speed, otherwise the PARTIAL clocks count consumed audio, not wall time.
"""
import argparse
import json
import os
from pathlib import Path
import re
import time
import unicodedata
import wave

import numpy as np
import psutil
import sherpa_onnx

RATE = 16000
CHUNK = 512


def clean(text):
    return "".join(c for c in unicodedata.normalize("NFKC", text).casefold()
                   if c.isalnum())


def edit_distance(a, b):
    row = list(range(len(b) + 1))
    for i, x in enumerate(a):
        new = [i + 1]
        for j, y in enumerate(b):
            new.append(min(row[j] + (x != y), row[j + 1] + 1, new[-1] + 1))
        row = new
    return row[-1]


def percentile(values, p=50):
    return round(float(np.percentile(values, p)), 2) if values else None


def clip(root, name):
    target = (root / name).resolve()
    if not target.is_relative_to(root) or target.suffix != ".wav":
        raise ValueError("Only local WAV fixtures allowed")
    with wave.open(str(target), "rb") as f:
        assert (f.getnchannels(), f.getframerate(), f.getsampwidth()) == (1, RATE, 2)
        x = np.frombuffer(f.readframes(f.getnframes()), "<i2").astype(np.float32) / 32768
    # 20ms RMS frames. Keep 80 ms either side to avoid synthetic silence masking final edits.
    energy = np.sqrt((x[:len(x) // 320 * 320].reshape(-1, 320) ** 2).mean(axis=1))
    voiced = np.flatnonzero(energy > energy.max() * .035)
    first = max(0, voiced[0] - 4)
    return x[first*320:(voiced[-1]+5)*320], int((voiced[0]-first) * 20)


def run(rec, item, args):
    x, offset = clip(args.samples, item["file"])
    original = len(x)
    quiet = np.zeros(int(RATE*args.quiet/1000), np.float32)
    rng = np.random.default_rng(20261214)
    noise = rng.normal(0., args.rms, int(RATE*args.pad/1000)).astype(np.float32)
    x = np.concatenate([x, quiet, noise])
    st = rec.create_stream()
    start = time.perf_counter()
    cpu = time.process_time()
    elapsed = 0.
    rows, costs = [], []
    prev = ""
    release = ""
    for i in range(0, len(x), CHUNK):
        audio = x[i:i+CHUNK]
        fed = (i + len(audio)) / RATE
        if args.pace:
            time.sleep(max(0., start + min(fed,original/RATE+args.quiet/1000.) - time.perf_counter()))
        t0 = time.perf_counter()
        st.accept_waveform(RATE, audio)
        while rec.is_ready(st):
            rec.decode_stream(st)
        api = rec.get_result(st).strip()
        dt = time.perf_counter() - t0
        elapsed += dt
        costs.append(dt * 1000)
        if api and api != prev:
            clock = time.perf_counter() - start if args.pace else fed
            rows.append([round(clock*1000 - offset, 1), api])
            prev = api
        if i+len(audio) <= original:
            release = prev
    t0 = time.perf_counter()
    st.input_finished()
    while rec.is_ready(st):
        rec.decode_stream(st)
    final = rec.get_result(st).strip()
    elapsed += time.perf_counter() - t0
    cpu_time = time.process_time() - cpu
    changes = [clean(s) for _, s in rows] + [clean(final)]
    revised = sum(not new.startswith(old) for old, new in zip(changes, changes[1:]))
    if rows:
        intervals = [round(b[0]-a[0], 2) for a,b in zip(rows, rows[1:])]
    else:
        intervals = []
    en = re.findall(r"[a-zA-Z]+", item["ref"].casefold())
    ref, got, pre = clean(item["ref"]), clean(final), clean(release)
    return {**item, "sec": original/RATE, "elapsed": elapsed, "cpu_time": cpu_time,
            "before_release": release, "final": final, "edits": edit_distance(ref, got),
            "nchar": len(ref), "en": len(en), "en_hit": sum(t in got for t in en),
            "first": rows[0][0] if rows else None, "intervals": intervals,
            "revised": revised, "changed": pre != got, "rewrite_tail": not got.startswith(pre),
            "late_edits": edit_distance(pre, got), "p95_step": percentile(costs, 95),
            "partials": rows}


def main():
    p = argparse.ArgumentParser()
    p.add_argument("model_dir", type=Path)
    p.add_argument("samples", type=Path)
    p.add_argument("output", type=Path)
    p.add_argument("--threads", type=int, default=2)
    p.add_argument("--quiet", type=int,default=256)
    p.add_argument("--pad", type=int,default=480)
    p.add_argument("--rms", type=float,default=.0005)
    p.add_argument("--pace", action="store_true")
    p.add_argument("--greedy", action="store_true")
    args = p.parse_args()
    args.samples = args.samples.resolve()
    fixtures = json.loads((args.samples / "index.json").read_text("utf-8-sig"))
    root = args.model_dir
    paths = {k:next(iter(sorted(root.glob(k+"*.int8.onnx")) or sorted(root.glob(k+"*.onnx"))))
             for k in ["encoder", "decoder", "joiner"]}
    paths["tokens"] = root/"tokens.txt"
    config = dict(num_threads=args.threads, sample_rate=RATE, feature_dim=80,
                  decoding_method="greedy_search" if args.greedy else "modified_beam_search",
                  enable_endpoint_detection=False, provider="cpu")
    proc = psutil.Process(os.getpid())
    t0 = time.perf_counter()
    rec = sherpa_onnx.OnlineRecognizer.from_transducer(
        **{k:str(v) for k,v in paths.items()}, **config)
    init = time.perf_counter()-t0
    run(rec, fixtures[0], args)
    data = [run(rec, item, args) for item in fixtures]
    peak = getattr(proc.memory_info(), "peak_wset", None)
    m = [r for r in data if r["en"]]
    def total(k, source=data):
        return sum(r[k] for r in source)
    sec = total("sec")
    first = [r["first"] for r in data if r["first"] is not None]
    intervals = [v for r in data for v in r["intervals"]]
    summary = dict(model=root.name, config=config, version=sherpa_onnx.__version__,
                   mb=round(sum(x.stat().st_size for x in paths.values())/1e6, 2),
                   peak_mb=round(peak/1e6, 1) if peak else None, init=round(init,3),
                   pace=args.pace, quiet=args.quiet, pad=args.pad, rms=args.rms, sec=round(sec,3), n=len(data), mixed=len(m),
                   first_p50=percentile(first), first_p95=percentile(first,95),
                   blank=len(data)-len(first), gap_p50=percentile(intervals),
                   gap_p95=percentile(intervals,95),
                   rtf=round(total("elapsed")/sec, 4), cpu_rtf=round(total("cpu_time")/sec,4),
                   cer=round(total("edits",m)/total("nchar",m)*100,2),
                   exact_mixed=sum(r["edits"]==0 for r in m),
                   en_hit=total("en_hit"), en=total("en"), changed=total("changed"),
                   tail_rewrite=total("rewrite_tail"), late_edits=total("late_edits"),
                   revisions=total("revised"))
    args.output.write_text(json.dumps({"summary":summary,"trials":data},
                                     ensure_ascii=False,indent=2),"utf8")
    print(json.dumps(summary,ensure_ascii=False),flush=True)


if __name__ == "__main__":
    main()
