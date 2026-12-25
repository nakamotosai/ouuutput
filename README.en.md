# ouuutput — low-latency, fully local voice input for Windows

`ouuutput` turns speech into text at the caret of whatever window you are typing in.
> [Windows x64 v0.4.13](https://github.com/nakamotosai/ouuutput/releases/tag/v0.4.13): standard technical numeric/letter tokens (3D, 1080p, 4K, MP4, 3.5GB) are recognized in both directions and standardized; explicitly entered correct terms remain literal outputs; registered compounds inherit existing separator-delimited component aliases, without repeatedly typing the same mistakes. Conflicting target casing or spacing requires an explicit edit. Multiple aliases and protected phrases remain editable. Live revisions render inside the always-on-top floating HUD alongside the ambient Halo/Orb/Ring animation, then deliver the final sentence in one shot without cross-process UIA gating. Ship the CLI and the Python sidecar together. See [delivery behavior and tests](docs/REVISION-SAFETY.md).

Hold a hotkey, speak, release — words appear as you talk, with automatic punctuation
and digit normalization. Speech recognition and punctuation run entirely on your CPU;
**nothing is sent over the network at runtime**.

- Platform: Windows 10 / 11 **x64** only
- License: **MIT**
- Stack: Rust (hotkey hook, audio capture, streaming injection, overlay, tray) +
  Python sidecar (sherpa-onnx streaming ASR + CT-Transformer punctuation)

## Why local

Voice input is the most intimate text stream you produce: messages, notes, code comments,
credentials read aloud. A local pipeline means no audio ever leaves the machine, no account,
no quota, no per-word cost, and no dependency on a vendor's endpoint staying up.
The trade-off is explicit: source builds download weights separately (the portable ZIP includes them), and first-token latency
(~0.8 s) is bounded by model chunk size — currently the smallest Chinese streaming chunk in
sherpa-onnx is 160 ms.

## Requirements

| Item | Requirement |
|---|---|
| OS | Windows 10 / 11 x64 |
| Rust | 1.91+ (MSVC, or `x86_64-pc-windows-gnu` with w64devkit) |
| Python | 3.11+, **64-bit**; `pip install -r requirements.txt` (`requirements-dev.txt` adds `soundfile` for offline bench scripts only) |
| Models | Not in the source tree: `powershell -File scripts/fetch_models.ps1` (`-Variant 160ms\|480ms\|960ms\|nemotron\|bilingual\|zh14m\|all`) |

## Build & run

```powershell
git clone <repo-url> ouuutput
cd ouuutput
pip install -r requirements.txt
powershell -ExecutionPolicy Bypass -File scripts/fetch_models.ps1
build.bat build --release
start.bat
```

Double-click `ouuutput.exe` (portable package) or `start.bat`: the console hides itself and a
tray icon becomes the only visible sign that it is running. Exit via **right-click tray → Exit**.
Put the caret in a window that accepts typing (Notepad, browser, WeChat, VS Code), hold
**right Ctrl**, speak, release. Run `run.bat` or `ouuutput run` from a terminal to keep the debug console.

Copy `ouuutput.conf.example` to `ouuutput.conf` (and optionally `hotwords.example.txt` to
`hotwords.txt`); both are optional, defaults work without them.

## Key features

- **Streaming Chinese/English transcription**: live revision in the floating HUD (concurrent with Halo/Orb/Ring animations) and one-shot direct delivery on release, or optional `--stream` incremental typing
- **Automatic punctuation** (，。？！) and conservative Arabic-digit normalization
- **Hotwords** for names/jargon (`hotwords.txt`), plus **context biasing** from recently
  dictated text
- **Silence-based sentence splitting** (RMS energy timing, not semantic VAD): 5 / 10 / 15 / 30 s
  or off, default **15 s**
- **Overlay, 4 mutually exclusive modes**: off / fluid sound-wave orb (3 sizes) / pure-white
  fluid ring (3 sizes, 3 sensitivity presets) / **streaming halo glow (default)** with 8 colors
- **Tray-resident**: switch hotkey (including mouse side buttons X1/X2), punctuation-to-space,
  `A P I` → `API` merging, case fix, leading space, autostart — all applied live
- **Single instance**, autostart, per-session logs, and a `release-keys` rescue command that
  re-sends key-up for stuck modifier keys
- Release-key tail handling so the last word is not swallowed when you let go

## Vocabulary, spacing and privacy

Right-click the tray icon and choose **自定义热词** (Custom hotwords) directly in the main panel. Add terms such as Claude, names or technical vocabulary. Enter the desired term (Claude) once to bias native recognition. Optionally enter mistaken spellings (cloud, clod) in the second field, separated by commas, to correct exact aliases. Existing duplicate hints and corrections are grouped by the desired term. Clearing the optional aliases keeps the hint; deleting the entire row removes both. Use the protected-phrase tab for literal phrases such as cloud storage. Each change saves immediately for the next utterance. Technical symbols . + # - _ and Japanese kana can be stored literally, up to 64 characters per term. The bundled Mandarin/English model only receives vocabulary-compatible spoken projections; unsupported Japanese pieces cannot receive native bias, but explicit corrections can still produce the spelling. An explicitly registered compound can inherit existing component aliases: with cloud → Claude and CLAUDE.md registered, CLOUD.md / CLOUD MD / cloud dot md map to exactly CLAUDE.md, while unregistered domains stay unchanged. The generated matches are not saved as new targets. One mistake cannot map to multiple target words. Keep `personal-words.txt` private. This does not train the model, inspect historical logs or observe corrections made in other apps.

Leading and trailing spaces are independent. In standard Edit/RichEdit controls a known line start or existing separator suppresses the prefix; other controls honor the switch even if the caret cannot be queried. Successful delivery leaves the clipboard unchanged. Fallback and manual copies contain the transcription, without added outer spaces.

Audio retention is off unless explicitly enabled with `OUUUTPUT_CORPUS=on`. Existing files are left alone. Text logs still contain partials, raw output and finals. Run `run.bat run --no-log` to disable session logs and audio retention; use `--no-ctx-bias` to disable temporary context hints as well.

## Command line

```
ouuutput devices | record | probe | replay | render | config | overlay-demo
        release-keys | run | selftest inject
```

Double-click `ouuutput.exe` (or run `ouuutput` with no arguments) to start immediately; `ouuutput --help` lists every switch
(`--hotkey`, `--toggle`, `--model-dir`, `--punct-mode`, `--ctx-bias`, `--merge-terms`,
`--fix-case`, `--rule1`/`--rule2`/`--rule3`, `--throttle-ms`, `--tail-ms`,
`--tail-quiet-ms`, `--tail-max-ms`, `--tail-pad-ms`, `--tail-rms`, `--overlay-mode`,
`--orb-size`, `--ring-size`, `--ring-sens`, `--log-dir`, `--show-console`, ...).

Note: `--no-stream` is the default in `run` mode — live partials revise in the floating HUD with zero target-window backspaces, and the final sentence is delivered in one shot on key release. Pass `--stream` if you prefer character-by-character editing directly inside the target window.

## Models

Default is a 160 ms-chunk streaming zipformer transducer (Chinese + English, int8).
`scripts/fetch_models.ps1` downloads it plus the punctuation model and verifies sizes;
other variants are selectable with `-Variant`. `ouuutput` never downloads models at runtime,
and the Git tree contains no weights. The Windows portable release bundles the default ASR and punctuation models.

- Model selection, measurements and per-model trade-offs: [`docs/model-selection.md`](docs/model-selection.md)
- Upstream URLs, sizes and license status: [`models/README.md`](models/README.md),
  [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)

## Known limitations

- **Chinese and English (zh-en) only** with the bundled model; other languages (such as Japanese) are not supported.
- Windows only; x64 only.
- Some windows reject injection: elevated (UIPI) apps, some games, some terminals.
- ~200–560 ms between releasing the key and the final sentence settling (tail padding).
- Punctuation during streaming is deliberately conservative; sentence-final marks land on finalize.
- Streaming chunk size (≥160 ms for Chinese) sets a floor on first-token latency.
- Rare repetition loops are a model behavior and cannot be tuned away entirely.

Troubleshooting (first run, Python deps, missing models, UIPI windows, stuck keys,
console residue): [`docs/TROUBLESHOOTING.md`](docs/TROUBLESHOOTING.md).

## Privacy

ASR and punctuation run offline. Logs (`logs/`) and `.ctx_hotwords.txt` contain your input
text and stay local; both are git-ignored, as are `personal-words.txt`, `ouuutput.conf`, `hotwords.txt`, and `models/`.
No telemetry, no accounts.

## License

MIT — see `LICENSE`. Third-party components and model licenses: `THIRD_PARTY_NOTICES.md`.
