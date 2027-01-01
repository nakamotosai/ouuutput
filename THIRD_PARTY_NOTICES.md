# 第三方组件与模型许可

`ouuutput` 本体以 MIT 许可发布（见 [`LICENSE`](LICENSE)）。本文列出运行期依赖的第三方组件
与可配合使用的模型，以及各自的许可状态。

> Git 源码树不包含权重和 Python 二进制。GitHub Release v0.4.14 的 Windows x64
> 便携包包含 Python 3.12.10、NumPy 2.5.4、sherpa-onnx 1.13.4、ONNX Runtime 1.27.0
> 及下列两个默认中英模型（另随附可选脚本 `semantic_rewrite.py` / `pinyin_fuzzy.py` / `auto_learn.py`）。权重、依赖及工具不适用本体的 MIT 许可。
> 包内保留 Python、NumPy、sherpa-onnx 随附的原始许可，另见 `licenses/`。

## 1. 运行时依赖（Rust）

版本取自 `Cargo.lock`，许可取自各 crate 的 `Cargo.toml`。

| Crate | 版本 | 许可 | 用途 |
|---|---|---|---|
| [`anyhow`](https://crates.io/crates/anyhow) | 1.0.104 | MIT OR Apache-2.0 | 错误上下文 |
| [`base64`](https://crates.io/crates/base64) | 0.22.1 | MIT OR Apache-2.0 | sidecar 协议里传音频帧 |
| [`cpal`](https://crates.io/crates/cpal) | 0.15.3 | Apache-2.0 | WASAPI 采集 |
| [`serde_json`](https://crates.io/crates/serde_json) | 1.0.154 | MIT OR Apache-2.0 | 与 sidecar 的 JSON over stdio |
| [`windows`](https://crates.io/crates/windows) | 0.54.0 | MIT OR Apache-2.0 | Win32 / Direct2D / DirectWrite 绑定 |

除 dasp_sample 按 Apache-2.0 使用外，双许可依赖选择 MIT。其他 Rust 传递依赖详见便携包 `licenses/Rust-components.txt`。

## 2. 运行时依赖（Python，ASR sidecar）

| 包 | 版本（实测） | 许可 | 用途 |
|---|---|---|---|
| [`sherpa-onnx`](https://pypi.org/project/sherpa-onnx/) | 1.13.x | Apache-2.0 | 流式识别 + 标点推理 |
| [`numpy`](https://pypi.org/project/numpy/) | 2.x | BSD-3-Clause | 音频帧与特征数组 |

`sherpa-onnx` 的推理后端为 [onnxruntime](https://github.com/microsoft/onnxruntime)（MIT），
随其 wheel 一起分发。

## 3. 语音引擎

| 组件 | 上游 | 许可 |
|---|---|---|
| sherpa-onnx | <https://github.com/k2-fsa/sherpa-onnx> | Apache-2.0 |

## 4. 模型

下表是 `models/` 里可能出现、以及文档中提到的模型。**许可状态以上游发布页为准**；
标「待确认」的模型，在确认前不建议随任何安装包分发。目录结构与本机放置要求见
[`models/README.md`](models/README.md)。

| 模型目录 | 上游 | 许可状态 |
|---|---|---|
| `sherpa-onnx-streaming-zipformer-bilingual-zh-en-2023-02-20` | k2-fsa/sherpa-onnx releases（`asr-models`） | Apache-2.0 |
| `sherpa-onnx-streaming-zipformer-zh-14M-2023-02-23` | k2-fsa/sherpa-onnx releases（`asr-models`） | Apache-2.0 |
| `sherpa-onnx-nemotron-3.5-asr-streaming-0.6b-80ms-int8-2026-06-11` | NVIDIA 模型卡 / 经 sherpa-onnx 转换发布 | 见 Hugging Face 上 NVIDIA 模型卡（含使用条款），以模型卡为准 |
| `sherpa-onnx-x-asr-160ms/480ms/960ms-...-2026-06-05` | <https://github.com/Gilgamesh-J/X-ASR>（经 sherpa-onnx 转换发布） | [Apache-2.0](https://huggingface.co/GilgameshWind/X-ASR-zh-en) |
| `sherpa-onnx-punct-ct-transformer-zh-en-vocab272727-2024-04-12-int8` | 上游 modelscope / FunASR，经 sherpa-onnx 转换为 onnx | [CT-Punc 模型卡](https://huggingface.co/funasr/ct-punc) 标注 Apache-2.0，亦附通用模型协议，见下 |
| `sherpa-onnx-streaming-zipformer-zh-int8-2025-06-30` | k2-fsa/sherpa-onnx releases（`asr-models`） | **许可待确认** |
| 可选：`tinyasr`（轻量中英混说模型） | 用户本机可选安装（不随公开便携包分发） | 以对应上游仓库模型卡为准（**未随包分发**） |
| 可选：`chinese-text-correction-1.5b.Q4_K_M.gguf` | 用户本机可选放置于 `models/rewrite/`（不随公开便携包分发） | 以对应上游模型卡为准（**未随包分发**） |
| 可选：`llama-server.exe`（llama.cpp 推理服务） | 用户本机安装或经环境变量 `OUUUTPUT_LLAMA_SERVER` 指定（不随公开便携包分发） | [llama.cpp](https://github.com/ggml-org/llama.cpp)（MIT，以发布页为准） |

### 随便携包提供的模型与来源

- Jun Guo / [Gilgamesh-J，X-ASR-zh-en](https://github.com/Gilgamesh-J/X-ASR)：
  `sherpa-onnx-x-asr-160ms-streaming-zipformer-transducer-zh-en-int8-2026-06-05`。
  [作者模型卡](https://huggingface.co/GilgameshWind/X-ASR-zh-en) 明示模型按 Apache-2.0 发布。
- Alibaba Group 阿里巴巴集团 / FunASR：[iic/punc_ct-transformer_zh-cn-common-vocab272727-pytorch](https://modelscope.cn/models/iic/punc_ct-transformer_zh-cn-common-vocab272727-pytorch/summary)，
  `sherpa-onnx-punct-ct-transformer-zh-en-vocab272727-2024-04-12-int8`。
  [FunASR CT-Punc](https://huggingface.co/funasr/ct-punc)；[FunASR 模型开源协议 1.1](https://github.com/modelscope/FunASR/blob/main/MODEL_LICENSE) 另附于 `licenses/FunASR-MODEL_LICENSE.txt`，请保留作者、来源及模型名称。
- 两者均使用 [k2-fsa / sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx/releases) 发布的 ONNX 量化版本，本项目不再修改权重。Apache-2.0 全文见 `licenses/Apache-2.0.txt`。其他可选模型未随包提供。

## 5. 参考

- MIT 全文：[`LICENSE`](LICENSE)
- Apache-2.0：<https://www.apache.org/licenses/LICENSE-2.0>
- BSD-3-Clause：<https://opensource.org/license/bsd-3-clause>

发现许可标注有误或有遗漏，请开 issue 或在 PR 中直接修正本文件。
