# 20261221 Hub v0.7.34 重建修复：补 `tauri/custom-protocol`，解决打开显示「无法访问此页面」

## 1. 背景与授权
- 本人 2026-12-21 09:32 反馈「工程里的 hub 软件，打开显示无法访问此页面」。
- 上下文：今天 09:07 安装的 v0.7.34（独立窗口功能）是用裸 `cargo build --release` 构建的，09:08 覆盖安装后启动即报 WebView「无法访问此页面」。
- 授权范围：重新构建 Hub、覆盖安装目录 exe、重启 Hub 进程；不碰官方客户端、默认 `~/.workbuddy`、vault 快照与账号数据。
- 风险知悉：覆盖安装目录 exe 属可逆操作（旧 exe 已备份）；重启 Hub 不影响正在运行、承载当前会话的 WorkBuddy-app 进程。证据级别为**本机构建产物哈希 + 既有变更记录明确约束 + 进程/窗口核验**。

## 2. 改动清单
| 文件 | 改前 | 改后 |
|------|------|------|
| 安装目录 `workbuddy-account-hub.exe` | 09:07 裸 `cargo build --release` 产物，sha256 `4674648e5df2484808a44e8f6260457d1410b46cfdbf33663b6e73b3b36253c2`，18,193,408 B | 带 `--features tauri/custom-protocol` 重建，sha256 `e4c074921291eded678f9c8327ccd490e435a5e612c024f1e88cda54684e725f`，18,237,952 B |
| 安装目录备份 | 无 | 新增 `workbuddy-account-hub.exe.bak-20261221-0938`（本次替换前的旧 exe） |
| `.instance.lock` | 09:33:41 残留 | 替换前清除 |
| 源码 / `Cargo.toml` / `tauri.conf.json` | 0.7.34 | **未改动**（版本号、功能均不变） |

## 3. 证据与理由
- `Cargo.toml` 中 `tauri = { version = "2", features = [] }`，未启用 `custom-protocol`；Tauri CLI 的 `tauri build` 会自动带上该 feature，但裸 `cargo build --release` 不会。
- `reviews/changes/20261218-hub-trial-cycle-quota-and-notify-zindex.md` 第 41 行明确写：「构建命令须带 `--features tauri/custom-protocol`，否则启动连 dev server 打不开页面（见 2026-12-18 日志）」。
- `tauri.conf.json` 的 `devUrl` 为 `http://localhost:5173`，`beforeDevCommand: node dev-server.mjs` 但该文件在工程里不存在；缺 `custom-protocol` 时 release 产物回退去连 devUrl → WebView 显示「无法访问此页面」。
- 新产物体积比旧版大 44,544 B，符合前端资源经自定义协议内嵌的预期；哈希与 09:08 安装记录里的 `4674648e...` 不同，证明 feature 确实生效。

## 4. 验证状态
- [x] `source .build-env.sh && cargo build --release --features tauri/custom-protocol` 成功（3m17s，仅 1 个无害 `.rsrc merge failure` 链接警告）。
- [x] 新产物 sha256 与旧版不同，体积增大，确认重建而非复用缓存。
- [x] 关闭旧进程（原 PID 5044）→ 备份 → 覆盖 → 清残留 `.instance.lock` → 启动，新进程 PID 12356，`MainWindowTitle=WorkBuddy 账户中枢`、`Responding=True`。
- [ ] 页面渲染端到端未做 GUI 截图验证（本机无可用截图通道；变更记录 20261221 亦注明 WebView 白屏为本项目本机既有渲染问题）。以进程/窗口正常 + feature 根因消除作为工程侧通过依据，界面最终由本人目视确认。

## 5. 生效方式与时点
- 立即生效：安装目录 exe 已替换、Hub 已重启（2026-12-21 09:37）。
- 本机核对：打开 Hub 窗口应显示账户列表而非「无法访问此页面」；左下角版本号仍为 v0.7.34；有快照的账号行应出现「独立窗口」按钮。
- 后续构建硬约束：release 构建一律用 `npm run tauri build` 或 `cargo build --release --features tauri/custom-protocol`，**禁止裸 `cargo build --release`**（可跑 `cargo check`，但产物不能安装）。

## 6. 回退路径
- 运行回退：关闭 Hub，把 `workbuddy-account-hub.exe.bak-20261221-0938` 拷回覆盖 exe 并重启（回到 09:07 的旧 v0.7.34，页面仍会打不开，仅用于保留现场）。
- 更稳回退：用 `workbuddy-account-hub.exe.bak-20261220-1950`（v0.7.33，已验证可用）覆盖，界面少一个「独立窗口」按钮但可正常打开。
- 源码未改动，无需 `git revert`。

## 7. 关联提交
- 本记录文件随本次修复提交；源码无变更。
- 关联：`20261221-hub-v0734-isolated-window.md`（引入本次问题的构建)、`20261218-hub-trial-cycle-quota-and-notify-zindex.md`（custom-protocol 约束出处）。
