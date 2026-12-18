# 变更记录：回退本地修改到原始基线 + 通知显示在最上层（v0.7.26 基线）

## 1. 背景与授权

本人 2026-12-18 晚间反馈账号切换失败后，明确要求：「把我本地所有修改回退到原始基线的，加上点通知可以显示最上层，然后安装到本机」。本次为本人直接授权的回退 + UI 层级修复，不涉及交易/策略行为。

## 2. 改动清单

| 项 | 改前 | 改后 |
|----|------|------|
| 子仓库 `main` 分支 | `9115a78`（v0.7.29，本地领先 fork 远端 6 个提交：v0.7.27 follow-copy、v0.7.28 trial quota/notify、v0.7.29 follow-copy automation/space） | `887cfd6`（fork 原始基线 v0.7.26），原提交保留在本地分支 `backup/v0729-local` |
| `tauri-app/src/index.html` `.topbar` | 无 `position/z-index` | 增加 `position:relative;z-index:30`（topbar 因 backdrop-filter 各自形成层叠上下文，内部 `.notify-dropdown` 会被 DOM 在后的卡片盖住） |
| `tauri-app/src/index.html` `.toast` | `z-index:60` | `z-index:10000` |
| `tauri-app/src/index.html` `.notify-dropdown` | `z-index:70` | `z-index:10100` |
| `tauri-app/src/index.html` `.notify-detail` | `z-index:80` | `z-index:10200` |
| `tauri-app/src/render.js` `toast()` 动态 `#toast-box` | `z-index:60` | `z-index:10000` |
| 版本号 | 0.7.29 | 0.7.26（基线原值，未改） |

## 3. 证据与理由

- 回退理由：本人要求把本地对账户中枢的修改（v0.7.27–v0.7.29 的 follow-copy 复制语义等）全部回退到原始基线，恢复基线行为。
- 层级理由：基线 `index.html` 中 `.topbar`、`.card` 均含 `backdrop-filter`（各自形成层叠上下文），而 `.toast`（60）/`.notify-dropdown`（70）/`.notify-detail`（80）层级低于后渲染卡片的上下文叠加结果，会出现被遮挡。将 `.topbar` 提到 `z-index:30`，同时把通知类元素提升到 10000 段，确保 toast、通知中心下拉、通知详情均在所有内容之上。

## 4. 验证状态

- 构建：GNU 工具链 `cargo build --release --features tauri/custom-protocol` 成功（EXIT=0，3m17s；仅 `.rsrc multiple manifests` 无害链接警告），产物 exe 18,022,400 字节（2026-12-18 20:18）。
- 安装：已替换 `C:/Users/Administrator/AppData/Local/WorkBuddy Account Hub\workbuddy-account-hub.exe`（旧 v0.7.29 备份为同目录 `workbuddy-account-hub.exe.v29-20261218-2018`），启动后进程存活、`MainWindowTitle=WorkBuddy 账户中枢`。
- 未做：真机逐项点击验收 toast/通知下拉/详情在最上层（需本人界面确认）；账号切换实测（本机保险库 3 个账号登录态 `account_state.json` 均为 `revoked/401`，属登录态过期，需官方客户端重新登录后再验证）。

## 5. 生效方式与时点

- 已安装生效：2026-12-18 20:18 启动的 `workbuddy-account-hub.exe` 即回退基线 + 通知置顶版本。
- 核对方式：启动日志无 panic；界面点击消息图标下拉应浮于卡片之上，触发 toast 显示在右下角最上层。
- 远端状态：fork 远端 `origin/main` 仍为 `887cfd6`（v0.7.26 基线）；本地 v0.7.27–v0.7.29 提交保存在本地分支 `backup/v0729-local`，未推送/未强推。

## 6. 回退路径

- 代码回退：`git -C vendor/workbuddy-account-hub checkout backup/v0729-local`（恢复 v0.7.29 本地提交）；或丢弃本记录对应提交回到纯基线 `887cfd6`。
- 运行回退：安装目录保留 `workbuddy-account-hub.exe.v29-20261218-2018`（v0.7.29）及其他历史备份，可拷回覆盖。

## 7. 关联提交

- 子仓库提交：本次提交（在 `887cfd6` 之上，本地 main，未推送）。
- 关联文档：本文件；历史记录见分支 `backup/v0729-local` 下 `reviews/changes/20261218-hub-*.md`。
