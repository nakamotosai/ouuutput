# Changelog

本项目的所有重要变更都记在这里。

格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [Semantic Versioning](https://semver.org/lang/zh-CN/)。

## [Unreleased]

## [0.4.16] - 2027-01-02

### Fixed

- **彻底修复 `Chrome_WidgetWin_1` / 电子应用 / 浏览器上 Tier 2 贴后云端改写乱序、错字重打与句尾丢字**：`crates/ouuutput-core/src/inject.rs` 将 `KeyMode::WmChar` 通道的 `post_chars_checked` 与 `post_backspace_checked` 从异步 `PostMessageW` 全面切换为同步顺序投递 `SendMessageTimeoutW(..., SMTO_ABORTIFHUNG, 250ms, ...)`，并补齐 `VK_BACK` 标准按键 `lParam`（按下 `0x000E0001` / 抬起 `0xC00E0001`，重复计数 `1`、扫描码 `0x0E`、状态转换位）。原异步 `PostMessageW` 队列叠加 `40ms` 等待会导致 Chromium/Electron 在 `VK_BACK` 尚未执行完时提前消费替换 `WM_CHAR`，触发「保留错字 + 插入新字 + 结尾被剩余退格吃掉」（如实测 `post_id=3` `bs=20 ins=20`）。新增 `class_needs_backspace_settle`，仅对 `Qt*` 窗口保留退格后 `15ms` 沉淀，移除其余窗口无谓的 `40ms` 睡眠窗口以降低写中途被物理输入打断触发 `Uncertain` 的概率。

### Tests

- 新增真实 Chromium（`msedge.exe` `Chrome_WidgetWin_1`）独立桌面 E2E 回归套件 `tools/test_chromium_post_rewrite.py`（覆盖 ProseMirror `MutationObserver` 连续 3 次 `bs=20, ins=20`、JS 主线程卡顿争用、中英混排改写 + 一键还原与 `<textarea>` 句首替换），并在 `tools/test_post_rewrite_e2e.py` 增补 `bs=20, ins=20` 与中英混排还原用例；在 `inject.rs` 增补 `class_needs_backspace_settle_only_for_qt` 与 `vk_back_lparam_encoding_matches_win32_spec` 单测。

## [0.4.15] - 2027-01-02

### Fixed

- **修复 ITN 将不定数/概数误转成「几10遍 / 几100遍 / 几10000遍」**：`tools/itn.py` 在时刻（`_hms`/`_half`/`_hm`）、小数（`_decimal`）、金额（`_money`）、量词（`_unit`）与技术后缀（`_TECH_SUFFIX_RE`）前无条件拦截概数前缀 `几`（含 `几十遍`、`几百遍`、`几千次`、`几万个`、`好几百遍`、`几十点十分`、`几十点半`、`几百元`、`几百K`、`几十GB`、`几百点五`、`几十点五GB` 等防回溯），对纯单位词 `十/百/千/万/亿` 前接概数 `数`（保留 `参数十个`/`人数十人`/`总数千条`/`倒数十分钟` 等名词尾字）及 `百/千/万/亿` 前接 `上/成/近/过/约/破/盈`（含年/月规则：`近百年`、`过千年`、`约百人`、`破万次`、`数百FPS`、`上百W` 等）不予拆分改写，并在 `cn2num` 中拦截单位倒序概数（`百十个`、`千百次`、`千百万` 等）；保留精确数值（`参数五十个` → `参数50个`、`完成十次` → `完成10次`、`十 GB` → `10GB`、`一百五十K` → `150K`）。流式 `partial` 与定稿 `final` 同步生效。
- **修复 Tier 2 贴后改写比例误拦截（`bbc07bc`）**：`check_tier2_budget` 的 `max_ratio` 由「删除字符数 ÷ 原句字数」改为「字符级编辑距离 ÷ 原句字数」，解决长句句首改两字被误判为 100% 改写而退回 HUD 建议的问题；HUD 降级建议补简要原因前缀。
- **合并 v0.4.14 全仓体检加固（`7377981`）**：包含 `pinyin_fuzzy.py` 多音字收紧、`auto_learn.py` + 词表「自动学习」管理标签页、贴后改写窗口/退格预算调优（`4000ms` / `max_bs=24` / HTTP `3.0s`）、一键「还原改写」按钮、托盘「贴后 / 自动学习」开关、音频帧池防漏与引擎异步热切、`post_rewrite_private` / `post_rewrite_strict_private` 解耦、共享 `win32_ffi.rs`、`ouuutput export-diag` 脱敏诊断导出、可选 `post_commit_hook`（默认关）以及密钥命令经 `OUUUTPUT_REWRITE_KEY_CMD` 环境变量传递。
- **修复 CI 与测试稳定性（`2136f39` / `fa25617` / `a337b2d` / `ce58e9b`）**：兼容 Rust 1.101 `clippy -D warnings`（`while_let_loop`、`chunks_exact_to_as_chunks`、`needless_range_loop`、`unnecessary_sort_by`），移除 `ouuutput-tsf-host` 未用 `anyhow` 依赖，并修复 `tools/test_keyup_guard.py` 冷启动固定等待竞态。

## [0.4.14] - 2027-01-01

### Added

- **贴后云端改写（`post_rewrite`，默认 `auto`）**：仅在用户显式启用 `rewrite_mode = cloud` 且默认 HUD 释放模式（`stream = false`）下生效。说话期间只运行本地改写并在悬浮 HUD 实时预览，松手立即将本地稿一次直投上屏，随后在后台等待窗口（`post_rewrite_window_ms = 3000`）内异步向云端快模型请求改写并分级原地替换：
  - **Tier 1**（原生 Unicode `Edit` / `RichEdit`）：`EM_SETSEL` / `EM_REPLACESEL` 选区替换，并通过全串读回核验（长度、前缀、替换片与后缀一致）防误改。
  - **Tier 2**（微信、Chrome / Edge / Firefox / Arc / Brave 等浏览器、Electron / Qt 及常规桌面应用）：按公共前缀剪枝后执行有界盲退格补写，受 `post_rewrite_max_bs`（默认 `18`）与 `post_rewrite_max_ratio`（默认 `0.60`）预算及物理按键 / 鼠标点击 / 切窗 / 热键代际硬门控保护。
  - **Tier 3**（仅终端类进程黑名单 `DEFAULT_TERMINAL_EXES`、非退格通道、空或提权目标进程名、只读或 ANSI 控件，以及运行期预算/输入护栏命中）：静默回退悬浮 HUD 红色建议并留存托盘可复制恢复稿。
- **HUD 云端改写红色高亮**：悬浮 HUD 新增 `cloud_spans` / `is_cloud` 差异标注——本地即时修订保持琥珀黄高亮，云端 AI 改写差异片段以珊瑚红渲染，清晰反馈是否触发了云端改写。
- **轻量双引擎、流式语义纠错与自动学习闭环**：新增 35MB `TinyASR`（`tinyasr`）与默认 `X-ASR 160ms`（`xasr`）托盘热切换；支持 `rewrite_mode = off / local / cloud` 分句异步语义纠错，内置 8105 字无调拼音同音热词匹配及反幻觉门控（含双向否定字防反转、句末问号与代码块/域名保护）；新增 `auto_learn` 自动学习闭环（高置信云端纠错与原生 `Edit` 手工改字自动沉淀至 `auto-learned.json`）。
- **隐私应用零留痕与私有桌面 E2E 回归**：密码框（`ES_PASSWORD`）与 `post_rewrite_private` 名单应用（配置非空且目标进程名无法识别时 Fail-Closed 视为敏感窗口）严禁发起任何云端请求，日志自动脱敏为 `[sensitive redacted]` 且不留存内存恢复稿、剪贴板兜底、上下文历史与语料；新增多场景独立桌面端到端测试套件 `tools/test_post_rewrite_e2e.py`。

### Fixed

- **消除松手收尾阻塞与约数误改**：将改写与自动学习收尾改为非阻塞异步派发（仅保留短宽限），降低本地 `llama-server` 进程优先级并限定线程数，修复 ITN 将中文约数范围（如「两三秒」）误转为「23秒」的问题，并优化 60fps HUD 光标与平滑渲染。
- **加固改写链路状态与打包脚本**：引入 `PostPatchOutcome` 区分写前护栏取消（`CancelledBeforeWrite`）与写后不确定状态（`Uncertain`），补齐 `hotkey::trigger_epoch()` 鼠标侧键竞态拦截、`enqueue_post_rewrite` 未激活状态隔离、`auto_learn` 否定字反转拒绝，以及 `scripts/make-portable.ps1` 缺失侧车模块清单修复。

## [0.4.13] - 2026-12-25

### Fixed

- 中英技术数字组合按有限格式双向正规化：三D打印机→3D打印机、一零八零P→1080p、四K→4K、一百五十K→150K、三点五GB→3.5GB、H三视频→H3视频、MP四文件→MP4文件。支持明确的常用版本、分辨率、技术单位与型号语境，保留普通中文量词、含义不明的短串、邮件和域名。RGB、GB、MB等常见技术缩写不再被英文默认小写规则误伤。
- 原生识别后的数字规范化与最终排版均保持用户手填正确词唯一真相源。新增技术词与保护短语跨度守卫，显式词条不被通用数字规则改写；单独型号、尺寸和分辨率不额外补句号。既有本地文本日志可用于诊断，不新增音频采集或网络上传。

## [0.4.12] - 2026-12-25

### Fixed

- Correct-term literal is authoritative: a saved compound such as CLAUDE.md inherits user-defined aliases of its separator-delimited components (cloud → Claude), including bounded spoken filename readings. No recursive substitution or unrelated domain changes, explicit full aliases and protected phrases take precedence, ambiguous inferred phrases are skipped. Standalone hotwords preserve the exact spelling without punctuation model adding a sentence-ending mark.
- Correct field now preserves interior spaces and case; conflicting spellings must be explicitly edited. Legacy competing spellings remain visible and are not silently normalized or overwritten. Generated aliases exist only in local matcher memory.

## [0.4.11] - 2026-12-25

### Fixed

- 自定义热词支持 AGENTS.md、C++、C#、.NET、GPT-4o、foo_bar、node.js 等技术写法及日语假名，安全符号 . + # - _，词长上限 64 字。正确词语精确拼写保留；底层只把可读、实际有词元的提示送入中英模型，有限技术符号读法及用户明确别名在本地规范化，不误改相邻长词/域名或受保护短语。编辑正确词时直接显示独立的错词列表，逐条移除后保存，同目标再次追加自动合并。

## [0.4.10] - 2026-12-25

### Changed

- 自定义热词统一为正确词语一份，添加即自动参与本地 ASR 优先识别；错误写法可选，支持逗号分隔多个别名。现有重复的正确词与纠错记录按正确词合并展示，不需重复输入。别名修改、整项删除均同步，保留原词仍单独管理。

## [0.4.9] - 2026-12-25

### Fixed

- 修复常驻隐藏控制台启动后热词编辑器已创建但不可见的问题；单击主菜单即显示并前置，再次单击会恢复已经打开的编辑窗，不覆盖未保存内容。
- 全新 Fluent 热词编辑面板与托盘风格统一，两个可直接输入的字段「识别错误」「正确词语」、可逐条编辑/删除的词库列表、独立优先识别与保留短语页。无需手写箭头或感叹号；添加/删除立即本地保存。

## [0.4.8] - 2026-12-25

### Added

- 自定义热词支持显式强纠错：输入 `cloud -> Claude`，按完整英文词/短语替换同音误识别；普通 `Claude` 仍只是识别提示。可用 `!cloud storage` 保留字面短语。规则只在本机由用户明确保存后生效，下句及时读取，删行可撤回。
- 保留 ASR 原文及安全边界，不递归替换，不替换 Cloudflare 等较长单词或域名。多个相冲突的同一错词映射在编辑器拒绝。

## [0.4.7] - 2026-12-25

### Changed

- **自定义热词直接显示在右键托盘主面板**，不再需要展开排版抽屉。示例 Claude、人名、术语，保存后下一句生效，删行或清空后保存即可撤回。
- 沿用 0.4.6 本机原生热词偏置及个人文件，升级不改写词库、不联网、不强制把 Cloud 等相近词替换成专名。
- 增加主面板可发现性、热词编码/撤回和 Claude/cloud 文本边界回归。

## [0.4.6] - 2026-12-15

### Fixed

- 前置空格开关在无法读取光标左侧的浏览器、WebView2 等控件中也会生效。修复 RichEdit、表情符号附近的光标判断和连续分段间双空格。数字输入、剪贴板和不代发 Enter 的规则不变。
- 保留英文句号后的正常间隔，保护百分号、小数点和技术符号不被标点模型吞掉；标点转空格时不在问号前插空格，跨段保留分隔。关闭英文连写后，不会因大小写或标点选项再次启用。保留自然的「问问」。
- 识别带 UTF-8 BOM 的首个设置项；读取失败不再覆盖原配置。修复内置模型把 token 编号当成 BPE 分词分数导致中文热词权重为零的问题；按字处理中文词首，改正动态热词分隔，关闭再开启上下文偏置不再需要重启。
- 打包前先测核心、上屏和文本规则，始终取本次 Cargo 构建的可执行文件，不复用另一工具链的旧程序。

### Added

- 托盘 → 排版与断句细节 → **个人词库**。只保存主动登记的正确词条，下一句起用作本机识别提示。删行保存即可撤回。不扫描历史、不观察外部改字、不做强制替换。

### Privacy

- 新录音留存默认关闭。明确设置 `OUUUTPUT_CORPUS=on` 才启用，旧文件不迁移。文字日志仍默认开启，包含识别原文和终稿；`--no-log` 可关闭会话日志与音频留存。

## [0.4.5] - 2026-12-14

### Changed

- **常驻默认改为「HUD 实时流式修订 → 松手一次直投」**：说话过程中的改口、标点与回退修订全部在悬浮 HUD 内实时完成，目标窗口 0 退格；松手定稿后若焦点仍在原窗口且未手工打断，直接通过 `SendInput` / `WM_CHAR` 一次性投递整句终稿。需要逐字直接写入目标框时仍可通过 `--stream` 或 `stream = true` 开启。
- **彻底移除跨进程 UIA 核验路径**：删除 `revision` 模块及 `Win32_UI_Accessibility` / `unicode-segmentation` 依赖，不再初始化跨进程 UI Automation COM，彻底消除微信、终端、浏览器、Electron 等不暴露 UIA 光标的宿主被误判拒写（`manual_or_focus`）或因跨进程 ALPC 等待导致快捷键无响应的问题。
- **保护用户系统剪贴板**：正常直投上屏后不再覆盖系统剪贴板；仅在切窗失焦、手工打断或投递失败时自动复制到剪贴板兜底（带剪贴板代数防竞态检查，不会覆盖其他程序新复制的内容），托盘「复制识别稿」仍保留约 120 秒内存恢复稿。

### Fixed

- **悬浮 HUD 字幕与全屏流光/声波/白环动画同时显示**：在 `overlay.rs` 中将实时 HUD 字幕拆分为独立叠加层（`set_hud_text` / `clear_hud` / `clear_hud_after`），通过固定尺寸离屏缓存按字变更重绘并在 60fps 动画帧上预乘 alpha 叠混，不再因首字回显覆盖 `Mode::Halo` / `Orb` / `Ring` 而掐断全屏流动动画。
- **修复悬浮层被普通窗口/终端挡住的 Z-order 问题**：将全屏悬浮窗高度设为 `sh - 1` 规避 Windows `win32k` 对精确整屏非激活 `WS_POPUP` 的后台全屏降层判定，并在首次显示（先 `ShowWindow` 后 `SetWindowPos`）及每次唤起/字幕更新时无尺寸变更、无焦点抢占重申 `HWND_TOPMOST`，保证流光与 HUD 始终浮在终端及其他窗口最顶层。
- **消除前导空格探测的跨进程阻塞风险**：`caretctx.rs` 读取光标前文从无限阻塞的 `SendMessageW` 改为 30ms 超时的 `SendMessageTimeoutW(..., SMTO_ABORTIFHUNG)`，避免被卡住的目标控件拖死听写工作线程。

## [0.4.4] - 2026-12-14

### Fixed

- 修正流式回退时文字错位、旧结果覆盖新句和超时重复上屏。按轮次、分段与序号筛选识别帧；已核验的本句允许迟到的定稿继续修正。
- 按完整字素定位待改尾段。原生 Edit / 简单 RichEdit 使用选区替换，其他编辑器仅在能核验 UI Automation 的焦点、正文和光标时尝试写回。无法确认时停止，不再按字符数盲退格。
- 焦点、选区、手动编辑或已检测到的输入法组字使写回失效；一次性撤回仅适用于仍能核验的原生范围。`--dry-run` 禁止写回、撤回及复制。
- 区分“三点一起”和小数，避免“百分之三点五”中途显示为“3%点”。默认 X-ASR 160 ms 的合成尾垫调整至 800 ms，保留显式配置，模型不变。

### Added

- 在托盘手动「复制识别稿」取回最近一段可恢复结果（约 120 秒）。先检查原框是否已写入部分文字，再决定是否复制粘贴。
- [输入框兼容说明及离线回归](docs/REVISION-SAFETY.md)。请完整升级主程序和侧车，不要仅替换 exe。UIA 读回并非原子事务，复杂编辑器可能仅预览，不保证任一具体聊天客户端全部支持。

## [0.4.3] - 2026-12-01

### Added

- **首次启动新手教学向导（`OuuutputOnboardWnd`）**：纯原生 Fluent 11 Direct2D + DirectWrite 四步引导窗口，首次启动自动弹出，也可在托盘「维护与排障工具 → 重新打开新手引导」或执行 `ouuutput onboard` 随时打开：
  1. **环境体检与一键补齐**：实时检测 Python 运行时、`sherpa-onnx`/`numpy`、默认中英流式与标点模型、麦克风设备；源码运行或缺失项时支持一键自动安装依赖 / 下载模型并复检。
  2. **指定说话快捷键（实时试按验证）**：7 档常用快捷键卡片一键切换并落盘，现场按住/松开实时亮灯验证按键响应（不往其他窗口误打字）。
  3. **选择录音视觉反馈（默认「流光光晕」）**：默认选中流光光晕 + 8 档渐变色点，支持切换白环 / 悬浮声波 / 关闭，点击立即亮屏预览 2.6 秒。
  4. **真机试说上手 & 开机自启**：向导内建实时语音试说框，按住热键说话即可亲眼看到逐字流式上屏与自动标点（不往外部窗口打字），附日常速查卡与一键开启开机自启；完成后写回 `onboarded = true`。

### Changed

- **录音视觉反馈全面统一默认「流光光晕（`halo`）」**：`OVERLAY_MODE`、`TrayFlags` 初始值与新手引导默认选中项均对齐为 `halo`（电光蓝）。
- **全产品统一换装新版 `ouuut.com` 六色品牌标**：新增共享模块 `crates/ouuutput-core/src/brand.rs`（同步 `ouuut-mark-square.svg` 和色六景手绘 O 轮廓与深浅色板），同步替换系统托盘图标（自适应任务栏深浅主题）、托盘弹出菜单顶栏、新手引导顶栏与任务栏图标，并重绘 `assets/ouuutput.ico`（16–256px）通过 `crates/ouuutput-cli/build.rs` 嵌入 `ouuutput.exe`。

### Fixed

- **HiDPI 下 Direct2D 浮窗二次放大裁切与图标句柄清理**：将 `onboarding.rs` 与 `tray_menu.rs` 的 `CreateDCRenderTarget` 基准 DPI 固定为 `96.0`（避免与手算 `GetDpiForWindow/96` 叠乘），补齐 `SetProcessDpiAwarenessContext`（Per-Monitor V2），并将 `tray.rs` 退出释放 `HICON` 从 `DeleteObject` 改为 `DestroyIcon`。

## [0.4.2] - 2026-12-01

### Fixed

- **便携包 `start.bat` / `run.bat` 必报 `bundled python not found` 与 LF 换行问题**：`scripts/make-portable.ps1` 原先用单行 `if defined OUUUTPUT_PYTHON set "PY=..." else set "PY=..."`（Windows cmd 缺少括号导致 `else` 失效，未设环境变量时 `PY` 为空、设了环境变量时值被拼进尾部字面量，两种情况都 100% 报错退出），且通过 LF here-string 写入导致随包 `.bat` / `README.txt` 混入 Unix LF 换行。现改为先设默认路径再用 `if defined` 覆盖并走 `goto :nopython`，同时新增 `Write-AsciiCrLf` 统一以纯 ASCII + Windows CRLF 写出。
- **直接双击 `ouuutput.exe` 打印帮助后闪退**：无参数启动不再默认落入 `help` 退出；资源管理器直接双击（独占控制台）时自动以 `CREATE_NO_WINDOW` 拉起 `run --hide-console` 后立即关闭空白黑框并驻留系统托盘，在终端或 `run.bat` 无参运行时则前台常驻保留日志输出；查看帮助改走 `ouuutput --help` / `ouuutput help`。
- **无控制台启动兜底加固**：无控制台模式下启动失败改为弹出原生错误提示框（自动化/隔离命名空间测试除外），避免静默退出；`python_works()` 探测加 `CREATE_NO_WINDOW` 避免闪黑框；`Sidecar::spawn` 默认注入 `PYTHONIOENCODING=utf-8`，直接双击 exe 时无需依赖 `.bat` 设编码。
- **英文缩略词大小写与粘连修复**：修复 `tools/textfix.py` 里 `_ALPHA_WORD` 漏掉撇号后单字母导致 `DON'T` / `IT'S` / `I'M` / `API'S` 变成 `don'T` / `it'S` / `I'M` / `API'S` 的问题，并修复 `_LETTER_GROUP` 跨撇号误把 `IT'S A` / `DON'T I` 粘成 `it'sa` / `don'ti` 的缺陷，补齐纯函数回归测试。
### Changed

- 便携包 `README.txt`、仓库 `README.md` / `README.en.md` / `QUICKSTART.md` / `models/README.md` 明确标注内置模型仅支持中文与英文（zh-en），同步更新 `ouuutput.conf.example` 中关于单实例接管与进程外看门狗的旧注释。

## [0.4.1] - 2026-11-18

### Fixed

- **便携包不再依赖系统 Python**:`resolve_python()` 现在优先用 exe 旁边的自带 `runtime\python.exe`,再去 PATH / 常见安装位置找。此前只有走 `start.bat`(它会写 `OUUUTPUT_PYTHON`)才自包含,快捷方式或第三方启动器直接调 `ouuutput.exe` 时会抓到本机恰好没装 `sherpa_onnx` 的 Python,sidecar 一 import 就退,表现就是闪退;没装 Python 的机器则直接报「找不到可用的 Python 解释器」(2026-11-18 实测)。
  - 优先级:`OUUUTPUT_PYTHON` > exe 同目录或其上一级的 `runtime\python.exe` > PATH / 常见安装位置候选。
  - 验证口径:清空 `PATH`、不设任何环境变量,直接跑包里的 `ouuutput.exe run --hide-console` → 解析到自带 runtime,`ASR 就绪`。
- **发布 zip 改用标准条目**:`scripts/make-portable.ps1` 不再用 `Compress-Archive`(它写反斜杠分隔符、且丢掉 Unix 目录的 +x 位,`unzip` 在 Linux/macOS 下解出不可遍历的目录),改为手工写条目、统一 `/`。

## [0.4.0] - 2026-11-18

### Added

- **悬浮显示新增「流光光晕」(`overlay_mode = halo`,现为默认)**:双层高斯漫射沿屏幕四边波浪式柔和流动(Ego 同款柔光),无硬边、贴边圆滑过渡、附 1.5dp 贴边高光线。
  - 配色扩到 8 档(`halo_tint`):`blue`(电光蓝,默认)/ `cyan`(天青水色)/ `violet`(蓝紫极光)/ `siri`(Siri 绚烂)/ `rainbow`(流光彩虹)/ `cyberpunk`(赛博霓虹)/ `emerald`(翡翠幽光)/ `sunset`(落日熔金);托盘「流光」卡片用色点直接点选,实时生效并写回 `ouuutput.conf`。
  - 形态参数按 `GLOW_CONFIG` 默认值提供,并支持配置项 / 命令行覆写:`halo_blur`(52)/ `halo_speed`(0.50)/ `halo_peak`(33)/ `halo_valley`(12)/ `halo_dynamics`(0.80)/ `halo_opacity`(0.80)/ `halo_rim`(0.20);托盘另有「范围 / 流速 / 浓淡 / 帧率(60/30Hz)」四枚实时胶囊,不必手改配置。
  - 渲染直写整屏 32bpp premultiplied BGRA DIB,零 per-frame D2D/GDI 对象分配,并采用 5dp 粗网格双层高斯 + 10-bit SWAR 双线性上采样;仅覆盖 `content_rects(Mode::Halo)` 四条贴边脏带,屏中区域保持全透明不重绘。
  - 回归与演示:`ouuutput overlay-demo --mode halo --tint siri` 支持预览;`tools/test_halo_mode.py` 覆盖 8 配色与托盘切换持久化。
- **悬浮显示新增「纯白流体圆环」(`overlay_mode = ring`)**:透明中心 + 纯白发光流体环,零反色、零填充,只有环形轮廓随音量起伏。
  - 三档大小(`ring_size = small|medium|large` → 42 / 58 / 82 dp),托盘「白环」卡片直接点选,即时预览并写回配置。
  - 三档灵敏度(`ring_sens = low|medium|high`,默认 `medium`):动态增益 1.0× / 2.2× / 3.4×,静音门限 0.0085 / 0.0072 / 0.0065,配自适应 AGC;低档给高增益外接麦,高档给轻声细语。
  - 流体形变与呼吸幅度按实测反馈加大(基准半径 `min_dim × 0.27`,径向振幅 `0.038 + 0.22 × env`,呼吸 `0.025 + 0.16 × env`),时间常数 55ms 上升 / 185ms 回落 —— 正常语速的音节起伏不会再被吞掉。
  - 可见性严格跟随热键按住 / 松开,不再因音量变小自动隐藏;音量只驱动形变幅度。
- **托盘菜单重做为统一浮窗面板(`OuuutputTrayMenuWnd`)**:自绘 D2D Fluent 面板替代原生 Win32 菜单,顶部是「关闭 / 声波 / 白环 / 流光」四段模式条,点哪段就展开哪段的实时调参卡片。
  - 「声波」卡片:三档大小(`orb_size = small|medium|large` → 112×30 / 146×38 / 190×48 dp)+ 配色 + 「归位」。
  - 「白环」卡片:三档大小 + 三档灵敏度 + 拖动提示。
  - 「流光」卡片:8 色点 + 范围 / 流速 / 浓淡 / 帧率胶囊。
  - 保留热键选择网格、标点转空格、英文连写、上下文偏置、前面自动加空格、英文小写修复、开机自启、静音断句、释放卡住的键、显示日志窗口、重启输入法、退出。
  - D2D 画布 / 笔刷创建的静默失败补上 `eprintln!` 日志,不再无声吞错。
- 新增回归:`tools/test_tray_popover.py`(私有桌面真窗口点击、模式切换、调参胶囊、Esc 收起)、`tools/test_orb_wave.py`(声波 / 白环大小档、灵敏度档、归位、淡出后恢复点击穿透)。

### Changed

- **默认悬浮显示改为「流光光晕」(`halo`)**;`bar`(细条)与 `edge`(屏幕边缘光)的入口注释停用,现存模式为 `off | orb | halo | ring`。老配置写 `bar` / `edge` 时按 `halo` 处理。
- 白环与声波的刷新节奏与音量响应重标定:安静时保持静止基线,说话时振幅清晰可辨,松键后平滑淡出。

## [0.3.2] - 2026-11-10

### Fixed

- **小数点左边和右边各被插了一个空格**(2026-11-10,用户实测报的原话:
  「比如我说 99.99,说得是九十九点九九,它出来的小数点左边和右边都有一个空格,小数点的问题很大」)。
  根因**不在 ITN** —— 它给出的就是干净的 `99.99`;是 **CT-Transformer 标点模型自己**
  在**任何夹在 ASCII 字母数字之间的 `.`** 两边各插一个空格:
  `99.99` → `99 . 99`、`192.168.1.1` → `192 . 168 . 1 . 1`、`AGENTS.md` → `AGENTS . M D`;
  同一个毛病在 `37.5%` 上表现为 `37 . 5 %`。
  修法:
  - `tools/polish.py`(定位本来就是「标点模型出来之后的毛刺整形」)新增一条收空格规则:
    `(?<=[A-Za-z0-9])[ \t]*\.[ \t]*(?=[A-Za-z0-9])` → `.`,**只收两边都是 ASCII 字母数字的**
    那一种。**必须早于 `_FW2HW`** —— 那一步会把「。」换成「. 」,换完再收会把正常句读粘死
    (`hello world。this` → `hello world.this`)。
  - `tools/asr_sidecar.py` 的「整句就是一个数」判据由 `isascii() and isdigit()` 扩成
    `_is_bare_number()`:纯数字 / 小数 / 百分数 / IP 都算。这样 `99.99`、`37.5%` 不会被补句号
    (整句没有 CJK 时 polish 会把那个句号排成 `.`,上屏成 `99.99.` 就贴不进数字框)。
  - 实证(真 sidecar,`--punct-mode space` = 用户配置):`主要是太纯了九十九点九九` →
    `主要是太纯了 99.99`;`IP 是 192.168.1.1` → `IP是192.168.1.1`;
    `算下来是三十七点五块钱` → `算下来是37.5块钱`。
  - 回归:`tools/test_punct_guard.py` 新增 6 条桩模型定点用例 + 6 条真模型用例(keep/space 两种模式)。

## [0.3.1] - 2026-11-10
### Fixed
- **流式阶段标点「先上屏、下一帧又撤销」**(2026-11-10,用户实测报的)。用户口径:
  「标点模型本身输出的标点在句中放得不对」「开着标点转空格,不该插入空格的时候又插进去了」。
  根因不在模型「算错一次」,而在**它每一拍都在不完整的前缀上重算**:末尾那几个字的断句
  还没定型,那一笔却已经上了屏(「标点转空格」模式下就是一个空格),等后面的字补上来
  再撤销 —— 屏幕上就是空格凭空出现又消失;keep 模式下则是逗号一闪一闪。
  实证:用户语料 `logs/corpus/20261109-090701-0213.wav` 的 29 帧 partial 里,旧代码有
  **1 帧**多出一个空格(`所以他那些奇怪的 逗号的`),新版 **0 帧**;最终结果两者逐字相同。
  修法(`tools/asr_sidecar.py`):
  - 新增 `drop_unsettled_tail_punctuation()`:partial 阶段丢掉**落在原文末尾 6 字以内**的标点
    (那几字还没定型);定稿(final)整句一次算准,不受影响。
  - 两条安全边界:①`raw` 自带标点(`cd ..` / `3.14` / 域名)时整句不动 —— 那是正文不是模型插的;
    ②只删模型会插的那几个标点字符,正文与空白一个字不改。
  - 回归:`tools/test_punct_guard.py` 新增 5 条(尾巴按住/定型保留/自带标点不动/定稿不受影响/
    partial 被拦住),连原有 4 条真模型用例一起全过。

### Added
- **托盘右键「重启输入法(读最新版)」**(2026-11-10,用户要求)。用户原话:
  「我根本就不知道上哪去打开这个输入法,所以你直接把重启功能坐在里面吧 让它能直接读取最新版」。
  - 菜单里 `退出 ouuutput 输入法` 上方多一项 `重启输入法（读最新版）`:
    点它 = 用同一份 exe 再执行一遍 `run --hide-console`(与 `start.bat` 完全同一条命令),
    新实例走既有的**接管**路径 —— 先请旧实例走托盘退出(sidecar 由 Drop 收尾、日志正常落盘),
    赖着不走才硬杀,然后新实例才真正跑起来。
  - 因此它同时解决两件事:①改完 `tools/asr_sidecar.py` 之类的脚本不必再找 `start.bat`;
    ②换了新 exe 之后,用户也能自己把跑着的那份换成新版。
  - 实现(`crates/ouuutput-core/src/tray.rs`):`ID_RESTART = 21`;在 `queue_toggle` 里
    **当场执行**(不排队进 `TrayToggle`)——因为新实例的接管逻辑会给**本进程**发托盘退出命令(`request_exit_of`),
    而处理它要求托盘线程的消息循环还在跑;spawn 失败会弹托盘气泡,不静默。
  - 起进程用 `CREATE_NO_WINDOW`,不弹第二个黑窗口。

## [0.3.0] - 2026-11-08

### Changed

- **改名：sainput → ouuutput 输入法**。这是产品品牌统一（ouuut.com）的一步:
  可执行文件 / crate / 配置 / 管道 / 环境变量前缀全部换到 `ouuutput`
  (`OUUUTPUT_*`)。菜单与托盘提示里的中文显示名统一成「ouuutput 输入法」。
  迁移注意:
  - 配置文件 `sainput.conf` → `ouuutput.conf`,`logs\sainput-*.log` → `logs\ouuutput-*.log`;
  - 环境变量 `SAINPUT_*` → `OUUUTPUT_*`(`OUUUTPUT_PYTHON` / `OUUUTPUT_SINGLE_NS` /
    `OUUUTPUT_FINAL_WAIT_MS` / `OUUUTPUT_CORPUS` 等);
  - 单实例锁命名空间与自启注册表值名一并改到 `ouuutput`;
  - TSF 的 CLSID / profile GUID **不变**(已发布标识不能改),只换了显示名。

- **托盘图标换成 ouuut 品牌标记**(手绘 `o`,纸白 `#F5F3ED`),不再是蓝色麦克风。
  形状是 `ouuut-mark-square.svg` 的轮廓(矢量化自品牌手稿,与品牌参考图形状 IoU 0.983),
  轮廓数据在 `crates/ouuutput-core/src/tray.rs` 的 `MARK` 常量里单一存放:
  Rust 自己栅格化,`tools/make_icon.py` 也直接从这一处解析生成 `.ico`,不再手抄第二份。

### 后续(2026-11-08)

- GitHub 仓库名与 Hugging Face 镜像已同轮改为 `ouuutput`。
- 落地页域名定为 `input.ouuut.com`(Cloudflare Pages 项目 `put-site`,挂在主站第 08 张卡);
  当它曾短暂挂在 `put.ouuut.com`：`input.saaaai.com` 与 `put.ouuut.com` 都 301 重定向到 `input.ouuut.com`。

## [0.2.6] - 2026-11-02

### Fixed

- **松手之后用户自己按键盘/点鼠标 = 立刻打断收尾注入**。识别完成要补一个句尾空格,而真定稿
  可能比松手晚几百毫秒 —— 用户看到字就马上用方向键挪光标、自己补那个空格,迟到的定稿这时
  才把空格打进去,正好落在他刚挪到的位置(更糟的是修正会退格到他刚打的字上)。用户口径:
  **「我主动按键盘就是打断这个过程」**。现在低级钩子记下"用户真的动手"的时刻(键盘 keydown /
  鼠标按键;**注入事件不算**,靠系统给的 `LLKHF_INJECTED`/`LLMHF_INJECTED`),worker 在松手后的
  收尾窗口(尾巴 + 等定稿)里一发现它晚于松手,这一句剩下的注入立刻停手:句尾空格、迟到的
  定稿、收尾上限那一版都不再打;组合态则把已经显示的那一版提交掉,已经上屏的字一个不动。
  顺带修掉一个会让这条护栏**静默失效**的哨兵 bug:钩子那口钟第一次调用返回 0,而 0 是
  "还没松过手"的标记 —— 第一句的判据整条不生效(实测踩到)。回归:
  `test_race_guards.py` 新增「用户自己动手 → 迟到的定稿不再注入」+ 对照组(不动手时同一条
  定稿必须照常补上);`hotkey.rs` 新增同一口钟的记账单测。

- **收尾兜底改成「提交已显示的那一版」:不再整句丢弃**。组合态(Pebrel/TSF)的文本在
  `finalize` 之前一直挂在应用的组合串里,原来凡是没等到定稿的收尾路径(识别报错、空定稿、
  侧车挂了、焦点守卫中止、换句时还挂着)都走 `cancel_buffer()` —— 直接把用户已经看见的
  半句**清掉**。现在统一走 `commit_shown()`:把当前这一版提交进应用(落进 PTY/编辑框,
  看得见、能删,不是执行),再锁住这一句(迟到的 partial/定稿不再提交,避免同一句两遍)。
  收尾上限(`OUUUTPUT_FINAL_WAIT_MS`,默认 1200ms)也**不再排除组合态**:等不到真定稿就
  提交当前这一版 —— 否则那条挂着的组合串会一直占着应用的按键处理。按键模式本来就只
  「停手」、已打出的字不会被退掉,行为不变。回归:`inject.rs` 三条单测(兜底提交/换句提交/
  上限提交后锁句 + 按键模式晚到定稿仍能补尾巴)+ `tools/test_compose_cap.py`(私有桌面 +
  假 Pebrel 控制面 + 只吐 partial 不给定稿的假侧车:上限到点必须收到 `commit=true` 且
  text 就是已显示的那一版;旧代码在这条上 FAIL,一个字都不提交)。

- **长句「卡住不动、松手才一次全吐出来」:流式修正的安全阀把整句冻死了**。上屏器算完公共前缀,
  改动距离超过 `max_backspace`(默认 8)就 `return` 放弃这一帧,而 `injected` 保持旧版 —— 后面
  每一条 partial 的公共前缀都还停在那个改动点,改动距离只增不减,**整句从此不再更新**,直到松手
  finalize 才一次补上。诱因几乎都是标点模型在句中插一个空格(「补充一下我发的那些指令」→
  「补充一下 我发的那些指令」,改动距离十几字)。真机 186 句语料里 **21 句中招**,最长冻 14.7 秒。
  现在改成**限频重打**(250ms 内最多一次),屏幕永远跟得上;定稿那条放弃路径不变(仍然只放弃、
  不动记账)。回归:`inject.rs` 三条单测 + `tools/test_compose_path.py` 的「大改动重打/定稿前读屏」
  (`--hold-ms` 在定稿前读屏;旧代码在这条用例上 FAIL,屏幕停在旧版、连定稿都打不进去)。

- **TSF:焦点一变就重挂上下文(组合态的前置缺陷)**。原来只在 `ITfTextInputProcessor::Activate`
  那一刻取一次焦点上下文 —— 真实应用被激活时通常**没有**焦点输入框(用户是后来才点进搜索框的),
  于是在真应用里组合态连上下文都没有(`compose request:没有上下文`),永远不可能工作;我们的
  测试宿主之所以"有上下文",只是因为它把控件建在了激活之前,靶子的巧合把缺陷盖住了。
  现在实现 `ITfThreadMgrEventSink::OnSetFocus` 并用 `ITfSource::AdviseSink` 挂上,焦点变化即重挂。
  实测:挂载 `hr=0x0 cookie=67108866`,随后收到 `OnSetFocus` 并更新上下文(含焦点离开文档时清空)。

### Fixed

- **实验组件曾把日常输入拖慢约 6 倍(已撤)**:TSF 薄壳注册进语言列表期间,引擎的 `auto`
  策略会优先走 TSF,而组合态那头 `StartComposition` 卡死 + 2.5s 超时 + 30s 熔断 →
  **每句白等 2.5 秒**。`tools/latency_report.py` 按时间切开的数据:试验后期 65 句中位
  **4242ms**(历史基线 2528 句为 647ms)。注册已撤销;教训:实验中的组件默认永不注册,
  自动策略必须先算最坏情况。

### Changed

- **TSF 回调对象改为可编组(组合态仍不通,但这本身是对的)**。给组合态 sink 聚合
  `CoCreateFreeThreadedMarshaler` 并让 `QueryInterface(IMarshal)` 转给它 —— 一个会被 msctf
  跨线程编组去调的回调对象,答不出 `IMarshal` 是潜在挂死点。实测**没有**解决
  `StartComposition` 卡住(日志确认编组器已建、调用仍卡),所以它不是 T1.4 的答案;
  保留是因为"可编组的 COM 回调"本身就是正确性要求,不是优化。
  同时本轮实测到护栏按设计工作:超时 2.5s 回 E_FAIL + 熔断 30s,引擎退档整句落地、不丢字。

- **边缘光推图那半试过脏矩形,实测没赚到,已回退**(AUDIT §5.1)。清零那半前人已做(只清脏区,
  省 ~7ms/帧);剩下每帧整屏 `UpdateLayeredWindow`(4K ≈ 10ms)改用
  `UpdateLayeredWindowIndirect` + `prcDirty` 只推脏区 —— 同一探针(`tools/probe_edge_cpu.py`,
  同机同法)量出来 **60fps 0.639 核 vs 基线 0.578 核**,即没省反而更贵:最可能的原因是
  这个 API 在这台机上直接失败,于是每帧先 Indirect 再回退整屏,**推了两遍**。
  按"没证据的优化不留"回退,并把结论写回账本(免得下次再试一遍)。

- **TSF 那条路的根因定位(测试床,不是产品行为)**:`--tip-hold keep`(薄壳装好保持激活到进程
  结束,管道服务端跟着激活活)、真桌面实验、以及 `tools/t24_cycle.ps1`(升级/降级/重复注册/
  残留,一次升权跑完)。**查出来的两条硬事实**:
  0. **组合态改到属主线程执行**(薄壳在属主线程建消息窗口,管道线程投递 + 等回执;超时 2.5s
     并**熔断 30s**,之后这一句立刻退回旧通道 —— 引擎是逐帧发的,每帧白等 2.5 秒比不组态更糟)。
     实测它**没有**解决 `StartComposition` 卡住(属主线程上照样卡),但把"无限挂死"变成了
     "快速失败 + 退一档",这一步本身是净收益;
  1. `ActivateProfile(FORPROCESS)` 在**私有桌面**上直接 `E_FAIL` —— 之前记的一批
     `E_NOINTERFACE` / `TF_E_EMPTYCONTEXT` 结论都是这个造成的假象;真桌面 + RichEdit 下
     `GetFocus hr=0x0`、`QI(ITfContextComposition) hr=0x0` 全都正常;
  2. 组合态卡在 `StartComposition`:管道线程(非属主线程)直接拿主线程取到的 TSF 接口调用,
     公寓模型下 msctf 等属主线程 → 死锁。修法是**回到属主线程执行**(隐藏窗口 + `PostMessage`)。
  另外修掉两处**验证器谎报**:同进程内读回"默认输入法已还原"读的是旧值(要在新进程里读);
  本进程走过注册表激活时 msctf 自己持有活对象,`DllCanUnloadNow=S_FALSE` 本来就是对的。

### Fixed

- **overlay 每帧重建 DWrite 资源**(T6.4)—— 文字这条路上每帧重建 `IDWriteFactory` /
  `IDWriteTextFormat` / 画刷(D2D 的 factory 与 render target 早就缓存了,漏的正是这三样)。
  现在 factory 进程级共享、TextFormat 按字号缓存(改 DPI 自动重建)、画刷绑目标缓存并在目标
  重建时丢弃。判据是 `examples/dwritecache.rs` 探针(真窗口里推 30 帧):缓存生效
  **1/1/1**,自校准(每帧清缓存＝旧行为)**30/30/30** —— 探针自报 `SENSITIVE`,
  说明它真的能红。

- **硬崩之后按键残留**(T6.7)—— 进程内自救(`uninstall()` + 每拍失同步自检)只在"还有机会
  跑代码"时有效;段错误、被任务管理器结束、断点卡死时什么都没跑,系统那边就永久闩着
  (用户表现是"整个鼠标点不活"/"空格打不出",2026-10-28 真卡过 20 分钟)。
  现在引擎装钩子时把状态写进**命名共享内存**,并拉起**进程外看门狗**(同一 exe 的隐藏
  子命令 `guard`):父进程一死就读标志,该补就补发全部抬起,日志写 `logs/guard.log`。
  回归:`tools/test_keyup_guard.py`(硬杀真引擎必须补发;父进程没装过钩子时**绝不允许**补发)
  + 单测钉住标志语义。

### Added

- **边缘光重绘帧率可切 60/30**(T6.6)—— 边缘光是**整屏**逐帧重绘,60fps 下这一项
  自己就吃 **0.578 核**(隔离实测:关/60/30 三组取 CPU 时间差)。30fps 降到 **0.255 核**,
  **省 56%(0.32 核)**。配置项 `edge_fps`,托盘「边缘光 → 边缘光帧率」两档现场切。
  关键点:缓动原来写死"每帧 6%",帧率砍半会把淡入淡出**拖慢一倍**;现在按真实间隔
  折算等效系数,两档**时长一致**,只有平滑度差异。度量工具 `tools/probe_edge_cpu.py`。

### Fixed

- **TIP 注册会把开发产物写进系统**(T2.4 后半段)—— `tools/tsf_register.ps1` 现在
  **拒绝**注册 `target-test`/`debug` 路径(除非显式 `-AllowDev`),正斜杠也拦;
  `verify` 从"打印状态"升级成**给结论 + 退出码**(`OK`/`STALE(...)`/`NOT-REGISTERED`),
  注册时记 `OuuutputVersion`/`OuuutputRegisteredAt`。实测后果就是本机现状:
  `verdict: STALE(dev-build-registered)` —— 早先留下的一条注册指向 target-test,
  还带语言 profile(输入法列表里会多一条选中就崩的项)。脚本同时补了 UTF-8 BOM
  (PS 5.1 读无 BOM 的中文注释会吞掉下一行代码);机器可检的判据行一律 ASCII,
  因为 PS 5.1 的输出是控制台代码页。回归:`tools/test_tsf_register.py`(10 条)。

- **音频回调里的分配**(T6.3)—— 采集回调每次都新开重采样缓冲,每一帧还要
  `collect()` 一个新 `Vec`。实时线程上分配迟早抖动,而这条路上没有"看起来还行"可依赖。
  修法:重采样 scratch 复用 + **帧缓冲池**(下游用完 `recycle` 还回来),另加三个计数器
  把判据做成可机检(`帧池 出N 未命中N 复用N 回收失败N`,每个 T 行都打)。
  实测(真麦、私有桌面、4 句):出帧 382 时未命中 **2**、复用 **380/382 = 99.5%**、
  回收失败 0;**改之前是 46→83→121→158 线性涨** —— 生产路径上有**三处**下游只取不还
  (录音主循环、空闲期两处"排堆积"),只跑单测或 `probe` 都看不见。
  回归:`tools/test_frame_pool.py` + `audio::tests` 两条;音质不回归用"组帧值 vs 独立
  重采样器逐样本比对"钉住。

- **定稿之后迟到的 streaming 仍会改掉屏幕上那句话** —— 2026-10-31 用假侧车把真实
  `Msg` 序列喂进真 worker 时抓到的:`stage` 会在 finish 之后先回 Idle,但用户**一松手**
  又进尾巴阶段,尾巴期内到达的迟到 streaming 帧就照样打字 —— 屏幕上是
  「你好世界」被改成「迟到的一帧」。修法:一句 finish 定稿后打一个 `finalized` 标记,
  这一句的 streaming 一律不认,直到下一次按下(丢弃动作会留一行日志,
  「为什么这句没上屏」有据可查)。
  验证:`tools/test_race_guards.py`(假侧车 + 私有桌面 + 真注入,两条判据全过)。

- **消息通道的退格改错了地方(经典控件)** —— 2026-10-31 在私有桌面靶子上量出来的:
  `ime_wmchar` 模式下,退格用的是 `PostMessage(WM_KEYDOWN/UP, VK_BACK)`。实测
  **经典 `Edit` 根本不处理这条 posted 按键** —— 关掉应用自己的 `TranslateMessage`
  之后退格一次都不生效;而所有正常程序都开着 `TranslateMessage`,于是真正执行删除的是
  **应用把这条按键翻译出来的 `WM_CHAR(0x08)`**,那条消息会被排到"我们随后补打的字符"
  **之后**:屏幕上删掉的是**句尾**,不是该删的那几个字。
  (真机表现:一句被回头改写的话,末尾少几个字、错字还留着。)
  修法:**按控件类分退格风味**,判据来自新探针 `tools/probe_backspace_flavor.py`:

  | 控件类 | 投 `WM_KEYDOWN/UP` | 投 `WM_CHAR(0x08)` |
  |---|---|---|
  | 经典 `Edit` | 无效 | **有效** ← 用这条 |
  | `RICHEDIT50W` | **有效** ← 用这条 | 无效 |
  | Qt(`qt*`) | 有效(真机实测) | —— |

  没量过的类**一律维持原行为**(换错风味是可见的丢字,维持现状最坏也只是维持现状)。
  验证:`tools/test_compose_path.py` 六条全过 —— 其中"退格改写"两条覆盖两种风味
  (修之前经典 `Edit` 那条是失败的);`cargo test -p ouuutput-core` 41 passed
  (新增 `inject::tests::backspace_flavor_by_class`)。

### Added

- **句尾自动加空格(托盘「后面自动加空格」,2026-10-31 用户要的)**:和原有的
  「前面自动加空格」成对。背景:用户开着 `punct_mode = space`(标点转空格),
  而**句尾那个标点是被丢掉的**(`今天天气不错。` → `今天天气不错`,没有空格),
  于是下一句一接上来就和上一句粘住 —— 这是个缺,不是特性。现在每条定稿的句子后面
  补**一个**空格;配置键 `trailing_space` + `--trailing-space` / `--no-trailing-space`,
  托盘点一下立刻生效并写回 `ouuutput.conf`,**默认开**。
  三条设计口径(都写进代码注释了):
  1. **空格进同一条算术** —— `injected` = prefix + 正文 + 句尾空格(和前置空格同一个理由:
     只多敲一个空格而不记账,下一帧算公共前缀就会错位、退格数算错)。
  2. **只在定稿时补** —— 流式中间帧不补。带上它,每一帧都要「退掉空格 → 补打新字 →
     再补空格」走一遍,白多一次退格,`WM_CHAR` 那条路上还要白等一次退格沉淀
     (`WMCHAR_BACKSPACE_SETTLE`;写这条时是 40ms,2026-10-31 体检后收到 15ms)。
  3. **只补一个 + 纯数字句不补** —— 结尾已经是空格(标点转空格那条路的尾巴)就不再补;
     整句是一个数字串时(读验证码)前后都不补,理由和前置空格那条一样:要能贴进数字框。
  验证:`cargo test -p ouuutput-core` 31 passed(新增两条:只补一个 / 只在定稿落);
  端到端 `tools/test_trailing_space.ps1`(喂 wav → 合成右 Ctrl → 读回记事本):
  `--trailing-space` 那句落在记事本里是「…频繁的 」(**恰好一个**空格结尾),
  `--no-trailing-space` 是「…频繁的」(没有空格);托盘项用 `tools/test_tray_menu.ps1`
  点两次(16 = 后面自动加空格),`ouuutput.conf` 里 `trailing_space` 跟着 false → true。

- **二遍重打(`twopass`,体检 §6.4)**:可选的高精度模式。流式阶段仍用默认 160ms 档
  (保住手感 —— 首字延迟由模型右上下文决定,实测改变不了),**松键定稿时**用更准的
  480ms 档把这一句**整段重解一遍**覆盖 final。配置键 `twopass = true` +
  `twopass_model_dir`(默认指向仓库里已有的 480ms 档),默认**关**。
  实测收益:`TODAY AFTER TOMORROW` → `THE DAY AFTER TOMORROW`、`时态先上去` → `时态写上去`、
  补回 160ms 档丢掉的语气词;代价:10 秒语音约 **+0.7~1.0s**(≈80~100ms/秒音频)。
  二遍模型**只在启动时加载**(不传 `--twopass` 完全不加载,不拖慢启动);
  任何一步失败都安静降级回流式结果,绝不丢句。**VAD 自动断句不走二遍**
  (那时用户还在说,同步重解会卡住音频回路)。

### Changed

- **英文默认改成小写(2026-10-31,用户口径)**:用户原话「我现在为止出现过的所有英文几乎全应该是
  小写的」——而本仓库默认模型的词表里**只有大写字母**(实测 tokens.txt:纯字母 token 231 个,
  全大写开头,小写零个),所以吐出来的英文必然全是大写。现在 `tools/textfix.py` 的口径:
  1. **全大写 → 小写**(默认);
  2. **技术缩写**(`KEEP_UPPER`:AI / API / VPS / GPU / MP ...)→ 保持全大写;
  3. **专有名词 / 品牌**(`PROPER`:GITHUB→GitHub、PYTHON→Python、MACOS→macOS ...)→ 还原规范写法;
  4. **名字.后缀**:顶级域名整段小写(`SAAAI.COM` → `saaai.com`),文件后缀只小写后缀、
     名字那截保持原样(`AGENTS.MD` → `AGENTS.md`,因为仓库里就是这么写的);
  5. 已经是混合大小写的词 → 不动(人写的文本别改)。
  `KEEP_UPPER` / `PROPER` 是**数据**,改口径不用改代码。
  验证:31880 条历史 `[raw]` 全量回放,2278 条输出变化,**其中非大小写变化 0 条**
  (不变量:变化前后 `lower()` 相等);模块自测 38/38。

### Fixed

- **英文与数字混说时,汉字数字不转、域名里的「点」不转(2026-10-31,用户实测)**:
  用户原话的例子(`logs/ouuutput-20261030-223101.log` 里逐句都有 `[raw]` 对照):
  `MP 四`→该是 `MP4`、`V 二版本`→`V2版本`、`MP 三`→`MP3`、`AGENTS 点 M D`→`AGENTS.md`、
  `S A A A I 点 COM`→`saaaai.com`。两条新规则,判据都收得很窄:
  1. **拉丁词(可隔一个空格)+ 1~4 位汉字数字 → 阿拉伯数字并去掉空格**。
     只有「不是常见英文词」的词才认(借 `textfix.COMMON_WORDS`:与那边「只动白名单」同一条原则),
     且数字后面**要么不是汉字,要么是版本类字**(版/区/代/期/号/系/列/星/档/成/折/层/楼/届)。
     所以 `MP`/`V`/`GPT` 会转,而 `hello world 一二三`、`跟我们 OMP 一样`、`OMP 一下` 一个字都不动。
  2. **「点」夹在 ASCII 之间(右边必须是字母)→ `.`**;点后面那截若在文件后缀 / 顶级域名白名单里
     (`md/txt/com/cn/…`)则小写。`三点五`→`3.5`、`三点十五分`→`3点15分` 由既有的小数点/时刻规则先跑,
     不受影响(它们的右边是数字)。
  验证:三个模块 selftest(`itn.py` 54/54、`repair.py` 30/30、`_selftest_textfix.py` 34/34);
  **全语料回放** —— 125 个会话日志里 31671 条去重 `[raw]` 走新旧两条流水线对比,
  只有 145 条输出变化,逐类核对全是这次的意图(数字 137 + 「点」3 + 重复字救回 31 条中的其余);
  顺手抓到并修掉一个假阳性(`OMP 一样` → `OMP1样`)。

- **说重复的字会被吞(2026-10-31,用户实测)**:`AAAA` → `A`、`saaaai` → `sai`、
  `1000000` → `10`、「等等等」→「等」。根因是 `tools/repair.py` 的「同一个字连续 ≥3 次 → 1 个」
  对**所有**字符生效。翻 125 个会话日志:真实出现过的 3 连**全是用户在说话**
  (等等等×25、喂喂喂×6、来来来×5),而模型打转是 4 连以上。改法:
  **拉丁字母/数字/标点一个字都不动**;中文 4 连以上才压(笑声压到 2 个),3 连保留;
  2 连的「不叠字」表(识别别→识别)照旧。回归见上面的全语料回放。

- **缩写被切碎:`S A A A I` → `SAA AI`(2026-10-31,用户实测「四个 A 会漏字」)**:
  `textfix.merge_spaced_terms` 里 `KNOWN_TERMS` 是用**裸子串替换**做的(`t.replace('A I','AI')`),
  长串尾巴上的 `A I` 被单独命中 → 剩下的字母组再也收不拢。改成**带边界保护的整组匹配**
  (左边不能是「字母+空格」、右边不能是「(空格)字母」),并让字母组末尾那个字母允许带数字
  (`M P 四` → ITN 并成 `M P4` 之后还能收成 `MP4`)。

- **全链路体检修复批次(2026-10-31,`docs/AUDIT-2026-10-31.md` 的落地)**:
  对整条链路做了一次全量体检(链路正确性 / 安全面 / 性能 / 文本层 / 模型选型五个面),
  以下是这一轮改掉的东西。每条都在体检报告里对应一节,含实测证据。

  **🔴 应急自救功能完全失效(体检 §1)** —— `hotkey.rs` 的 `INPUT` 只有 **32 字节**,
  而 Win32 x64 要求 **40**(必须按含 `MOUSEINPUT` 的完整联合算)。`SendInput` 因此
  **每次都返回 0 / `ERROR_INVALID_PARAMETER`**(实测验证),而返回值被丢弃,所以失败无声;
  更糟的是 `panic_release()` 只补发 14 个**键盘**键,**完全没有鼠标 X1/X2/中键的抬起** ——
  而用户的热键就是 `mousex1`,卡键时唯一自救手段「托盘 → 释放卡住的键」等于什么都没做。
  现在:补全联合并加**编译期断言**钉死 40;`SendInput` 返回值检查并报错一次;
  补发中键 + X1 + X2 抬起;补发**先卸钩子再注入**(被钩子吃掉的事件不进系统按键状态机,
  否则注入的抬起当场被自己的钩子吞掉);另加每拍失同步自愈 `heal_stuck_trigger()`
  (「系统认为还按着、我们并没在按」→ 补一发抬起,带 20 拍冷却)。

  **🟠 sidecar 挂了没人知道(体检 §2)** —— `let _ = side.send_audio(...)` 到处丢错,
  `try_wait()` 只在 `Drop` 里用,Python 一侧死掉后表现为「按住热键、灯亮着、说话,一个字都不出,
  没有任何提示」,只能手动重启。现在:worker 每拍查子进程存活 + 连续 3 帧写失败判死 →
  控制台 + 会话日志 + 托盘气泡提示,丢弃本句与采集会话,下次按下热键原地重启。

  **🟠 文本层会把用户原话改错(体检 §3)** —— 四条规则实测复现并修掉:
  `两千五百六十七元` → `两1567元`(量词回退到后缀起点)、`十二点零五分` → `十2.05分`
  (时刻被小数规则抢先)、`一元二次方程` → `1元二次方程`、`PPT 一` → `PPT1`(白名单被空格绕过);
  大小写表补常用缩写(`NASA 的报告` 不再变 `nasa 的报告`,`VS CODE` → `VS Code`);
  `妈妈妈妈` 不再被压成 `妈`。改完做了 **32493 条历史 `[raw]` 全量回放**,只有 7 条变化,
  且逐条核对都在意图内。

  **🟠 安全面三条(体检 §4)** —— 托盘「显示日志」原来用 `cmd /c start "" <路径>`,
  路径里的 `&` 等 shell 元字符可造成命令注入 → 改用 `ShellExecuteW`,不经过任何 shell;
  启动 sidecar 原来用裸 `python`,依赖 Windows 搜索顺序(**当前目录优先**)→ 改成只认
  绝对路径候选并逐个 `--version` 实测,找不到就明确报错(便携版写进 `OUUUTPUT_PYTHON` 的绝对路径
  仍然优先);按住热键说话途中切窗口会让后半句打进**新**窗口 → 新增焦点守卫
  (默认开,`focus_guard = false` / `--no-focus-guard` 可关):上屏前复核前台窗口,
  不一致就中止本句注入并记一笔。托盘切换里两处 `Box::leak` 的永久泄漏也清掉了。

  **🟡 性能(体检 §5)** —— 边缘光/悬浮球原来**每 16ms 就把整屏 33MB 画布清零 + 整屏
  `UpdateLayeredWindow`**(≈17ms/帧,录音时吃满约一个逻辑核,还在跟 ASR 抢 CPU):
  清零改成**脏矩形**(只清上一帧∪本帧真正画过的区域),悬浮球改成**按波形变化门控重画**。
  另外 `WM_CHAR` 退格沉淀 40ms → **15ms**(实测阈值是 10ms,40ms 是四倍余量);
  worker 的 `try_recv` + 固定 `sleep(4ms/8ms)` 轮询改成 `recv_timeout` 等帧即醒;
  sidecar 子进程提 `ABOVE_NORMAL`、overlay 线程降 `BELOW_NORMAL`。

  **🟡 sidecar 与文本层其它(体检 §7)** —— 被节流吃掉的那一版 partial 原来**永久丢失**
  (不是延后),现在只在实际渲染后才更新 `last_raw`;VAD 自动断句后不再复用上一句的流
  (per-stream 热词偏置现在会跟新句);4 处裸 `print(file=sys.stderr)`(句柄失效会抛
  `OSError` → 外层捕获 → **取消整段**)改走会吞异常的 `note()`;外层异常加同类 1s 限流 +
  错误计数进 `ready`/`partial`。

  **⚠️ 同一轮里被推翻的一条**:标点模型原本被改成「500ms 节拍 + 前缀复用」以省 CPU,
  **当天就按用户反馈改回来了**(现在是每一拍都整句重算,和 2026-10-30 之前一致)。
  实测依据(同一段 8.8s 中英混说音频,各测 3 次,稳定复现):
  标点模型会在**句中**插一笔(那例是在第 11 个字后面插了个「?」),插一笔会让后面
  **整条尾巴位移**,目标窗口上只能退格重打整条尾巴 —— 而重打的长度 = 插入点之后的尾巴长度。
  **越晚插越贵**:500ms 节拍下退格 **24 次**,每拍重算下退格 **15 次**(省 38%),
  而节拍省下的 CPU 只有几十毫秒/句(约 0.5% 单核)。用户看到的就是「回退后重新输入有点慢」,
  根因就在这里。

  **`--no-stream` 从死代码改成能用的功能** —— 它以前在 `finalize()` 里直接 `return`,
  真实效果是「选了它一个字都不会上屏」,帮助文本也如实写着「当前不可用」。
  现在流式阶段不打字、**松手定稿时整句一次性打字**。⚠️ 拿它当「别碰当前窗口」用的四个回归脚本
  (`test_ctx_bias` / `test_interrupt` / `test_tail` / `test_tail_up`)已改用 `--dry-run`。

## [0.2.5] - 2026-10-30

### Fixed

- **微信里说英文整句被吞(2026-10-30)**:现象是「在微信聊天框说话,只要带英文,那个词就没了;
  相同的话在终端里一个字都不少」。两条独立成因,都在这轮修掉:
  1. **配置把 auto 兜底顺手关了**(真正让用户天天踩到的那条)。`ime_wmchar = pebrel` 这条
     策略原来的语义是「名单里走 Pebrel 控制面,**名单外一律退回键盘注入**」;而键盘注入在
     挂着输入法的窗口上正是坏的那条路 —— 于是微信里的英文又被水杉输入法收进候选框
     (用户截图:`O'K` → 候选 `哦*/欧*/噢*`)。现在**名单形式一律是「覆盖」而不是「开关」**:
     名单只改名单里那几个程序怎么走,名单外的窗口继续按 `auto` 判(`off:` / `on:` /
     `nostream:` / `pebrel:` 四种写法统一到这条规则)。
  2. **`auto` 的判据漏了 Qt 窗口**。原来只认「经典文本控件」(类名带 `Edit`),而微信 4.x 是
     `Weixin.exe` / `Qt51514QWindowIcon`(自绘输入框)。真机实测(同一条路径、同一个窗口):
     `SendInput` + `KEYEVENTF_UNICODE` 打 `helloTOKENabc` → 输入框**一个字符都没有**;
     `PostMessage(WM_CHAR)` 打同一串 → 逐字落地 `helloTOKENabc`;
     `PostMessage(WM_KEYDOWN/UP, VK_BACK)` ×3 → `helloTOKEN`(退格认);中文混英文一字不差。
     `class_needs_message_channel()` 现在 = `*edit*` **或** `qt*`,两者都有真机证据才写进去
     (换通道本身有代价,没量过的窗口不动)。
  验收:整条语音链路(`run --feed` + 右 Ctrl)真机日志打出
  `[ouuutput] 上屏改用 WM_CHAR:消息通道(流式)Qt51514QWindowIcon`;`injectprobe` 在微信窗口上
  用生产代码写完再读回,输入框内容与记账逐字一致(`" helloTOKEN混排OK"`)。
  取证工具:`tools/probe_wechat_inject.py`(三条通道对比 + 生产代码 drive)、
  `crates/ouuutput-core/examples/injectprobe.rs`(按策略决定模式并真打一遍)、
  `tools/make_test_wav.ps1`(合成「中文夹英文单词」的素材)。

- **读验证码时说一串数字,出来的是汉字数字、两边还带空格(2026-10-30,用户报的第二条)**:
  现象是「说一串数字,全部都是大写的中文数字,比如 一二三四五;我期望 12345,并且两边不要
  有空格 —— 有时候是输入验证码用的,我想直接读出来能贴上去」。四处小毛病,一个个查掉:
  1. **ITN 不带「逐位读法」**。`tools/itn.py` 的规则是「宁可少改不可改错」:只有日期/时刻/
     百分比/金额/量词这些强格式才转,整句 `一二三四五` 一个字都不动(2026-10-28 的用例里
     甚至明确钉着 `('hello world 一二三','hello world 一二三')`)。现在补两条:
     **整句就是一个数字串**(`whole_digits`,≥2 字,含 `幺`=1、保留前导零)时逐位转
     `12345`;夹在句子中间的则要**提示词**(`验证码/密码/编号/号码/电话/身份证号/车牌…`)
     才转(「验证码是一二三四五」→「验证码是12345」)。熟语保护照旧先跑:整句的
     「一五一十」变成占位符,不会被当号码;含「十」的 `一二三四五六七八九十` 也不是号码。
  2. **标点模型给纯数字句补了句号**。ITN 转完是 `12345`,标点模型再补一个「。」,
     而纯数字没有 CJK 字符,`polish` 又会按英文排版把它变成 `.` → 屏幕上是 `12345.`。
     现在整句是数字串时**跳过标点模型**(读号码本来不是句子,断句信息没有价值)。
  3. **句尾那个空格**。开「标点转空格」时句末「。」会变成空格并留到定稿(上屏 `12345 `);
     现在渲染末尾统一 `rstrip()`(句尾空格下一帧还要重算,本来就不该显示)。
  4. **前置空格**:「整句一个数字串」时不补 —— 用户要「直接贴」,前面多一个空格就贴不进
     数字框。规则放在 `StreamWriter::want()`(`is_bare_number`,只看 ASCII 数字:汉字数字
     已经在 ITN 那一步转掉了),流式第一帧只有一位数字时也不补(否则会先补再退格闪一下)。
  验证:`tools/test_digits.ps1`(真机记事本,光标前放 `X`):纯数字句读回**正好** `X12345`
  (左无空格、右无空格、数字已转换);正控普通中文句仍是 `X ` + 文本(补空格那条功能没被改坏)。
  `tools/itn.py` 自测 41/41(新增 9 条纯数字/提示词/熟语用例)。已知限制:夹在句子中间、
  又没有提示词的数字串**故意不转**(「他数了一遍一二三四五」保持原样)—— 猜错一次就是把
  用户的话改坏,宁可让他带上「验证码」这类词。

- **消息通道里「退格之后紧跟的那个字符被吞」(2026-10-30,用户实测报的第三条)**:
  微信里读 `我的验证码是903721`,屏幕上少一个字符变成 `我的验证码是03721`;同一句在终端里正常。
  会话日志显示**我们打出去的文本是完整的**(`F ... 我的验证码是903721`),所以丢在目标程序那一侧。
  真机对照实验(`tools/probe_wmchar_backspace.py`,5 次一组):

  | 退格到下一个字符的间隔 | 读回正确 |
  |---|---|
  | 0ms(同批消息) | **0/5** |
  | 10 / 20 / 30 / 50 / 100 / 200ms | 5/5 |

  机制:`PostMessage(WM_KEYDOWN/UP, VK_BACK)` 之后**同一批**投出去的字符,会被 Qt(微信 4.x /
  Qt 5.15)当成本次按键产生的字符丢掉。这不是 lParam 的问题(四组写法都试过:`lParam=0`、
  带扫描码、只带重复次数、`WM_IME_CHAR`,各 10/10 全对)。
  修法:`update` / `finalize` 共用的 `backspace_then_type()` —— 消息通道下退格与补打之间停
  `WMCHAR_BACKSPACE_SETTLE = 40ms`(实测阈值 10ms,取四倍余量;真实语料里只有约 5% 的帧会
  走到「退格 + 补打」,40ms 看不出来)。键盘注入那条路不受影响,不加延迟。
  验证:同一个 wav(`tools/make_test_wav.ps1 -Zh "我的验证码是九零三七二一"`)走完整链路打进
  微信输入框,**修前 2/3 读回 `我的验证码是03721`(复现用户原报)**,修后与记账文本逐字一致。

### Added

- **`examples/injectprobe`(2026-10-30)**:上屏方式真机探针 —— 按窗口标题抢前台 → 读
  `target_key_mode` 的决定 → 用生产代码那条路把一段文本流式打出去(含一次退格)→ 打印记账。
  单测只能钉住纯函数那一半(哪类窗口该换通道),这条负责回答「这个窗口上换了没有、字落没落」。
  它就是这轮定位微信那条用的工具;顺带把 `inject::focused_window()` 暴露出来给探针用。
- **`tools/probe_wechat_inject.py`(2026-10-30)**:自绘输入框的上屏取证脚本。三条通道
  (`SendInput` / `WM_CHAR` / `WM_KEYDOWN+VK_BACK`)打同一串字再读回输入框;读回走
  Ctrl+A/Ctrl+C + 剪贴板(自绘输入框答不上 `WM_GETTEXT`),读前按 Esc 收输入法组字串、
  读后按 End 收起选择,剪贴板用完还原。
- **`tools/make_test_wav.ps1`(2026-10-30)**:SAPI 合成「中文 + 英文单词」的 16k 单声道 WAV。
  模型自带的 `test_wavs` 里没有这类素材,而「说到英文整句没了」的回归必须有英文音频。
- **`tools/probe_wmchar_backspace.py`(2026-10-30)**:消息通道「退格之后那个字符被吞」的
  定标工具 —— 往前台窗口的输入框里按不同间隔打「N 个退格 + 一段字」再读回比对,
  一眼看出阈值在哪(实测 0ms 必丢、10ms 起全对),调 `WMCHAR_BACKSPACE_SETTLE` 前先跑它。
  只发窗口消息,不发合成按键;文档头写明红线与安全口径(用 `OUUUTPUT_DIAG_AUTOSTART` 触发热键)。

## [0.2.4] - 2026-10-30

### Fixed

- **「每说一句留一块 32 MB」的内存泄漏(2026-10-30)**:现象是 ouuutput.exe 的私有提交
  每说一句涨一块 32 MiB(4K 下正好 2^25 字节),半天 2 GB+,最终吃光整机提交额度 →
  DWM `STATUS_FATAL_MEMORY_EXHAUSTION` → 全屏黑 + 程序闪退(用户侧表现为"pebrel 闪退")。
  ETW(VirtualAllocation)抓到的那次分配栈是 `win32u(分层窗口更新) → dxcore → d3d11 →
  nvwgf2umx(NVIDIA UMD) → DXGKRNL`,即 **D2D/驱动侧的设备资源**,不是我们自己的分配点。
  受控实验(同一进程内自跑:`run --feed <wav> --feed-restart --dry-run` + 自动热键,
  每轮 100-150 秒):`--overlay-mode off` → 0 块;`--overlay-mode bar` → 0 块;
  边缘光只画纯色矩形(无渐变、无图层)→ 0 块;完整绘制但跳过 `PushLayer` → 每句一块;
  完整绘制但用纯色刷顶替色彩刷 → 每句一块。
  ⇒ 元凶是**边缘光每帧新建渐变刷**(设备侧资源池按 32 MiB 段增长、只增不减);另有
  `d2d_paint_edge` 把 `fbrush.clone()` 塞进 `ManuallyDrop` —— 那份 COM 引用**永远没有
  Release**(每边每帧一个)。修法:
  1. 新增 `EdgeBrushes`:4 条边的色带刷 + 蒙版刷 + 图层**只建一次**;「流动」改成平移渐变
     几何、「亮度」改成 `SetOpacity` → **每帧零资源创建**(顺带省掉每帧的 DIB/BindDC 抖动);
  2. 图层参数里的 `opacityBrush` 改成 `from_raw` **借用**(不加引用,`ManuallyDrop` 也不释放它);
  3. 画布按屏幕尺寸常驻复用、窗口只在启动时摆一次、显隐只用 alpha
     (`WS_EX_TRANSPARENT` 保证全屏透明层不吃鼠标点击)。
  **实测:19 句 0 块**(修前 18 句 16 块)。复现口径留在仓库里:`run --feed <wav>
  --feed-restart --dry-run` + `OUUUTPUT_DIAG_AUTOSTART=<ms>`,或
  `overlay-demo --mode sentence --cycles N`。

### Added

- **`run --dry-run`(2026-10-30)**:`run` 也支持演练模式 —— 走完全相同的链路但一个字都不上屏;
  配合 `--feed <wav> --feed-restart` 就能在不需要麦克风、也不打扰当前焦点窗口的前提下
  离线复现整条按句路径。另有环境变量 `OUUUTPUT_DIAG_AUTOSTART=<ms>`(默认关闭)自动反复
  "按下热键 → 松开",用于无人值守跑这条链路。
- **`overlay-demo --cycles N`(2026-10-30)**:把一轮悬浮层生命周期重复 N 次。内存泄漏只有在
  **同一个进程里反复走同一条路径**时才看得见(短命进程一退就全回收);`--mode sentence`
  复刻"边缘光 → 细条"的真实生命周期 —— 当初就是靠它定位上面那条泄漏的。


- **Pebrel 组合态上屏(2026-10-28)**:新增 `ime_wmchar = pebrel` —— 对 Pebrel 一个按键
  都不发,整句先放进它自己的**组合态缓冲层**(`pane.compose`,和输入法 preedit 同一条
  渲染路径),每帧整体改写,定稿时才一次性提交进 PTY。这条路的动因是真机语料:1372 帧里
  94.8% 只是往后加,5% 会回头改中间的词、0.2% 会变短 —— 「边说边改」是常态而不是边角,
  而按键那条路只能退格补打,中间态会真的落进终端和它的历史里。
  实现:本仓 `crates/ouuutput-core/src/pebrel.rs`(客户端,自己发现 `runtime.port`)+
  `inject.rs` 的 `KeyMode::Pebrel`(`整体替换`而不是退格算术);Pebrel 侧新增
  `pane.compose` 协议方法(那半个补丁在它自己的仓库里)。
  边界:只发现端点、只写前台那个 Pebrel 进程、SSH pane 照旧拒绝本地内容;Pebrel 没起、
  没焦点或版本不带这个方法时,错误写进日志,不会静默降级成键盘注入。

### Changed

- **语音前端归一(2026-10-28)**:侧键语音只跑 ouuutput 原生路径(`hotkey = mousex1` +
  本仓 `tools/asr_sidecar.py`)。原先叠在上面的那层前端(水杉输入法的 TSF 行内预编辑 /
  TSF 上屏 + `tools/ouuutput_doubao_proxy.py` 代理 + `tools/x1_to_ralt.ps1` 的 X1→右Alt 映射)
  已退役:`ouuutput_doubao_proxy.py` 不再接线,水杉侧 `voice_input = false`、`hotkey_ralt = false`、
  `asr_endpoint` 还原为默认。动因与机制见 `docs/TROUBLESHOOTING.md` §5.1(X1 闩锁事故)与 §10。
  代价(已知):原生路径只会 `SendInput` 上屏,没有 TSF,管理员权限窗口仍打不进字(路线图 M3)。

### Fixed

- **输入法把注入的英文字母收走,表现为「一说英文它就弹出候选面板、字全没了」(2026-10-28)**:
  目标窗口所在线程挂着中文/日文输入法(本机是水杉输入法,微软拼音/MS-IME 同理)时,
  `SendInput` 注入的字母**会被输入法当成自己的输入** —— 落进组字串、弹出候选面板,
  程序一个字都收不到;而中文汉字不受影响(输入法不吃非字母),所以只有英文这一路坏掉,
  中文听写一直正常。实测(`tools/probe_ime_inject.py`,经典文本控件):25 个字母注入后 **0 个**进入程序,
  同一窗口注入 4 个汉字 **4 个**落地;换成真实 VK 字母更糟 —— 会被当拼音上屏成中文。
  输入法的状态**读不到也改不了**:跨进程 `ImmGetContext(目标窗口)` 返回 `NULL`;
  把窗口切到别的键盘布局(`WM_INPUTLANGCHANGEREQUEST`)、改 IMM32 的 open/conversion
  状态,输入法照样把字母收走。
  现在多一条上屏路:`PostMessage(WM_CHAR)`。消息不经过键盘那条链,输入法看不到它,
  实测**无焦点也能完整落字、`WM_CHAR(0x08)` 退格有效**(`tools/probe_ime_inject.py` 自带这条自检)。配置 `ime_wmchar`:
  `auto`(默认)= 只在「目标线程挂着输入法 **且** 焦点是经典文本控件(Edit/RichEdit)」
  时自动换(这一类的失败与修复都已实测);`on` = 到处都换;`off` = 老行为;
  还能挂名单只对某个程序生效(`on:pebrel.exe` —— 试新路子时最安全)。
  每句开始时重判一次,
  换路时打一行 `[ouuutput] 上屏改用 WM_CHAR:…`。
  消息通道的规则是**整段一条路**:字符走 `PostMessage(WM_CHAR)`,退格走
  `PostMessage(WM_KEYDOWN/UP, VK_BACK)`(退格在 GUI 程序里走的是按键那条路,终端收到
  按键才给 pty 发 DEL;`WM_CHAR(0x08)` 只有经典控件当删除用)。两种消息进的是同一个
  队列,「退格 + 补打」的先后顺序因此有保证 —— **流式照旧逐帧上屏**。
  两条真机教训写在前面:①一半消息一半键盘(SendInput)发时,顺序没有保证,字母会被
  插到汉字中间(真机:`说到TOKEN` → `说TO到 说TOKE到N`);②消息里的退格用错了消息,
  自绘终端忽略删除而插入照常,屏幕就成了同一句反复叠加。所以不混通道、退格用按键消息。
  真机 1375 句统计:94.8% 的定稿只是「上一帧往后加」,5% 会中途改口(那 5% 需要退格),
  所以退格必须能用,不能靠「整句一次」绕开。
  兜底:某些程序连消息退格都不认时,把该程序换成 `ime_wmchar = nostream:<exe>` ——
  整句在定稿时一次投递(不流式,松手才出字),不需要退格也就没有偏差。
  ⚠️ 已知未覆盖:`WM_KEYDOWN` 让自绘终端退格这一条,机构上在经典控件验过(能删),
  GPUI 终端上还没有独立验证(需要真机试);那边
  **彻底解法是 TSF 上屏(路线图 M3)**,TSF 不经过键盘,输入法碰不到。
- **标点模型吃掉正文,表现为「说到英文整句被跳过 / 全删掉」(2026-10-28)**:
  `render()` 原来无条件采信 CT-Transformer 的返回值,而这个模型会**偶发只回前一小段**。
  实测 `我理解不了的你怎么报错了我现在就在 OPEN CODE 里面你居然跟我说必须用 OPEN CODE
  才能用免费模型我现`(59 字)只回 `我理解不了的,你怎么报错了?`(14 字);**只差一个字的
  邻居输入(58 字、60 字)又完全正常** —— 是英文单词把 token 数顶到了某个边界上,所以
  「说到英文」才踩得到。识别原文(`[raw]`)一直是完整的,缺的是渲染结果,而下游上屏器
  只看到「文本变短了」,就按差值退格 —— 用户看到的就是那一句被跳过、被删掉。
  真实日志里已经发生过多次(`logs/ouuutput-20261017-185340.log:1042` 58→13 字、
  `logs/ouuutput-20261028-074200.log:2658` 67→59 字)。现在改为 `punctuate_guarded()`:
  每次跑完标点都验一遍「正文指纹」,模型只要动了正文就**整句退回未加标点的文本**
  (与热词同一条原则:加分项绝不许吃正文),并在 stderr 留一行说明。
  回归测试:`tools/test_punct_guard.py`(4 条真实日志原文,修之前分别丢 39 / 10 / 7 / 3 字)。
- 上屏器安全阀放弃修正时,**记账跑到屏幕前面**:`finalize` 在改动超过 32 字时整笔放弃,
  但顺手把 `injected` 改成了新文本 —— 记账说屏幕上是新的、屏幕上其实还是旧的,之后每次
  退格都是照「屏幕上有这些字」算的,算出来就会删掉用户真正的文字。
  现在放弃时屏幕与记账都不动。真机日志统计:1432 句里有 3 句走到这条路(差值 38~79 字)。
  回归测试:`cargo test -p ouuutput-core` 的 `giveup_keeps_bookkeeping_on_screen`。
- sidecar 收尾丢尾巴:`pump()` 每轮最多解 4 帧的限量以前也套在 `finish` 和 VAD
  endpoint 上,解码一旦落后(长句、机器忙),定稿时 `get_result()` 拿到的就是
  没喂完的音频,最后一个词消失。收尾改为一次解完(`drain_all`),并在 `final`
  里报告 `tail_chunks`(定稿时补解了多少帧)。回归测试:`tools/test_tail_drain.py`。
- 识别器静默死掉导致「有波形、没文字」:sidecar 子进程退出后代理并不知情,照样
  收音频,每段会话只在日志里留一行 `session error: OSError(22, 'Invalid argument')`
  ——侧键、波形、提示音一切正常,却永远不出字(2026-10-25 真机上从 11:42 第一次
  静默失败到 14:37 重启,坏了近 3 小时)。
  现在:`Sidecar` 以 stdout EOF 判定存活,子进程一死立刻唤醒等待者并报
  `exited (code=N)`(Windows 异常码同时给十六进制,如 `-1073741819 (0xC0000005)`);
  代理带看门狗,发现死了立即换新的(加载约 7 秒),会话开头会等它回来再说话;
  子进程 stderr 从此写 `%TEMP%\ouuutput_sidecar.log`(以前是 DEVNULL,所以死因
  无迹可查),启动时模型加载失败也留日志再退出。回归测试:
  `tools/test_proxy_respawn.py`。

### Added

- `tools/ouuutput_doubao_proxy.py`:日志带时间戳,每段会话写一行汇总
  (`audio_ms / pkts / tail_bytes / tail_chunks / first_audio / speech_span / pad / finish / listen / dump_ms`),
  新增 `--dump-dir` 存下每段原始音频 + 最终文本(文件名带 `live/dump/t` 元信息,
  60 秒上限截断或现场无文本时离线比对会标 SKIP / NOTE,不会误判成丢尾巴)。
- `tools/probe_tail.py`、`tools/probe_tail_oracle.py`:按真实协议重放音频 / 离线比对
  某段会话的「现场文本 vs 整段重放文本」,用来判定尾巴是丢在识别链路还是丢在音频里。
- `tools/asr_sidecar.py`:`OUUUTPUT_PUMP_DEBUG=1` 时发 `dbg` 事件(每轮解了几帧、
  还剩没解完的帧),给探针判断积压用;不设这个变量时不发 `dbg`,除每轮一次
  环境变量查询外没有额外开销,解码结果与耗时不受影响。
- `tools/test_proxy_respawn.py` + `tools/stub_sidecar.py`:假识别器(同一套 JSON
  协议、不加载模型)用来验证「识别器死了,代理会自己换一个,并在日志里说清
  死因」,3 秒跑完,不碰真模型、不占 19000 端口。

## [0.2.3] - 2026-10-20

### Added

- `LICENSE`（MIT）与第三方组件 / 模型许可清单 `THIRD_PARTY_NOTICES.md`。
- `README.en.md`（英文摘要）、`CONTRIBUTING.md`、`SECURITY.md`、`.github/` 仓库模板。
- `scripts/fetch_models.ps1`：按需下载默认 ASR 与标点模型到 `models/`（不覆盖已有目录）。
- `requirements.txt`：声明 sidecar 的 Python 依赖。
- `ouuutput.conf.example`、`hotwords.example.txt`、`.cargo/config.toml.example`、
  `rust-toolchain.example.toml`：可直接复制的示例配置。

### Changed

- `README.md` 面向公开用户重写：补齐安装 / 系统要求 / 隐私 / License 章节，
  按实际实现修正默认值（热键 `rightctrl`、`toggle = false`、`rule2` 默认 15 秒、
  悬浮默认屏幕边缘光）、补全命令行子命令与开关表。
- 文档中的平台、许可、构建步骤以「克隆后即可构建」为准，不再依赖任何单机环境。

### Fixed

- 托盘图标在 Explorer 重启后永久消失（进程还在、语音输入一切正常，但任务栏里再也
  找不到它）：托盘线程此前只在启动时 `NIM_ADD` 一次，也不处理系统的 `TaskbarCreated`
  广播。现在收到广播就重新注册图标。
- 重新构建后双击快捷方式仍跑着旧进程：单实例锁此前让第二个实例直接退出，`start.bat`
  的控制台随即关闭，用户看到的只是「没反应」。现在改成**后来者接管**：新实例先请求
  旧实例走托盘退出（正常收尾、sidecar 由 Drop 结束），旧实例没有托盘窗口或赖着不走时
  强制结束（连它的子进程），然后再拿锁启动。任何一次双击都保证跑的是最新二进制，
  且始终只有一个实例。
- Direct2D 设备丢失（GPU 驱动报错 / 睡眠唤醒后的 `nvlddmkm` 错误）后边缘光永久消失：
  渲染目标缓存此前只记录错误、不重建，之后每一帧都画进已失效的设备，DIB 全透明，
  表现为「彩虹边缘光突然没了，但语音输入一切正常」，只能重启。现在 `BindDC` /
  `EndDraw` 任一失败都会丢弃缓存并在下一帧重建，最多丢一帧；同一条错误限流 2 秒。
- 麦克风流断开（设备被拔 / 被独占 / 驱动报错）时按「松手」收尾：淡出边缘光、
  丢弃失效的采集会话，下一次按下热键会重新开麦。修复了无输入时彩虹边缘光
  永久挂在屏幕上（60fps 全屏重绘白烧一个核）、之后每次按下都瞬间断流、
  输入法看起来「彻底卡死」的问题。采集流报过错但没断开时也会主动释放。
- 明确标注 `--no-stream` 未实现（当前传它会不打字），避免被当成可用开关。

### Removed

- 仓库不再跟踪个人配置、热词、日志、模型权重、内部开发记录与构建产物（仅加入
  `.gitignore`，本地文件保留）。

## [0.2.2] - 2026-10-18

### Added

- **悬浮显示三形态 + 边缘光**：细条 / 悬浮球（真实音量波形）/ 屏幕边缘光，四选一互斥
  （含「不显示」），默认屏幕边缘光；边缘光提供 5 种光色（白 / 彩虹 / 暖橙 / 青蓝 / 极光），
  并支持沿屏幕四周流动的彩色光。
- **托盘菜单**：换热键（含鼠标侧键 X1/X2）、标点转空格、英文拆字合并、上下文偏置、
  前置空格、悬浮显示方式与光色、英文小写修复、开机自启、静音断句门槛、释放卡住的键、
  显示日志窗口、退出。开关点击即生效并写回配置。
- **静音断句做成托盘开关**：5 / 10 / 15 / 30 秒 / 不断句，默认 15 秒。
- **`ouuutput release-keys`**：给所有修饰键补发 key-up 的安全网；托盘同款入口。
  配合按键状态闩，进程异常退出后不再留下「按键卡住、键盘失灵」的状态。
- 单实例保护、开机自启、`--log-dir`、`--hide-console` / `--show-console`。
- 新开关：`--punct-mode`、`--merge-terms`、`--fix-case`、`--ctx-bias`、
  `--leading-space`、`--rule1/2/3`、`--edge-tint`、`--ctx-hotwords`、`--python`。
- `tools/_hygiene.ps1`：测试前保存并在结束时还原剪贴板，只清理测试自己启动的进程。

### Changed

- 悬浮条固定到屏幕中下方、任务栏正上方（不再跟随插入符）。
- 默认模型为 160ms 分块的 x-asr 中英流式档。
- 标点在流式阶段保持保守，句尾标点等定稿再落笔。

### Fixed

- **上下文偏置 / 热词表静默失效**：热词从未真正传给识别器；现在按空表/非空表分流，
  并在需要时切到 `modified_beam_search`。
- **悬浮条 DPI 缩放**：高缩放比例下文字过小 —— 改为按窗口 DPI 换算尺寸。
- **长句卡顿**：主循环每轮只取一帧音频，长句时输入队列积压；改为每轮排空可用帧。
- **边缘光卡顿**：重绘频率过低（约 4fps）；改为按帧推进的缓动与流动。
- **边缘光残留**：关闭时留下一块空面板；空文本不再画面板。
- **打断路径吞字**：上一句尾巴未收完就再次按下时，补底噪步骤被跳过；统一走
  `finish_with_pad()`。
- 控制台收起后终端残留窗口。
- 流式上屏的安全阀（`max_backspace`）与空结果保护，避免误删已上屏内容。

## [0.2.1] - 2026-10-16

### Added

- 会话日志 T 行新增**累计丢帧**字段，便于区分「模型没听到」与「音频被丢」。
- 测试脚本统一接 `--log-dir`，不再污染生产日志目录。
- `tools/probe_latency.py` 新增 `--out`，默认写临时目录，不再覆写冻结产物。

### Fixed

- **打断路径补底噪**：尾巴未收完又被按下时，现在与正常路径一致地灌 480ms 底噪，
  最后一个字不再被吞。
- 测试脚本会误杀机器上所有同名进程、并覆盖用户剪贴板的问题（改由 `_hygiene.ps1` 兜底）。

## [0.2.0] - 2026-10-16

### Added

- 自动标点（CT-Transformer int8，中英通用）。
- 阿拉伯数字归一化（ITN）与轻量润色、重复循环修复。
- 热词表（`hotwords.txt`），非空时自动使用 `modified_beam_search`。
- 配置文件 `ouuutput.conf`（`key = value`），命令行优先。
- 悬浮状态条（当时为贴插入符的细条）。
- **松手尾巴**：松手后继续收真音频 → 补底噪 → 定稿；参数
  `tail_ms` / `tail_quiet_ms` / `tail_max_ms` / `tail_pad_ms` / `tail_rms`。
- 会话日志（partial / final / 尾巴三段），`replay`、`render`、`selftest` 子命令。
- 渲染节流 `throttle_ms`（默认 80ms）。

### Changed

- 默认模型从 2023 双语档换成 160ms 分块的中英流式档（旧档在真实中文上会重复打转）。

### Fixed

- 松手即定稿导致末字被吞（尾巴机制接管）。
- 空 final 不再清屏；改动过大时交给 final 处理。

## [0.1.0] - 2026-10

### Added

- 首个可用版本：全局低级键盘钩子取热键、cpal 采集、16kHz 定帧、
  Python sidecar 流式识别（JSON over stdio）、按公共前缀退格重打的逐字上屏。
- `devices` / `record` / `probe` / `run` 子命令，托盘图标与单实例运行。
- 按住热键说话、松开上屏；逐字出字的输入体验在 Windows 上落地。
