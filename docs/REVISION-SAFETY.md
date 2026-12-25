# 上屏策略、焦点保护与离线回归

以下说明适用于 `v0.4.7`。请从同一版代码取得 Rust 主程序与 `tools/asr_sidecar.py`、`tools/itn.py`，不要只替换单侧。

## 上屏策略（`v0.4.7`）

### 默认模式：HUD 实时流式修订 → 松手一次直投（`stream = false`）

- 按住热键说话时，流式识别、改口与临时标点变化全部在置顶悬浮 HUD 中实时呈现，同时背景的流光光晕（`halo`）/ 声波（`orb`）/ 白环（`ring`）动画持续运行，不向目标窗口发送任何退格或半成品文字。
- 松手并完成尾音识别后，若焦点仍在按下热键时的原窗口且期间未检测到用户的物理按键或鼠标点击，直接通过目标窗口对应通道（`SendInput` 或 `PostMessage(WM_CHAR)`）一次性投递整句终稿。
- **不再使用跨进程 UI Automation（UIA）核验光标或正文**：彻底避免微信、终端、浏览器、Electron 等不暴露 UIA 光标的软件被误判拒写，以及跨进程 UIA COM/ALPC 等待拖死听写线程导致快捷键无响应的问题。
- 前导空格探测（`caretctx`）仅对标准 Edit / RichEdit 控件发送带 `30ms` 超时（`SMTO_ABORTIFHUNG`）的窗口消息，单次超时即退回「未知」。左侧已有空白或行首不补；未知时尊重前置开关。按句绑定同一控件，不通过 UIA 猜测其他输入框。相邻分段按绑定句柄和物理输入代数去重，绝不把上个窗口的空格沿用到另一窗口。
- 过滤控制字符（禁止注入回车、换行、Tab、行分隔符）及超长异常文本（上限 8192 UTF-16 码元），绝不代按发送键。

### 焦点保护、剪贴板与撤回

- 听写期间或松手收尾窗口内，只要检测到焦点离开原窗口或用户手工敲键/点击鼠标，立即放弃写入原窗口，绝不追写到新窗口。
- **正常上屏成功时不覆盖用户系统剪贴板**；仅在失焦、手工打断或投递失败导致未上屏时，自动将本次终稿写入系统剪贴板兜底（带剪贴板代数防竞态检查，不会覆盖等待期间其他程序刚复制的新内容）。
- 无论是否上屏，最近一句终稿均保留在内存中约 120 秒，可随时通过托盘「复制识别稿」手动复制。
- 托盘「撤回上一句」仅在 120 秒内、焦点仍在原窗口且期间无手工按键时按原通道退回本句字符数，不代发全局 `Ctrl+Z`。
- `--stream`（或 `stream = true`）保留为可选模式，供希望直接在目标输入框内逐字改写的用户使用；`--dry-run` 从入口禁止任何写入、撤回与剪贴板修改。

## 实现约束

1. **轮次与帧隔离**：热键按下时捕获真实物理输入代数（`user_epoch`）与目标窗口句柄，侧车为每一帧标记 `turn / segment / seq`，自动丢弃旧句、旧分段、重复与乱序结果；快速重按时给上一句至多 350 ms 收尾窗口，旧内容不会跨窗串写。
2. **不碰跨进程 UIA**：上屏链路严禁依赖 `Win32_UI_Accessibility` / UIA COM；任何写入前探测都必须是非阻塞或严格有界超时的。
3. **悬浮层独立与永久置顶**：实时 HUD 字幕作为独立叠加层与背景动画共享全屏画布（固定尺寸离屏缓存按字重绘，60fps 动画帧仅做小矩形预乘 alpha 叠混）；窗口高度设为 `sh - 1` 规避 Windows `win32k` 全屏降层，并在唤起及更新时以 `SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER` 重申 `HWND_TOPMOST`。
4. **合成右上下文**：默认 X-ASR 160 ms 模型在未显式配置时使用 `tail_pad_ms = 800` ms（其他模型 480 ms），显式设置 `tail_pad_ms = 480` 可恢复旧值。

## 可复查的离线测试

Windows x64，Rust 1.91+，Python 环境需安装 `sherpa-onnx`、`numpy`（离线基准测试另需 `soundfile`、`psutil`）。以下命令不向桌面发送真实按键：

```powershell
cargo build --release --offline -p ouuutput-core -p ouuutput-cli -j4
cargo test --release --offline -p ouuutput-core -p ouuutput-cli -j4 -- --test-threads=1
python -X utf8 tools/itn.py
python -X utf8 tools/_selftest_textfix.py
python -X utf8 tools/test_punct_guard.py
python -X utf8 tools/test_text_contract.py
python -X utf8 tools/test_xasr_hints.py
python -X utf8 tools/repair.py
```

## 真机验收要点

- 安全回归请使用独立窗口站、独立配置目录和本地 WAV 测试样本。`--dry-run` 不应写入；要验证真实上屏需另用不含发送行为的 Edit、RichEdit、WebView2 文本控件。按开关四种组合读取实际内容，不要剪掉首尾空格后再比。
- 正常上屏后比较原剪贴板，托盘手动复制和失败备份则比对识别稿。检查撤回、局部回改、空行、数字、用户打断和连续分段。不能用 HUD 或「已提交」日志代替控件读回。
- 右键托盘主面板直接打开「自定义热词」，保存正确术语（如 Claude）；分别检查取消、去重、删行、非法格式以及并发编辑保护。对比同一份语音在有无提示时的识别原文和终稿，搭配自然语境下的相近词作为反例。合成样本不能代表某位使用者的实际准确率。

- 常用宿主验证（微信、终端、Herdr、Chrome/Edge、VS Code、记事本）：按住热键说话时整屏流光与底部 HUD 字幕同时可见且浮于最顶层；松手后整句一次直投，无多余退格、不覆盖原剪贴板。
- 焦点与打断验证：说话中切窗或敲键后不向新窗口写入，自动复制到剪贴板并弹出恢复提示。
- 连续长句与快速重按：跨句不串写、旧句残余不覆盖新句。
