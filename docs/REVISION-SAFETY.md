# 流式听写：谁能改，能改哪里

以下说明适用于 v0.4.4。请从同一版代码取得 Rust 主程序与 `tools/asr_sidecar.py`、`tools/itn.py`。只换一侧不能验证完整链路。

## 使用界限

- 按下热键前，把光标放到自己准备听写的位置，不要预先选字。按住说话时，程序可用后文修订刚才写入的同一句；前文和光标右边的内容不属于本次听写。
- 可核验的普通 Edit、简单 RichEdit 使用原生选区替换。其他输入框仅在 Windows UI Automation (UIA) 能标识同一焦点编辑元素、读出完整文本及唯一光标、定位旧后缀并回读结果时，才尝试流式写回。应用名称并不是兼容依据，同一应用的两个输入框也可能不同。
- 焦点变化、手动输入、选区改变、已检测到的输入法组字、密码或只读控件、超长文本、复杂富文本、读回不同或无法确定是否提交时，停止自动改写。不会改用另一条发送通道把同一段再发一次。已经写出的文字保留在原处，**先检查原框，再决定要不要粘贴整段**。
- 没有可靠选区的控件会走预览。悬浮提示开启且目标仍可显示时，文字会在本地悬浮条更新。用户主动切走焦点或改字时不追着新窗口显示。托盘的「复制识别稿」仅在点击后写入剪贴板，取最近一段可恢复的识别结果，内存缓存约 120 秒，不代表整次长录音。该缓存独立于既有本地日志和语料留存设置；想关闭日志请用 `--no-log`。
- 「撤回上一句」只对已核验的原生编辑范围生效，一次性、约两分钟。手动键入过、当前控件不一致、两侧内容变化、光标不在原处则拒绝。UIA 没有通用且可验证的“删除本人写入范围”操作，不模拟全局退格，不代发 Ctrl+Z。
- `--no-stream` 延至定稿再写；`--dry-run` 从入口禁止写回、撤回及复制。旧 `--max-backspace` 参数兼容保留，普通写回已经不用字符数推算退格。旧 `--focus-guard` 只控制额外诊断，不能绕开目标核验。
- 非默认的 Pebrel / TSF 路径依赖宿主的组合态确认，不等同于 UIA 的全文回读。没有在本次验证中安装、注册或连接这些服务。要在真实客户端做兼容验收，请先选无敏感内容、可丢弃且不会自动发送消息的离线草稿，并确保只有一套输入程序在用。

## 实现约束

1. 热键事件携带真实输入代数。每次按下新建 `turn`，侧车用 `turn / segment / seq` 标记每一帧。端点递增分段，收到合法 finish 后关句。丢掉旧句、旧分段、重复与乱序结果。若旧侧车不声明协议 v2，常驻模式只预览；不在未知来源的结果上试写。
2. Windows 编辑框的快照包括光标左侧、选区和右侧。只保留两边的随机键摘要及这次听写内容，核验过程中临时读取短文本，上限 8192 个 UTF-16 码元。绝不把这些编辑器快照写入识别日志。任何援用用户原文做上下文的功能都不属于这一流程。
3. 以扩展字素簇求公共前缀，精确选中光标前对应的旧尾段，改写前后都核对。UIA 缩短为非空前缀时，多保留最后一个共同字素一起替换，以避免发送删除键。原生 Edit 额外检查控件长度限制。UIA 的消息派发、编辑器事件与回读之间不是原子事务；被应用吞字、过滤或改写时只能停止和留稿，不能保证撤销对方已经处理的部分。
4. 超时上屏只在同批真实结果处理后发生。一次性通道锁住本句，迟到的 finish 只更新留稿；有可靠回执的流式范围才允许再修尾。同一批消息只取同段最后一个有效中间稿。快速重按时给上一句至多 350 ms 收尾窗口；对方超时、输入被打断或极慢时仍可能丢失上一句尚未识别的尾音，旧内容不会自动移植到下一输入框。
5. 只在默认 X-ASR 160 模型目录且未显式配置时，将合成右上下文设为 800 ms；其他模型沿用 480 ms。它是快速送入推理器的合成音频，不是再监听 800 ms。显式设置 `tail_pad_ms = 480` 可恢复旧值。模型本身不替换。

## 可复查的离线测试

Windows x64，Rust 1.91，Python 环境需已有 sherpa-onnx、numpy 和 psutil。以下在独立测试副本中运行，受保护的进程级守卫和会发真实 F24 的测试不运行。

```powershell
cargo build --release --locked --offline --workspace -j2
cargo test --release --locked --offline -p ouuutput-core -p ouuutput-cli -j2 -- --skip guard_tests --test-threads=1
python -X utf8 tools/itn.py
python -X utf8 tools/_selftest_textfix.py
python -X utf8 tools/test_punct_guard.py
```

- 原生 Edit/RichEdit 测试只创建测试进程自己的隐藏 HWND。UIA 测试直接使用该 HWND 的 TextPattern，回读选中范围，不取真实应用焦点或发键。
- `tools/revision_editor_fixture.html` 用同一批 Rust 测试生成的 `from / remove / insert` 操作，在 textarea、contenteditable、受控重渲染模拟中重放。可离线打开。不是对浏览器 UIA 或真实 Electron 二进制的端到端注入测试。需要更新操作时，在测试进程设置 `OUUUTPUT_TEST_TRACE` 为新的 JSON 路径，执行 `cargo test --locked --offline -p ouuutput-core export_dom_replay_from_real_edit_transactions`，核对后替换页面的 TRACE。该变量只在编译测试时使用。
- 合成基准要求本地安装 Microsoft Huihui Desktop / Kangkang / Yaoyao 三个语音。传入不存在的新目录，不会使用麦克风。下面的模型和标点路径按本机实际目录调整。

```powershell
$out = Join-Path $env:TEMP ("ouuutput-bench-" + [guid]::NewGuid())
$model = "models/sherpa-onnx-x-asr-160ms-streaming-zipformer-transducer-zh-en-int8-2026-06-05"
$punct = "models/sherpa-onnx-punct-ct-transformer-zh-en-vocab272727-2024-04-12-int8"
& .\tools\make_mixed_fixtures.ps1 -OutDir $out
python -X utf8 tools/bench_mixed_revision.py $model $out "$out\raw.json" --pad 480
python -X utf8 tools/bench_mixed_revision.py $model $out "$out\paced.json" --pace --pad 800
python -X utf8 tools/bench_revision_sidecar.py $model $punct $out "$out\side.json" --pads 480 800 920
& .\target\release\ouuutput.exe replay "$out\u01.wav" --dry-run --no-ctx-bias
& .\target\release\ouuutput.exe replay "$out\u01.wav" --dry-run --no-ctx-bias --no-stream
```

## 上线前验收

按 **应用版本 × 输入控件 × 输入法状态** 记录。先验证“原文｜光标｜后文”不变，再试“三点一起 review API”“上涨百分之三点五”、删短整段、手动粘贴、发送后清空、撤销、切同窗口不同框和迅速松按。每次有意打断后应停止回写；不支持的只能预览，不可把“没有文本损坏”记成“流式成功”。真实应用若无法稳定提供 UIA，下一步应做该宿主自己的编辑事务适配，而不是继续增加退格延时。
