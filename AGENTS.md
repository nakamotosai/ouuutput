# ouuutput 项目不变量

## 上屏链路
- **禁止用跨进程 UIA（`UIAutomation` / `Win32_UI_Accessibility` COM）去核验目标窗口的光标位置或选区后再决定是否上屏。**
  - 后果：调用线程会卡在跨进程 COM/ALPC 等待，进程存活但主循环冻结（表现为快捷键按下无反应）；且 Electron / 微信 / 终端 / 浏览器等宿主不暴露 UIA 光标时会被误判为「不可写」而拒绝上屏。
  - 做法：直接 `SendInput` / `WM_CHAR` 写入，不做写入前的目标程序核验；写入结果只从自家日志回执判断。
  - 放弃「人工/焦点（`manual_or_focus`）」式拒写与强行覆盖剪贴板的兜底路径。
- 任何新增的「写入前校验目标应用状态」逻辑必须先证明其调用是非阻塞且对无 UIA 宿主安全，否则不得合入。

## 叠加层与背景动画
- **临时浮层（HUD 字幕、提示条）不得复用或覆盖背景动画的模式状态。**
  - 后果：曾用单一 `Mode` 枚举让全屏流光（`Halo`）与字幕条（`Bar`）互斥；按住说话先进入 `Halo`，约 160ms 后首个识别字回显调用 `show_bar()` 改写 `mode`，整屏流光被掐掉。
  - 做法：HUD 文本走独立叠加层（`set_hud_text` / `clear_hud` / `clear_hud_after`），在固定尺寸离屏缓存里按字增量重绘；动画帧只重绘变化的小矩形。
- 新增任何浮层一律新建独立叠加层，不改写主背景动画的状态机。
- **全屏悬浮层必须防 Windows 全屏降层并重申置顶**：窗口高度须为 `sh - 1`（避开 `win32k` 对精确整屏非激活 `WS_POPUP` 的后台全屏降层判定），首次显示先 `ShowWindow(SW_SHOWNOACTIVATE)` 再 `SetWindowPos(HWND_TOPMOST)`，并在每次唤起或字幕更新时以 `SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER` 重申 `HWND_TOPMOST`。

## 正式发布与全链路推送
- **用户要求「正式发布」「推送」「发新版本」时，默认就是全链路全推，禁止只传 GitHub 而漏掉 R2 CDN 或官网！**
- 必须完整跑完 `scripts/release.ps1` 全链路，缺一不可：
  1. 更新版本号（`Cargo.toml` / `Cargo.lock`）、`CHANGELOG.md`、`README.md`、`README.en.md`、`ouuutput.conf.example`、`docs/REVISION-SAFETY.md`、`scripts/make-portable.ps1`；
  2. 编译打包 `dist\ouuutput-<ver>-win64.zip`（`scripts/make-portable.ps1 -Overwrite`）并同步更新本机 `F:\Tools\ouuutput` 运行实例（旧运行版如需备份只入本仓 `archive\`，并按下方规则收尾清理）；
  3. Git 提交、打 `v<ver>` tag 并推送到 GitHub（`origin main v<ver>`），发布 GitHub Release（含完整中文说明、zip 资产与 SHA-256 校验）；
  4. 上传便携包与 `latest.json` 到 Cloudflare R2 CDN（`media.ouuut.com`，走 `scripts/publish-r2.py --verify-full-sha` 核验）；
  5. 同步官网仓库 `F:\projects\cnjpinput`（`scripts/sync-release.mjs`）并部署 Cloudflare Pages（`https://input.ouuut.com/`），再将官网同步改动提交并推送到其远端。
- 只有用户明确说「只推 GitHub / 跳过 R2 / 跳过官网」时，才允许传 `-SkipR2` 或 `-SkipSite`；否则一律全推并逐项核对公网可访问与 SHA-256 一致。

## 仓库清洁、存档上限与构建残留清理（硬性收尾）
- **固定唯一存档目录 + 最多保留 2 份**：
  - 本项目所有版本备份 / 回滚存档**一律只放在项目内固定目录 `F:\projects\ouuutput\archive\`**（已在 `.gitignore` 中排除），按任务或版本建立独立条目。
  - **永远只留最新 2 份**：每次写入新存档后，按时间倒序**仅保留最新 2 份**，超出 2 份的更旧存档当场送入 Windows 回收站清理。
  - **严禁到处乱放**：禁止在 `F:\Tools\` 下生成平级备份目录（如 `F:\Tools\ouuutput-*-backup-*`），禁止向 `F:\archive\`、桌面、下载目录等外部路径散落备份、安装包或卸载残留。`F:\Tools\ouuutput\` 目录下永远只保留唯一现役运行实例。
- **大体积构建产物与临时残留「做完即自动清理」**：
  - 凡是可以从源码重新构建、或已推送至 GitHub Release / R2 CDN 的大体积构建/临时产物，**任务一完成必须自动清理掉**，不得留待用户手动清理：
    1. **打包中间目录与旧 zip（`dist\`）**：`make-portable.ps1` 生成的未压缩展开目录 `dist\ouuutput-<ver>-win64\`（~330MB/份）在打包或发版核验完成后**立即删除**；发版脚本完成 R2 与 GitHub Release 校验并更新本机后，**清理 `dist\` 下的展开目录与过时发版 zip**（`dist\` 不得堆积历史版本包）。
    2. **隔离构建目录（`target-*`）**：为绕开运行中文件锁或专项测试而新建的 `target-build\`、`target-test*`、`target-t14*` 等全部 `target-*` 临时编译目录，在部署或测试结束后**立即清理**，日常只保留默认 `target\` 作增量编译缓存。
    3. **置换锁文件与临时测试产物**：热更新改名产生的 `*.old-*` 临时二进制、`.runtime-src\_unzip-*` 解包残余、`tmp\` 下已核验完成的临时音频/脚本/日志，收尾时一并自动清除。
- **收尾验收必检**：任何编译、热部署、打包或正式发版任务，在向用户汇报完成前必须顺手自查 `F:\Tools\`、`F:\projects\ouuutput\` 根目录、`dist\`、`target-*` 与 `archive\`，确认**无超额存档（≤ 2 份）、无乱放备份、无大体积构建残留**。

