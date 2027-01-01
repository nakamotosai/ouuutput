# 上屏策略、焦点保护与离线回归

以下说明适用于 `v0.4.16`。请从同一版代码取得 Rust 主程序与 `tools/` 下全部侧车脚本（含 `asr_sidecar.py`、`semantic_rewrite.py`、`pinyin_fuzzy.py`、`auto_learn.py`、`itn.py`），不要只替换单侧。

## 自定义热词的字面输出契约

- 正确词是输出唯一真相源，原生提示和自动派生的读法只用于匹配。大小写、内部空格、技术符号均不改变；独立目标优先于推断目标，同音歧义不随机选择；保留短语覆盖自动规则。
- 已登记复合词可继承明确配置的分隔符组件别名，至多一轮、每目标有限候选；未登记复合词和域名不继承，不修改个人词库。独立热词定稿在标点插入前匹配，避免多余句点；一般文本仍经过正常排版并最后输出精确词。
- 实测入口：`tools/test_text_contract.py`、`tools/test_semantic_rewrite.py`、`tools/test_post_rewrite_e2e.py`、`tools/test_chromium_post_rewrite.py`、`tools/test_personal_corrections_ipc.py --package dist/ouuutput-0.4.16-win64`、`tools/test_hotword_ui.py --package dist/ouuutput-0.4.16-win64`。

## 技术数字正文契约

- tools/itn.py 只转换有明确技术意义的数字/字母组合（标准分辨率、型号、版本、技术单位或有语境的编号）。新规则仅限明确白名单及边界，不改变普通中文数词和地址；不猜测含义不清的型号或任意同音词。
- 用户显式热词和保护词跨度在 ITN 内暂时屏蔽、在标点前恢复；终稿在格式化后保持用户手填目标字面。通用技术归一用于匹配和排版，不向个人词库写入推断。纯技术标识按字面输出，不额外补句点。
- 测试包括合成公开格式、正负控、真实标点和 ASR IPC；本地日志中的原始语句不得提交 Git 或外发，避免把转写文字当成语音真值。

## 上屏策略（`v0.4.16`）

### 默认模式：HUD 实时流式修订 → 松手一次直投（`stream = false`）

- 按住热键说话时，流式识别、改口与临时标点变化全部在置顶悬浮 HUD 中实时呈现，同时背景的流光光晕（`halo`）/ 声波（`orb`）/ 白环（`ring`）动画持续运行，不向目标窗口发送任何退格或半成品文字。
- 松手并完成尾音识别后，若焦点仍在按下热键时的原窗口且期间未检测到用户的物理按键或鼠标点击，直接通过目标窗口对应通道（`SendInput` 或同步 `SendMessageTimeoutW(WM_CHAR / VK_BACK)`，补齐 `VK_BACK` 扫描码 `lParam` 且仅对 `Qt*` 保留退格后 `15ms` 沉淀）一次性投递整句终稿。
- **贴后云端改写（`post_rewrite = auto`，仅在 `rewrite_mode = cloud` 且默认 HUD 模式生效）**：按住期间只运行本地改写（琥珀黄），松手瞬间直投本地稿，随后在 `post_rewrite_window_ms`（默认 4000 ms，后台 HTTP 超时 3.0s）内异步请求云端快模型并返回；补丁成功后托盘「还原改写」按钮高亮，点击可按 Tier 1/Tier 2 护栏恢复改写前原文并取消待提交 `pending_learn`：
  - **Tier 1**（原生 Unicode `Edit` / `RichEdit`）：`EM_SETSEL` / `EM_REPLACESEL` 精准替换并通过全串读回核验（长度、前缀、替换片与后缀）。
  - **Tier 2**（微信、Chrome/Edge/Firefox/Arc/Brave 等浏览器、Electron、Qt 及普通桌面应用）：公共前缀剪枝后在 `post_rewrite_max_bs`（默认 24，约束总退格数；还原改写允许 `+8` 缓冲）与 `post_rewrite_max_ratio`（默认 0.60，约束字符级编辑距离 ÷ 原句字数，避免句首改两字的长句被误判为 100% 改写；还原允许 `+0.15` 缓冲）预算门控内退格补写，受焦点、物理输入代际与热键代际硬门控；写前护栏取消（`CancelledBeforeWrite`）不误伤内存恢复稿与撤回槽位；降级回 HUD 建议时会带上简要原因前缀。
  - **Tier 3**（仅终端类进程 `DEFAULT_TERMINAL_EXES`、非退格通道、空或提权进程名、只读/ANSI 控件，或运行期护栏命中）：静默回退悬浮 HUD 珊瑚红建议并留存托盘可复制恢复稿。
- **隐私应用零留痕保护**：密码框（`ES_PASSWORD`）与 `post_rewrite_private` 名单应用（显式留空则清空；显式填写非空名单时 `post_rewrite_strict_private` 默认随之开启，除非显式设 `false`；设为 `post_rewrite_strict_private = true` 时目标进程名无法读取也 Fail-Closed 视为敏感窗口）严禁发起云端请求，日志自动脱敏为 `[sensitive redacted]` 且不留存内存恢复稿、剪贴板兜底、上下文历史与语料。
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
python -X utf8 tools/test_semantic_rewrite.py
python -X utf8 tools/test_post_rewrite_e2e.py
python -X utf8 tools/repair.py
```

## 真机验收要点

- 安全回归请使用独立窗口站、独立配置目录和本地 WAV 测试样本。`--dry-run` 不应写入；要验证真实上屏需另用不含发送行为的 Edit、RichEdit、WebView2 文本控件。按开关四种组合读取实际内容，不要剪掉首尾空格后再比。
- 正常上屏后比较原剪贴板，托盘手动复制和失败备份则比对识别稿。检查撤回、局部回改、空行、数字、用户打断和连续分段。不能用 HUD 或「已提交」日志代替控件读回。
- 右键托盘主面板直接打开「自定义热词」，保存正确术语（如 Claude）；分别检查取消、去重、删行、非法格式以及并发编辑保护。对比同一份语音在有无提示时的识别原文和终稿，搭配自然语境下的相近词作为反例。显式纠错需覆盖完整词、较长单词、域名、保护短语、冲突拒绝和删除生效；技术词要验证正确大小写、标点、原生提示的实际可编码词元、有限读法规整、多别名追加与逐项删除。日语假名存储/纠错支持不等于中英 ASR 可以原生识别日语。合成样本不能代表某位使用者的实际准确率。

- 常用宿主验证（微信、终端、Herdr、Chrome/Edge、VS Code、记事本）：按住热键说话时整屏流光与底部 HUD 字幕同时可见且浮于最顶层；松手后整句一次直投，无多余退格、不覆盖原剪贴板。
- 焦点与打断验证：说话中切窗或敲键后不向新窗口写入，自动复制到剪贴板并弹出恢复提示。
- 连续长句与快速重按：跨句不串写、旧句残余不覆盖新句。
