"""Exercise project sidecar without the host, clipboard, editor, microphone or network."""
from pathlib import Path
import argparse
import base64
import json
import subprocess
import sys
import time

import numpy as np
from bench_mixed_revision import clip, clean, edit_distance, percentile, CHUNK


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("model", type=Path)
    ap.add_argument("punct", type=Path)
    ap.add_argument("samples", type=Path)
    ap.add_argument("result", type=Path)
    ap.add_argument("--pads", type=int, nargs="+", default=[480, 800, 920])
    args = ap.parse_args()
    fixtures = json.loads((args.samples/"index.json").read_text("utf8"))
    script = Path(__file__).with_name("asr_sidecar.py")
    cmd = [sys.executable, "-X", "utf8", "-u", str(script),
           "--model-dir",str(args.model),"--punct-dir",str(args.punct),
           "--beam","--threads","2","--throttle-ms","0"]
    p = subprocess.Popen(cmd, encoding="utf8", stdin=subprocess.PIPE, stdout=subprocess.PIPE)

    def send(**msg):
        p.stdin.write(json.dumps(msg,ensure_ascii=False)+"\n")
        p.stdin.flush()

    def read():
        line = p.stdout.readline()
        if not line:
            raise RuntimeError("sidecar ended")
        obj = json.loads(line)
        assert obj["type"] != "error", obj
        return obj

    def audio(x):
        pcm = np.asarray(np.clip(x*32768, -32768,32767),dtype="<i2").tobytes()
        send(cmd="audio",pcm=base64.b64encode(pcm).decode("ascii"))

    def trial(idx, item, pad):
        send(cmd="reset",turn=idx)
        assert read()["type"]=="reset"
        x,_ = clip(args.samples.resolve(),item["file"])
        x = np.concatenate([x,np.zeros(4096,np.float32)])
        for i in range(0,len(x),CHUNK):
            audio(x[i:i+CHUNK])
        # In-band FIFO fence: all audio/partials ahead of this have been consumed.
        send(cmd="set",key="ctx_bias",value=False)
        responses = []
        while True:
            obj=read()
            if obj["type"]=="set_ack":
                break
            responses.append(obj)
        before = responses[-1]["text"] if responses else ""
        t0=time.perf_counter()
        send(cmd="pad",ms=pad,rms=0.0005)
        send(cmd="finish")
        while True:
            obj=read()
            if obj["type"]=="padded":
                continue
            responses.append(obj)
            if obj["type"]=="final":
                break
        elapsed=(time.perf_counter()-t0)*1000
        assert obj["reason"]=="finish" and all(r["turn"]==idx and r["segment"]==0 and
            r["seq"]==i+1 for i,r in enumerate(responses))
        text=[r["text"] for r in responses]
        rewrite_count=sum(not b.startswith(a) for a,b in zip(text,text[1:]))
        ref=clean(item["ref"])
        return {**item,"turn":idx,"pad":pad,"flush_ms":round(elapsed,2),
                "mixed":any(c.isascii() and c.isalpha() for c in ref),
                "refn":len(ref),"edits":edit_distance(ref, clean(obj["raw"])),
                "tail_changed":before!=obj["text"],"revisions":rewrite_count,
                "before":before,"raw":obj["raw"],"final":obj["text"],"text_flow":text}

    output={}
    try:
        ready=read()
        assert ready["type"]=="ready" and ready["revision_protocol"]==2 and ready["punct"]
        turn=0
        for pad in args.pads:
            rows=[]
            for f in fixtures:
                turn+=1
                rows.append(trial(turn,f,pad))
            mixed=[r for r in rows if r["mixed"]]
            summary={
                "pad":pad, "n":len(rows), "mixed":len(mixed),
                "raw_cer":round(100*sum(r["edits"] for r in mixed)/sum(r["refn"] for r in mixed),2),
                "raw_exact":sum(r["edits"]==0 for r in mixed),
                "flush_p50":percentile([r["flush_ms"] for r in rows]),
                "flush_p95":percentile([r["flush_ms"] for r in rows],95),
                "tail_changed":sum(r["tail_changed"] for r in rows),
                "revisions":sum(r["revisions"] for r in rows),
            }
            print(summary, flush=True)
            output[pad]=dict(summary=summary,trials=rows)
            args.result.write_text(json.dumps(output,ensure_ascii=False,indent=2),"utf8")
        # PCMs arriving after an endpoint must belong to the next segment.
        send(cmd="reset",turn=turn+1)
        assert read()["type"]=="reset"
        send(cmd="set",key="silence_sec",value="0.2")
        assert read()["type"]=="set_ack"
        audio(np.zeros(4096,dtype=np.float32))
        endpoint=read()
        assert endpoint["type"]=="final" and endpoint["reason"]=="endpoint" and endpoint["segment"]==0
        send(cmd="finish")
        final=read()
        assert final["type"]=="final" and final["reason"]=="finish" and final["segment"]==1
        assert final["seq"]>endpoint["seq"]
        print("endpoint/finish isolation OK",flush=True)
    finally:
        if p.poll() is None:
            send(cmd="quit")
            p.wait(timeout=8)


if __name__=="__main__":
    main()
