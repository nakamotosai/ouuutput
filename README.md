# ouuutput 输入法 —— 低延迟、全本地的语音输入法

**Windows 10/11 x64** · **MIT License** · **Rust 主体 + Python ASR 子进程** · 版本 `0.4.14`

> **0.4.14：新增可选流式语义纠错（`local` / `cloud`）、HUD 云端改写珊瑚红高亮与「贴后云端改写（`post_rewrite = auto`）」——开启云端改写后，说话中仅跑本地修订并实时预览，松手立即将本地稿直投上屏，随后异步在原位分级修订（Edit/RichEdit 核验选区替换，微信/浏览器/桌面端受限退格，仅终端等静默回退 HUD 红色建议）；同时支持 TinyASR 轻量引擎热切换、auto_learn 自动学习及密码框/隐私应用零留痕保护。**
> 说话中在悬浮 HUD 实时展示并修订识别文字（本地修订为琥珀黄、云端改写差异为珊瑚红），同时保留全屏流光/声波/白环动画并始终置顶在终端及应用窗口之上；松手定稿后直接一次性写入原窗口，正常上屏不覆盖系统剪贴板，仅在切窗、手工打断或投递失败时自动复制到剪贴板兜底。[行为说明及离线回归](docs/REVISION-SAFETY.md)

按住热键说话，松开定稿上屏；自带自动标点、阿拉伯数字归一化和热词。
识别与标点默认全部在本机完成，**默认不联网**（仅在用户主动启用 `rewrite_mode = cloud` 时向自配端点请求语义改写；密码框与隐私应用名单永远禁止云端请求）。

```
便携包：直接双击 ouuutput.exe 或 start.bat（源码目录双击 start.bat）
→ 光标放进能打字的窗口（记事本 / 浏览器 / 微信 / 终端 / VSCode）
→ 按住【右 Ctrl】说话，悬浮 HUD 实时显示并修订
→ 松开后整句直接上屏（切窗或打断时自动复制到剪贴板，托盘也可 120 秒内取回）
→ 托盘图标常驻；退出走「右键托盘 → 退出 ouuutput」
```

> 直接双击 `ouuutput.exe` 或 `start.bat` 启动时不会留下黑窗口，托盘图标常驻即表示运行中。
> 想留一个调试窗口，运行 `run.bat` 或 `ouuutput run` 即可；看命令行帮助执行 `ouuutput --help`。

---

## 0. 当前状态(2027-01-01)

| 项 | 值 |
|---|---|
| 版本 | `0.4.14` |
| 发布 | [GitHub Release v0.4.14](https://github.com/nakamotosai/ouuutput/releases/tag/v0.4.14)（Windows x64 便携包与 SHA-256） |
| 官网 | [https://input.ouuut.com/](https://input.ouuut.com/)（下载链接如仍为旧版，请以本次 GitHub Release 为准） |
| 说明 | [上屏行为与离线回归](docs/REVISION-SAFETY.md) · [更新记录](CHANGELOG.md) |

**升级**：先完成本句，在托盘退出旧版。解压完整便携包到新目录，保留旧目录和原配置。仅迁移个人 `ouuutput.conf`、`hotwords.txt` 和 `personal-words.txt` 等，不要混搭旧程序或旧脚本。若路径变化，请在新版托盘确认开机自启项指向新路径。

---

## 1. 它现在能做什么

| 能力 | 状态 |
|---|---|
| 中英混说流式识别（逐字上屏） | ✅ 默认开 |
| 自动标点（，。？！） | ✅ 默认开，中英通用 |
| 阿拉伯数字归一化（「三十四个」→「34个」） | ✅ 默认开 |
| 悬浮显示（4 选 1，默认流光光晕） | ✅ 见 §4 |
| 读号码 / 验证码（整句数字逐位转写：`九零三七二一` → `903721`，两端不加空格、不补标点） | ✅ 默认开 |
| 型号 / 版本 / 域名（`MP 四` → `MP4`、`AGENTS 点 M D` → `AGENTS.md`、`SAAAI 点 COM` → `SAAAI.com`） | ✅ 默认开，见 §10 的边界 |
| 静音计时断句（RMS 能量阈值，非语义 VAD） | ✅ 默认 15 秒，托盘可选 5/10/15/30/不断句 |
| 热词（人名 / 术语 / 缩写） | ✅ 托盘主面板「自定义热词」与可选 `hotwords.txt` |
| 上下文偏置（记住光标前刚打的词） | ✅ 默认开，灵感来自本地输入法的通行做法 |
| 英文拆字合并（`A P I` → `API`）、英文大小写修复 | ✅ 默认开 |
| 标点转空格（中文标点 → 空格，问号保留） | ✅ 托盘 / `--punct-mode space` |
| 配置文件（不用改 bat） | ✅ `ouuutput.conf` |
| 按一下开始 / 再按一下结束 | ✅ `toggle = true`（**默认是按住说话**） |
| 单实例保护 / 托盘常驻 / 开机自启 | ✅ |
| 语义改写 / 自动学习（可选） | ✅ 支持 8105 字拼音热词匹配、本地 CPU / 自配云端改写、HUD 红黄高亮与 `post_rewrite = auto` 贴后异步修订 |
| 纯离线（默认） | ✅ 默认装完不再需要网络（可选云端改写仅在主动配置后触发，密码框/隐私应用禁用） |

**实测数据**（测试机，160ms 模型 + 标点，实时喂帧）：

| 指标 | 实测 |
|---|---|
| 采集帧节奏 | 期望 32ms，实测 p50=30.0ms / max=40.4ms，丢帧 0 |
| 识别吞吐 | RTF 0.063–0.076（远快于实时） |
| 标点 + ITN 渲染 | p50 5.3ms，80 字 21ms（一帧是 32ms） |
| 起说后首个字上屏 | 约 770–860ms（模型 chunk 决定，见 §7） |
| 上屏准确性 | 真注入 Notepad 后逐字读回，与 final 完全一致 |

---

## 2. 系统要求与安装

| 项 | 要求 |
|---|---|
| 系统 | Windows 10 / 11 **x64**（仅此二者；无 ARM64 / macOS / Linux 版本） |
| Rust | 1.91+（`rust-version = "1.91"`）。MSVC 工具链或 `x86_64-pc-windows-gnu` + w64devkit 均可 |
| Python | **3.11+，64 位**。`pip install -r requirements.txt`（`sherpa-onnx` 1.13.4 / `numpy` 2.x） |
| 模型 | GitHub 便携包已含默认中英及标点；从源码运行需自行下载：`powershell -File scripts/fetch_models.ps1` |
| 磁盘 | 约 250 MB（默认 ASR ≈163 MB + 标点 ≈76 MB） |

从零开始：

```powershell
git clone <repo-url> ouuutput
cd ouuutput

# 1) Python 依赖（ASR sidecar 用）
pip install -r requirements.txt

# 2) 拉模型（默认 ASR + 标点；不覆盖已有目录）
powershell -ExecutionPolicy Bypass -File scripts/fetch_models.ps1

# 3) 编译（GNU 工具链示例；用 MSVC 的话见 §9）
build.bat build --release

# 4) 跑起来
start.bat
```

`start.bat` 只是启动编译好的 `ouuutput.exe`，不会留窗口；托盘图标才是它在跑的标志。
想直接看启动参数，在 `target\<triple>\release\` 下跑 `ouuutput.exe run`。

### 配置从哪来

仓库根下的 `ouuutput.conf` **不随仓库分发**（它属于个人偏好）。第一次使用：

```powershell
copy ouuutput.conf.example ouuutput.conf
copy hotwords.example.txt hotwords.txt    # 可选
```

两个文件都不存在时也能跑，所有项走内置默认值。

跑离线打表 / 推理脚本（`tools/bench_*.py`、`tools/probe_stream.py`）另需：
`pip install -r requirements-dev.txt`（只多一个 `soundfile`，运行 ouuutput 本身不需要）。

更多文档：[模型选型与延迟实测](docs/model-selection.md) ·
[排查手册](docs/TROUBLESHOOTING.md) · [模型目录说明](models/README.md)。

---

## 3. 用起来

| 操作 | 做法 |
|---|---|
| 说话 | 按住热键（默认 **右 Ctrl**），说完松开 |
| 换热键 | 托盘 → 换热键：鼠标侧键 X1 / X2、右 Ctrl、右 Alt、F8、F9、F10；配置文件里还认左右 Shift / Ctrl / Alt、CapsLock、反引号、`0xXX` 虚拟键码与鼠标中键，例如 `hotkey = f9`、`hotkey = mousex1`、`hotkey = mousemiddle` |
| 开始/结束各按一下 | `toggle = true`，或 `--toggle` |
| 退出 | 右键托盘图标 → 退出 ouuutput |
| 键盘卡住（按键没弹起） | 托盘 → 「释放卡住的键」，或命令行 `ouuutput release-keys` |

托盘菜单里可实时切换（改完立刻生效，并写回 `ouuutput.conf`）：

- 换热键
- 标点转空格（保留问号）
- 英文连写（`A P I` → `API`）
- 上下文偏置 / 显示偏置提示
- 前面 / 后面自动加空格（两个独立开关）
- 悬浮显示：**关闭 / 声波 / 白环 / 流光**（4 选 1，默认流光），点哪段展开哪段的调参卡片：
  声波三档大小 + 配色 + 归位；白环三档大小 + 三档灵敏度；流光 8 配色 + 范围/流速/浓淡/帧率
- 英文小写修复
- 开机自启
- 静音断句：5 / 10 / 15 / 30 秒 / 不断句（**默认 15 秒**）
- 释放卡住的键 / 显示日志窗口 / 退出

---

### 纠正常用词

右键托盘 → **自定义热词**（主面板直接可见，无需展开抽屉）。

- 「自定义热词」：只需填写正确词语（例如 Claude），点添加即提高识别倾向。如果反复识别成 cloud，可在可选错误写法填 cloud；多个错词用逗号分隔，也可再次添加同一正确词追加。每个正确词只占一条列表；点击编辑可逐条移除已登记的错词并保存。一个错词不能指向多个正确词。
- 「保留原词」：填写不希望被强纠错的正常短语（例如 cloud storage）。

每次添加、修改或删除立即本地保存，下句话生效。同一个正确词的旧重复提示与纠错映射自动合并显示，不会加权两遍；清掉错误写法仍保留正确词的识别倾向，删除整项才同时移除热词及所有错词映射。最多 64 条底层词条，每项 2 至 64 字。支持汉字、日语假名、英文字母、数字、空格及技术符号 . + # - _（如 AGENTS.md、C++、C#、.NET、GPT-4o、foo_bar、node.js、OpenAI API）。优先识别向模型送实际可编码的口语词元（如 AGENTS MD），并在本地恢复你登记的精确大小写和技术格式；只对明确登记的技术词作有限读法规整，仍可添加其他错词。明确登记的复合词可继承分隔符边界内已配置的根词错词：例如登记 cloud → Claude 后，再只填 CLAUDE.md，即可把 CLOUD.md、CLOUD MD、cloud dot md 纠正成 CLAUDE.md；未登记的 cloud.com 等不变。独立明确映射、保留原词及冲突处理优先，生成的候选仅用于匹配，不会自行写回词库。正确词的大小写、内部空格和技术符号绝不被排版覆盖；添加不同大小写/空格的同名目标时需编辑已有条目。默认模型为中英，无法对未支持的日语假名或罕见字原生加权，可通过明确错词纠正成所需文字。英文强纠错只匹配完整词语或短语，不会改 Cloudflare 或域名。真正孤立同音词可能无法靠声学区分，显式纠错将按你的配置输出，删除条目即可撤回。程序不扫描历史、不观察其他程序的改字。个人词库文件 personal-words.txt 保存在程序旁，升级便携包时请保留，不要随包分享。

### 空格何时生效

开启前置空格后，标准 Edit / RichEdit 在行首或左侧已有空白时不重复补；浏览器等无法可靠判断左邻的控件按开关补一个半角空格。后置开关作用于输出本身，不读取右边的正文；连续送出的两个分段不会因两个开关都打开而多加一格。纯数字等数字输入维持无外围空格。手动复制或失败时备份的是识别稿，不含为目标输入框补的外围空格。

## 4. 悬浮显示

**位置固定**:声波 / 白环在屏幕中下方、任务栏正上方;流光沿屏幕四边。都**不跟随光标**(不挡正在看的插入符)。

| 模式 | 说明 |
|---|---|
| 关闭(`off`) | 完全不画(文字本来就逐字上屏到光标处) |
| 声波(`orb`) | 无框裸流体弦波,三档大小(112×30 / 146×38 / 190×48 dp),随真实音量起伏 |
| 白环(`ring`) | 透明中心 + 纯白发光流体环,三档大小(42 / 58 / 82 dp)+ 三档灵敏度 |
| 流光光晕(`halo`,**默认**) | 双层高斯漫射沿四边波浪式柔和流动,贴边无硬边 |

流光配色 8 选 1:电光蓝(默认)/ 天青水色 / 蓝紫极光 / Siri 绚烂 / 流光彩虹 / 赛博霓虹 / 翡翠幽光 / 落日熔金。
白环灵敏度 3 选 1:低(1.0× 增益,给高增益外接麦)/ 中(2.2×,默认)/ 高(3.4×,轻声细语)。
配置写法:`overlay_mode = off|orb|halo|ring`、`orb_size = small|medium|large`、`ring_size = small|medium|large`、`ring_sens = low|medium|high`、`halo_tint = blue|cyan|violet|siri|rainbow|cyberpunk|emerald|sunset`。
老配置里的 `bar` / `edge` 已停用,按 `halo` 处理。

可见性只跟热键按住/松开走:按下出现、松开淡出,不会因为说话小声自己消失;音量只决定形变幅度。

预览(不用真录音):

```powershell
ouuutput overlay-demo --mode orb --seconds 6
ouuutput overlay-demo --mode ring --seconds 6 --ring-sens high
ouuutput overlay-demo --mode halo --tint siri
```

---

## 5. 配置

`ouuutput.conf` 一行一个 `key = value`，`#` / `;` 开头是注释。**命令行参数优先于配置文件**。

> ⚠️ 下面是**示例值，不是当前生效值**。真实生效值用 `ouuutput config` 看；仓库里的
> `ouuutput.conf.example` 同样是示例。改完重启 `run` 生效（托盘里的开关例外，点了就生效）。
> 注释必须**独占一行**：解析器不剥行内 `#`，`hotkey = f9  # 注释` 会把整串当值。
> `ouuutput.conf.example` 因而采用「说明写在上方，下一行是裸的 `# key = value`」的写法。

```ini
# 热键：rightctrl（默认）/ leftctrl / rightalt / leftalt / rightshift / leftshift /
#       capslock / f8 / f9 / f10 / backquote / 0xXX；鼠标：mousex1 / mousex2 / mousemiddle
hotkey = rightctrl

# false = 按住说话（默认）；true = 按一下开始、再按一下结束
toggle = false

model_dir = models/sherpa-onnx-x-asr-160ms-streaming-zipformer-transducer-zh-en-int8-2026-06-05

# 悬浮:off / orb / ring / halo;流光配色用 halo_tint
overlay_mode = halo
halo_tint = blue

# 声波 / 白环大小:small / medium / large;白环灵敏度:low / medium / high
orb_size = medium
ring_size = medium
ring_sens = medium

# 自动标点 / 数字归一化 / 静音断句秒数（0 = 不断句）/ 推理线程
punct = true
itn = true
rule2 = 15
threads = 2
```

全部可用键：`hotkey` `model_dir` `punct_dir` `hotwords` `punct` `itn` `beam` `toggle` `tray`
`hide_console` `overlay_mode` `orb_size` `ring_size` `ring_sens` `orb_pos` `halo_tint` `halo_blur` `halo_speed` `halo_peak` `halo_valley` `halo_dynamics` `halo_opacity` `halo_rim` `stream` `lazy_mic` `max_backspace` `throttle_ms`
`threads` `device` `rule1` `rule2` `rule3` `punct_mode` `merge_terms` `fix_case` `ctx_bias`
`ctx_hotwords` `leading_space` `trailing_space` `verbose_ctx` `log` `log_dir` `script` `tail_ms`
`tail_max_ms` `tail_quiet_ms` `tail_pad_ms` `tail_rms` `asr_engine` `rewrite_mode` `rewrite_local_model`
`rewrite_local_server` `rewrite_local_threads` `rewrite_cloud_url` `rewrite_cloud_model` `rewrite_cloud_key_env`
`rewrite_cloud_key_cmd` `auto_learn` `post_rewrite` `post_rewrite_window_ms` `post_rewrite_max_bs`
`post_rewrite_max_ratio` `post_rewrite_exclude` `post_rewrite_private`。

`ouuutput config` 打印当前生效的主要配置（模型 / 标点 / ITN / 热词 / 尾巴参数等），不会回显整份文件。

### 热词

把常说但通用模型容易听错的词写进 `hotwords.txt`（一行一个，`#` 是注释）：

```
ouuutput
sherpa-onnx
大语言模型
```

使用热词或托盘动态词库时，识别器启用 `modified_beam_search`。热词是提示，不保证命中；没有词表也能正常识别。

仓库里的 `hotwords.example.txt` 全是示例注释（`# ouuutput` 这种），复制成 `hotwords.txt`
后需要**去掉行首 `#`** 才会生效。

---

## 6. 命令行

```
ouuutput devices                              列出输入设备
ouuutput record out.wav [--seconds N]         采一段存成 16k 单声道 WAV
ouuutput probe [--seconds N]                  只看采集节奏 / 抖动 / 丢帧
ouuutput replay in.wav --dry-run              仅打印；去掉 --dry-run 会尝试写入焦点编辑框
ouuutput render "一段文字"                     只跑 ITN + 标点 + 润色
ouuutput config                               打印当前生效的主要配置
ouuutput overlay-demo [--mode orb|ring|halo]   预览悬浮显示(默认细条)
         [--seconds N] [--tint blue|cyan|violet|siri|rainbow|cyberpunk|emerald|sunset]
         [--ring-size small|medium|large] [--ring-sens low|medium|high] [--orb-size small|medium|large]
ouuutput release-keys                         给所有修饰键补发 keyup（键盘卡住时的救命命令）
ouuutput run [options]                        常驻：按住热键说话，松开上屏
ouuutput selftest inject "文字"                只测上屏路径
```

### 常用开关

| 开关 | 作用 |
|---|---|
| `--hotkey <KEY>` | 热键（默认 `rightctrl`；也支持 `mousex1` / `mousex2` / `mousemiddle`） |
| `--toggle` / `--hold` | 按一下切换 / 按住说话（默认后者） |
| `--model-dir <DIR>` | ASR 模型目录 |
| `--punct-dir <DIR>` | 标点模型目录 |
| `--no-punct` / `--punct` | 关 / 开标点（默认开） |
| `--no-itn` / `--itn` | 关 / 开数字归一化（默认开） |
| `--punct-mode keep\|space` | 标点原样 / 中文标点转空格（问号保留） |
| `--hotwords <FILE>` | 热词表（默认根目录 `hotwords.txt`） |
| `--ctx-bias` / `--no-ctx-bias` | 上下文偏置开关（默认开） |
| `--ctx-hotwords <FILE>` | 偏置临时热词文件（默认 `.ctx_hotwords.txt`） |
| `--merge-terms` / `--no-merge-terms` | 英文拆字合并(默认开) |
| `--fix-case` / `--no-fix-case` | 英文大小写修复(默认开) |
| `--ime-wmchar auto\|on\|off\|<策略>:<exe>[,<exe>]` | 默认 `auto`：目标线程挂着中文/日文输入法时改走 `WM_CHAR` 避免英文字母被吃；`nostream:` 强制整句投递；Pebrel / TSF 为可选组合态 |
| `--leading-space` / `--no-leading-space` | 光标前有字或左邻未知时补空格（默认开，单次探测最多 30ms） |
| `--beam` / `--no-beam` | `modified_beam_search`（更准、稍慢；热词需要它） |
| `--threads N` | 推理线程数（默认 2） |
| `--throttle-ms N` | 流式渲染节拍（默认 80ms） |
| `--max-backspace N` | 显式开启 `--stream` 时的单次流式退格阈值（默认 8）；默认 HUD 模式下不发送退格 |
| `--device <NAME>` | 指定麦克风 |
| `--lazy-mic` / `--warm-mic` | 按需开麦 / 常驻预热（默认预热） |
| `--overlay-mode off\|orb\|halo\|ring` | 悬浮显示方式(默认 `halo`) |
| `--ring-size small\|medium\|large` / `--ring-sens low\|medium\|high` | 白环大小 / 灵敏度 |
| `--orb-size small\|medium\|large` | 声波大小 |
| `--tray` / `--no-tray` | 托盘图标（默认开） |
| `--hide-console` / `--show-console` | 收起控制台（`start.bat` 默认带上它）/ 保留控制台便于调试 |
| `--log` / `--no-log` / `--log-dir <DIR>` | 会话日志（默认开，写 `logs/`） |
| `--rule1 N` / `--rule2 N` / `--rule3 N` | 断句门槛（秒）：尚未出字时的静音 / 已出字后的静音 / 单句最长（默认 15 / 15 / 20） |
| `--tail-ms` `--tail-quiet-ms` `--tail-max-ms` `--tail-pad-ms` `--tail-rms` | 松手尾巴（见 §8） |
| `--python <EXE>` | 指定 Python 解释器（默认自动探测） |
| `--dry-run` | `replay` / `run` 不写入编辑框、不撤回、不复制。安全的 WAV 离线验证请用 `replay --dry-run` |
| `--feed <WAV>` + `--feed-release-at <秒>` | 测试用：把 WAV 当麦克风喂，到第 N 秒自动松键（吞字回归） |

> 常驻默认 `--no-stream`：边说边在悬浮 HUD 内实时修订（同时保留流光/声波/白环动画），松手定稿后一次性直投目标窗口；传入 `--stream` 可切换为在目标框内逐字流式改写。正常上屏不覆盖系统剪贴板，仅在未上屏时自动复制到剪贴板兜底。
> 默认 X-ASR 160 模型的 `tail_pad_ms` 在未指定时为 800，其他模型为 480。这是快速补灌合成底噪的音频长度，不是延长麦克风监听时间。

---

## 7. 模型

**默认：`sherpa-onnx-x-asr-160ms-...-zh-en-int8-2026-06-05`**（16k 单声道流式 transducer，中英混说）。

模型下载：

- 通用 ASR：<https://github.com/k2-fsa/sherpa-onnx/releases/tag/asr-models>
- 标点：<https://github.com/k2-fsa/sherpa-onnx/releases/tag/punctuation-models>
- `x-asr` 系列：<https://github.com/Gilgamesh-J/X-ASR>

`scripts/fetch_models.ps1` 会下默认 ASR + 标点两个包并解到 `models/`（已有目录默认跳过，
`-Force` 才覆盖）：

```powershell
powershell -File scripts/fetch_models.ps1                        # 默认 160ms + 标点
powershell -File scripts/fetch_models.ps1 -Variant 480ms         # 换档
powershell -File scripts/fetch_models.ps1 -Variant zh14m -NoPunct
powershell -File scripts/fetch_models.ps1 -DryRun                # 只打印将下载什么
```

可选 `-Variant`：`160ms`（默认）/ `480ms` / `960ms` / `nemotron` / `bilingual` / `zh14m` / `all`；
另有 `-KeepArchive` 保留 `.tar.bz2`。换模型也可以直接改 `model_dir`（一行 `ouuutput.conf`）。

- 选型与全部实测数据：[`docs/model-selection.md`](docs/model-selection.md)
- 每个模型的上游地址、体积、适用场景：[`models/README.md`](models/README.md)

### 跟手感：延迟卡在哪（实测）

结论：**卡在模型，不在 ouuutput**。延迟分三段：

| 段 | 实测 | 能不能再压 |
|---|---|---|
| 第一个字：说出口 → 屏幕上出现 | 语音起点之后 **770~860ms** | 只能换模型 |
| 之后每个字的刷新间隔 | p50 **320ms**，每次 1~4 个字 | 由模型 chunk 决定；实测最小间隔 160ms |
| 松手 → 最后一个字上屏 | **200~560ms**（含补底噪往返约 130ms） | 就是「尾巴」，见 §8 |

`throttle_ms` 实测（同一段真实语音、按真实 32ms 节拍喂帧）：

| throttle_ms | 文本更新次数 | 更新间隔 p50 | 每次新增字数 |
|---|---|---|---|
| 0 | 15 | 320ms | 1 2 2 3 1 1 2 4 0 4 2 1 1 1 |
| 40 | 15 | 320ms | 同上 |
| **80（默认）** | 15 | 288ms | 同上 |
| 160 | 14 | 320ms | 同上 |
| 320 | 10 | 320ms（每次跳 6 个字） | 3 2 4 1 6 6 1 1 1 |

**0 / 40 / 80 三档完全一样 → 80 已经等于不限流**；反过来 320 会明显变顿。
首个字位置在 0~160 三档里都是 992ms，说明它跟节流无关。

### 分块还能不能更小

翻完 sherpa-onnx 官方 `asr-models` 全部 **498 个 asset**：中文/中英流式模型只有
**160 / 480 / 960 / 1920ms** 四档，**没有比 160ms 更小的中文档**。

唯一 <160ms 的是多语种 **NVIDIA Nemotron-3.5 streaming 0.6B（80ms 分块）**。
已下载实测：中文能认对，首个字 **555ms**（比 160ms 档快约 250~300ms）、刷新间隔 p50 **192ms**；
但 **0.6B 参数在测试机（2 线程）跑不动** —— 按墙钟测更新间隔 337ms > 音频间隔 192ms，
也就是**比实时慢**（越说越落后）；开到 8 线程才勉强追平（204ms vs 192ms），CPU 基本吃满。

**结论：想更快只能换引擎 / 换硬件；ouuutput 这一侧已经压到底了。**

### 模型横评（同一批真实语音）

| 模型 | 真机中文重复标记 | 中英混说 | RTF |
|---|---|---|---|
| x-asr-480ms | **0** | `昨天是MONDAY TODAY IS礼拜二，THE DAY AFTER TOMORROW是。` | 0.10 |
| x-asr-160ms（默认） | 0 | `…TODAY IS 礼拜二 TODAY AFTER TOMORROW`（丢词） | 0.22 |
| x-asr-960ms | 0 | 同 480ms | 0.07 |
| streaming-zipformer-zh-int8-2025-06-30 | 0 | 英文全乱 | 0.15 |
| bilingual-zh-en-2023-02-20 | **4** ❌ | `LIBR THE DAY AFTER TOMORROW`（英文最好） | 0.08 |
| zh-14M-2023-02-23 | 0 | 英文差 | 0.07 |

旧的双语档在真机中文上会**重复打转**（`重点重点呢…动动动荡荡荡`）；x-asr-480ms 同一段
输出干净，并且 `MONDAY` / `THE DAY AFTER TOMORROW` / `ALWAYS` / `FREQUENTLY` 都认得出。

### 本机记录与音频留存

**音频留存默认关闭。** 只有明确设置 `OUUUTPUT_CORPUS=on` 且允许会话日志时，常规听写才会保存音频。关闭不会删除、移动或读取以前保存的录音。升级前显式设置的开关继续生效。

文字会话日志默认仍开启，包含识别原文、临时结果和终稿，不含用户在外部软件最终修改的内容。用 `run.bat run --no-log` 可关闭会话日志和音频留存。如不希望使用上下文临时热词文件，另加 `--no-ctx-bias`。以上文件都留在本机，分享前请检查并移除个人信息。

选择开启音频留存后才会产生以下文件：

| 文件 | 内容 |
|---|---|
| `logs/corpus/<启动时刻>-<序号>.wav` | 这一句**说话那几秒**的真实音频(16 kHz 单声道 16 bit) |
| `logs/corpus/index.jsonl` | 每句一行:`text` / `raw` / `wait_ms`(松键→出字)/ `cap_waited_ms`(收尾上限等了多久)/ `dur_ms` / `dropped_frames` |

如有自己的测试语料，可对比候选模型：

```bash
python tools/bench_models.py --wavs logs/corpus models/<候选模型目录>
```

边界(有意这么定):

* **只留说话那几秒** —— 一次按下到定稿之间的采集帧,不留环境音、不留常驻循环;
* **只在本机** —— 不发往任何网络;
* **有上限会滚动** —— 默认 200 句 / 300MB,超了删最旧的(先到哪个算哪个);
* **关掉**:`OUUUTPUT_CORPUS=off`(`OUUUTPUT_CORPUS_MAX` / `OUUUTPUT_CORPUS_MB` 可改上限);
* **不是偷偷录**:启动时会打一行 `语料留存:<路径> / 上限 ...`;关了会话日志(`--no-log`)时
  它自动一并关闭 —— 没有日志就不该留音频。

### 备选档

| 档 | 适合 |
|---|---|
| x-asr-480ms | 比 160ms 更准（英文更完整），但每次刷 3–4 个字、手感更顿 |
| x-asr-960ms | 最省 CPU（RTF 0.068），手感最差 |
| streaming-zipformer-zh-int8-2025-06-30 | 纯中文用词更准；**英文会听成乱码** |
| bilingual-zh-en-2023-02-20 | 英文识别最好；**真机中文会打转**，除非你几乎只讲英文 |
| zh-14M-2023-02-23 | 24MB 超轻量 |
| nemotron-3.5-asr-streaming-0.6b-80ms-int8 | 80ms 分块、首个字最快（555ms）、中文可用；**代价是 CPU**（627MB 模型，建议 `threads = 8`） |

### 二遍重打(松手后整段重解)—— 可选,**默认关**

`--twopass` 会让引擎在松手后用**第二个模型**把这一句的整段音频重解一遍,覆盖流式定稿
(默认用的还是 x-asr-480ms 档)。它是加分项,不是默认路径:

* 好处:整段解码比流式明显准(体检报告 §6.4:"THE DAY AFTER TOMORROW" 那句 160ms 会听成 TODAY);
* 代价:整句重解多花约 1 秒,而且**定稿会晚到**。

⚠️ **2026-11-01 回退记录(重要,别再犯)**:我曾把二遍模型换成离线 SenseVoice 并**默认开启**,
依据是"真人语料 9 句里 5 句更准"。结果被打回,原因有两条,都是我没考虑到的:

1. **它自己的错会盖掉流式本来对的结果** —— 长句尤其明显。流式那边是用户边说边看着改的,
   他心里的"原文"就是那一版;被整个换掉之后,用户的感觉是"准确度出问题了、怪怪的";
2. **它让定稿迟到约 2 秒**,而这 2 秒里用户往往已经在说下一句 → 迟到的旧定稿落到新句子的
   记账上 → **一句话被贴上两遍**(日志实证:F(cap) 与 F(finish) 相隔 2 秒、文本相同)。

结论:**默认关、模型回到 480ms**;那条"更快更准"的离线路要用也只能是显式 opt-in
(`--twopass-model-dir` 指向离线档),而且**启用前必须先解决上面第 2 条的竞态**。

许可状态见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) —— 便携包仅含默认 X-ASR 160 ms 和 CT-Transformer；可选模型不随包分发。

**别再重复试的方向**（已证无效）：

- `beam = true`：更容易错（「昨天」→「昨天天」），耗时无优势。
- 空白惩罚（sidecar 的 `blank_penalty` 参数，ouuutput 不暴露配置键、也没有对应命令行开关）0 / 0.5 / 1.5：输出逐字相同。
- 把音频衰减到 -40dB：重复度基本不变 —— 重复不是电平问题。

### 重复修复兜底（`tools/repair.py`）

换模型消掉了绝大部分打转，但模型永远可能偶发，所以渲染链最前面还有一道保守修复：

- 同一个字连续 ≥3 次 → 压成 1 个（`叠叠叠叠叠叠` → `叠`）；笑声字压到 2 个（`哈哈哈` → `哈哈`）
- 含中文的 3 字以上片段原样重复 → 保留一次（`为什么为什么` → `为什么`）
- 「不叠字」的字连着两遍 → 一个（`识别别` → `识别`）

**不许动**的正常内容：`看看` / `刚刚` / `妈妈` / `天天` / `慢慢` / `很多很多` / `一步一步` /
`可以可以` / `ALWAYS ALWAYS`（22 项自测）。

---

## 8. 松手之后的尾巴（吞字就是这么修的）

### 现象

说完最后一个字就松手，那个字经常就没了 —— 渲染链还会给它补个句号，看起来像「说完了」。

### 原因（实测，不是猜的）

这个流式模型有**右上下文**：最后一个字要等它「听到」后面还有一段音频才肯吐出来。
把同一段音频（末尾两个字是「频繁」）在最后一个响帧处停喂（= 松手）再对比：

| 停喂后还喂多少 | 定稿文本 |
|---|---|
| 0ms（旧行为：立刻 finish） | `…FREQUENTLY。` ❌ 少了「频繁」 |
| 160ms 实时音频 | `…FREQUENTLY。` ❌ 还是少 |
| 320ms | `…FREQUENTLY频。` ⚠️ 只回来一个字 |
| 480ms | `…FREQUENTLY频。` ⚠️ |
| **640ms** | `…FREQUENTLY频繁。` ✅ |

也就是说：松手那一刻，最后一个字其实**已经录进麦克风了**（还在采集缓冲 / 无线麦缓冲里飞），
只是立刻 `finish` 把它扔了；就算不扔，模型也要再听约 500ms 音频才肯吐字。

### 现在的做法（松手 → 收尾 → 定稿）

1. 松手后**不立刻 finish**，先把麦克风里还在流的真音频喂进去：至少 `tail_ms`（默认 200ms），
   直到连续安静 `tail_quiet_ms`（默认 250ms）为止，最多等 `tail_max_ms`（默认 1200ms）。
2. 然后**一次性灌 `tail_pad_ms`（默认 480ms）的「房间底噪」**当静音，补上模型的右上下文，
   让它把最后一个字吐出来。这一步是瞬间的（约 130ms 往返），不需要真的再等 640ms 实时音频。
3. 再 `finish`。

实测（真按热键、真松开）：

| | 松手 → 定稿 | 定稿文本 |
|---|---|---|
| 旧行为 | 5ms | `就是频繁的啊，不认识记下来FREQ。` ❌ |
| 现在 | 560ms + 133ms | `就是频繁的啊，不认识记下来FREQUENTLY频繁。` ✅ |

屏幕上打出来的真实结果也验过（把记事本内容读回来比对）。

### 一个坑：静音补偿必须用「底噪」，不能用纯 0

- 补 **纯 0**：模型会多吐一个虚词 —— `…FREQUENTLY频繁的。`
- 补 **底噪**（实测房间底噪 RMS≈0.003 的白噪，或真实房间噪声）：`…FREQUENTLY频繁。` ✅

所以 `pad` 命令是把「尾巴里安静帧的平均 RMS」交给 sidecar，由它按同样量级生成噪声再喂给模型。

### 参数

| 键 | 默认 | 作用 |
|---|---|---|
| `tail_ms` | 200 | 松手后最少再收多久的真音频 |
| `tail_quiet_ms` | 250 | 尾巴里连续安静这么久就收工（说话中会被推迟）。太短会把「松手后补的半句」切掉 |
| `tail_max_ms` | 1200 | 尾巴硬上限，还在说话也不会无限等 |
| `tail_pad_ms` | 480 | 收工时一次性补多少毫秒底噪 |
| `tail_rms` | 0.012 | 安静判定阈值（帧 RMS）。测试用无线麦底噪 p50=0.0028 / p99=0.0102 |

嫌最后一个字上屏慢可以调小 `tail_pad_ms`，代价是又可能吞字（实测 320ms 就只剩一个字）。

### 回归测试（改完这几行必须跑）

```
powershell -File tools/test_tail_up.ps1 -Label new      # 真按下、真松开
powershell -File tools/test_tail_up.ps1 -Label old -ExtraArgs "--tail-ms 0 --tail-max-ms 0 --tail-pad-ms 0"
powershell -File tools/test_tail_screen.ps1 -Label new  # 连带屏幕上打出来的字一起验
python tools/probe_stream.py --wav <wav> --stop-at 3968 --pad-ms 480 --pad-kind noise
```

> 最后一条是 `tools/probe_stream.py` 的参数（离线探针），不是 `ouuutput` 的开关。

判定标准：旧行为**必须**吞掉末尾（`…FREQUENTLY。`），新行为**必须**留住（`…FREQUENTLY频繁。`）。

---

## 9. 构建

```powershell
build.bat build --release
```

`build.bat` 只是给 `cargo` 补上工具链 PATH 的薄壳。两条路都行：

| 工具链 | 做法 |
|---|---|
| **GNU**（仓库示例） | 把 `rust-toolchain.example.toml` 复制为 `rust-toolchain.toml`（锁 `1.91.1-x86_64-pc-windows-gnu`），`.cargo/config.toml`（由示例复制）指向 w64devkit 的 `gcc.exe` 作链接器 |
| **MSVC** | 装 VS Build Tools；删掉 `.cargo/config.toml` 里的 `[build] target`，把 `rust-toolchain.toml` 的 channel 改回 `1.91.1` |

仓库提供 `rust-toolchain.example.toml` 与 `.cargo/config.toml.example`，复制成正式文件名后按本机路径改。
两个已知的 GNU 坑：

- GCC 16 删了 `libgcc_eh.a` 但 rustc 仍传 `-lgcc_eh`（用空归档顶上）。
- `.bat` 里别写中文注释，cmd 的 OEM 代码页会吃成乱码（本仓库脚本已全部 ASCII）。

产物在 `target\<triple>\release\ouuutput.exe`。

### 换版本 / 排查前先看:ouuutput **自己**的 TSF 残留怎么修(`tools/ime_repair.ps1`)

我们的 TSF 薄壳做组合态实验时,**`ActivateProfile(..., TF_IPPMF_FORPROCESS)` 会连带把该语言的
默认输入法改成自己**(`crates/ouuutput-tsf-host/src/profile.rs` 有记录;PLAN-NEXT 的 R1 判决据此
把 TSF 降级为"可选模式、产品不主动激活")。残留只会落在两处**用户级(HKCU)**设置里:

- `HKCU\Control Panel\International\User Profile\InputMethodOverride` —— 默认输入法覆盖
  (`Get-WinDefaultInputMethodOverride` 读的就是它);
- `zh-Hans-CN` 用户语言列表里**属于我们的**那条 tip(`Get-WinUserLanguageList`)。

后果:中文语境下激活的是那个壳,**注入的字母被当成本地输入法的输入吃掉、整句丢失**。清它 / 还原它:

```powershell
powershell -File tools/ime_repair.ps1 -Check        # 默认动作:只报告(含身份闸结论),一个字不改
powershell -File tools/ime_repair.ps1 -Fix          # 清残留(先打印原值 + 落盘备份 → 改 → 复读核验)
powershell -File tools/ime_repair.ps1 -Fix -DryRun  # 只演练:把 -Fix 要做的事打印出来,不写任何东西
powershell -File tools/ime_repair.ps1 -Register     # 反向:把我们的 tip 加回列表 + 设回默认(留着重跑组合态)
```

我们认的"我们"**只有一个**(仓库权威常量):CLSID `{FCC45A5E-09C4-410A-B696-BDD2DA66A21F}`
(`crates/ouuutput-tsf/src/lib.rs:92` 的 `CLSID_OUUUTPUT_TSF`)、profile `{6A1F2B7C-3D4E-4F50-9A1B-2C3D4E5F6071}`
(`crates/ouuutput-tsf-host/src/profile.rs:23` 的 `PROFILE_GUID`),与 `tools/tsf_register.ps1` 同源。

要点:

- **身份闸(硬)**:`-Fix` / `-Register` 动手之前**必须先确认**目标 CLSID 的 `InProcServer32` 指向的是
  **我们的 DLL**(路径里含 `ouuutput`)。**对不上就硬拒绝、什么都不改**(`exit 5`),绝不"猜它是我们的"。
  这条闸是为一次真实事故加的:本机默认输入法其实是另一套**独立第三方输入法** Metasequoia 水杉输入法
  (`{E3062E9A-...}`,`C:\WINDOWS\system32\IME\MetasequoiaIME\...`)—— 它是**用户自己在用的**,
  不是我们的残留。本机我们的 TSF 当前**根本没注册**,所以 `-Check` 会直说"身份闸不通过、
  不会做任何修改",`-Fix` / `-Register` 也会被拒。
- **只写用户级**:只动 HKCU 的上述两项,不碰 HKLM、不碰其它任何系统位置。
- **安全闸**:若删完会让那个语言一条 tip 都不剩(等于把用户的中文输入整个删掉),默认**拒绝**,
  要显式加 `-AllowEmptyLanguage`;`-Fix` 会先把原值落盘备份(默认在 `%TEMP%`)再改。
- `-Fix` / `-Register` 走 `Set-WinUserLanguageList -Force` 时**先读出整份语言列表**再改,别处语言 /
  别家 tip 一个不丢;改完立刻复读核验。

脚本以 **UTF-8(带 BOM)** 保存 —— PowerShell 5 会按 ANSI 解析无 BOM 的 `.ps1`,中文会被吃成乱码
(本仓库踩过这个坑)。

---

## 10. 已知限制

- **内置模型仅支持中文与英文（zh-en）**：暂不支持日语等其他语言（说其他语言会被按中英词表转写）。
- **某些窗口收不到注入**：以管理员身份运行的程序（UIPI）、部分游戏、某些终端会拒绝
  SendInput。**这条至今没解决。**曾经为它整过一条 TSF 上屏的路(2026-10-29~31),但组合态一直卡在 `StartComposition`,随后复盘判定整个 TSF 方向是**误判**、降级为“可选模式、产品不主动激活” —— 见 `PLAN-NEXT.md` 的 R1 判决与复盘一节,所以这里照旧打不进去。
- **只认系统默认麦克风**，或 `device = <名字>` 指定的那一个。
- **松手之后要多等约 200~560ms** 才落句尾（标点 / 最后一个字的修正）：这是尾巴的代价，
  换来的是不吞字。真正的实时字在说话过程中就已经上屏了。
- **标点在流式阶段略保守**：句尾标点要等这一句定稿才落笔，避免屏幕上一闪一闪。
- **中文 ITN 是保守规则**,不是训练模型:「一点小事」「十分高兴」这类歧义词一律不动,
  宁可少改也不改错。
- **号码只在「整句就是数字串」或有提示词时逐位转写**:整句 `一二三四五` → `12345`,
  「验证码是一二三四五」→「验证码是12345」;夹在句子中间又没有提示词的
  (「他数了一遍一二三四五」)**故意不转** —— 猜错一次就是把用户的话改坏。
- **型号 / 版本只在拉丁词后面转**(`MP 四` → `MP4`):词必须是缩写或名字,不能是常见英文词
  (所以 `hello world 一二三` 不动),数字后面要么不是汉字、要么是版本类字(版/区/代/期/号…)
  —— 因此 `跟我们 OMP 一样` 不会被写成 `OMP1样`。域名 / 文件名同理:「点」只在**右边是字母**时
  才变 `.`(时刻与小数不受影响),后缀在文件后缀 / 顶级域名白名单里才小写。
- **模型偶发重复循环**：小声、语速快、或一句话里突然切换语言时，zipformer 会在词尾打转
  （「输出出了」这种）。这是模型固有行为，参数调不掉；停下重说一遍通常就好。
- **它不是带主界面的 App**：托盘图标 + 热键就是全部交互。
- **句中停顿会被断句**：静音超过 `rule2`（**默认 15 秒**，托盘可选 5/10/15/30/不断句）
  就当一句说完，补句号并另起一句。注意这是 **RMS 能量计时**，不是语义 VAD。
- **`--no-stream`**（不逐字上屏，松手整句一次性打字；见 §6）。
- 平台只有 Windows 10/11 x64；macOS / Linux 不支持。

---

## 11. 隐私

- **识别与标点全程离线**：sherpa-onnx 在本机 CPU 上跑，运行期不发起任何网络请求。
- **日志含你的输入文本**：每次 `run` 写 `logs/ouuutput-<时间>.log`（partial / final / 尾巴信息）。
  不想留就 `log = false`，或用 `--log-dir` 指到临时目录。
- **`.ctx_hotwords.txt` 含光标前的上下文词**（上下文偏置的中间产物），只写本地、不进仓库。
- 个人配置 `ouuutput.conf`、`hotwords.txt`、`logs/`、`models/` 全部在 `.gitignore` 里，
  不会被误提交。
- 项目不上报任何遥测、不内置账号体系。

---

## 12. 排查用：会话日志

每条日志形如：

```
P   6543ms  对我            [raw] 对我            (2.9ms)   <- partial：渲染结果 / 识别原文 / 渲染耗时
F  12345ms  (endpoint)  对我做了介绍。   [raw] 对我做了介绍   <- final：定稿原因 / 最终文本 / 原文
T  12348ms  松键→收尾 268ms | 尾巴真音频 4 帧 | 连续安静 128ms | 底噪 RMS 0.0028 | 补 480ms 底噪 | ...
```

报「吞字 / 慢 / 识别错」时带上对应日志即可精确定位 —— 是模型没听出来（raw 里就没有），
还是渲染弄丢了（raw 有、text 没有）。

首次启动失败、Python 依赖、模型缺失、管理员窗口打不进字、键盘卡住、控制台残留等
逐项排查见 [`docs/TROUBLESHOOTING.md`](docs/TROUBLESHOOTING.md)。

---

## 13. License

[MIT](LICENSE)。第三方组件与模型许可见 [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)。

**Git 源码树**不含模型权重；Windows 便携包包含默认模型和本地 Python 运行时，不含个人配置与日志。

贡献前请读 [`CONTRIBUTING.md`](CONTRIBUTING.md)；安全问题见 [`SECURITY.md`](SECURITY.md)。

---

> 完整清单在 **[`PLAN-NEXT.md`](PLAN-NEXT.md)**(按 T0–T7 编号,带判据与测试方式);下面只是摘要。

## 14. 下一步（未做）

> 本节原来列的五项已被现实改写,留个结论免得再被当成待办:**竞态防护三条 + “收回上一句”都已交付**;
> **TSF 那条线是误判** —— T1.2–T1.7 做完之后复盘判定整条方向不成立,降级成“可选模式、产品不主动激活”,
> 也就是说“用它换掉 SendInput”这条路**没有被采纳**(管理员窗口照旧打不进去)。
> 真实剩余项以 `PLAN-NEXT.md` 为单一真相源,摘要:

- 真实应用里验收:**管理员权限窗口仍未解决**(UIPI),外加 Word / 飞书 / 终端 / 浏览器 / Electron 的去重与顺序(T3.1–T3.4)
- 多显示器 / 不同 DPI 下的悬浮几何(T6.2)
- 慢路径纠错:更准的离线模型整段重解与 A/B 基线(T5.1)、llama.cpp 小模型异步回填(T5.3)、用户词学习闭环(T5.4)
- 与水杉 / 微软拼音的共存指引(T2.5)
- 尾巴余项：把「首个字 770~860ms」再压一档（候选：Nemotron 80ms + 8 线程，或等 sherpa-onnx 出 <160ms 的中文流式档）
