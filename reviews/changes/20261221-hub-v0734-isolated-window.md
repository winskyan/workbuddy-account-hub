# 20261221 Hub v0.7.34：账号行「独立窗口」按钮（多号同时在线）

## 1. 背景与授权
- 本人 2026-12-21 08:43 起反馈「刚登录的 WorkBuddy 账号又需要登录」；08:54 明确诉求「Hub 保持多个账号同时登录、一键领取积分、随时切换账号」；09:xx 在方案中两次确认要「集成进 Hub 按钮」而非脚本。
- 授权范围：改 Hub 源码、重新编译安装；不碰官方客户端本体、不绕登录、不改默认实例 `~/.workbuddy`、不动 vault 快照。
- 风险知悉：同机多号共享硬件指纹（qimei.dll + `X-Device-Token`），服务端是否判异常未知；RT 争抢风险已知悉。证据级别为**官方 app.asar 源码逐行核对 + 本机 vault/auth 实况取证**，非推测。

## 2. 改动清单
| 文件 | 改前 | 改后 |
|------|------|------|
| `crates/account_ops/src/lib.rs` | 无隔离实例能力 | 新增 `instance_number_for(key)`（uid→稳定编号 2-99，FNV-1a）+ `launch_isolated_instance(vault,key)`：建 `~/.workbuddy-N/{auth,app}`、复制快照到隔离 auth.info、清理 sidecar、带 `WORKBUDDY_CONFIG_DIR/USER_DATA_DIR/INSTANCE_NUMBER` 环境变量启动 app.exe |
| `src/main.rs` | 无 `launch_isolated` 命令 | 新增 `#[tauri::command] launch_isolated(uid)`（catch_unwind 兜 panic），注册进 `generate_handler!` |
| `src/core.js` | 无 | 新增 `launchIsolatedWindow(uid)`，加入 expose 列表 |
| `src/render.js` | 账号行仅「切换 + ⋯」 | 有快照的账号行加「独立窗口」按钮（secondary 样式），调 `launchIsolatedWindow(k)` |
| `Cargo.toml`/`Cargo.lock`/`tauri.conf.json` | 0.7.33 | 0.7.34 |
| 现有 `switch_account` / `checkin_all` / 快照机制 | 原样 | **未改动**（一键签到依赖快照，不能破坏） |

## 3. 证据与理由
### 顶号根因（纠正既有认知）
- `CHANGELOG.md` v0.6.x 实测：hub 在**单一 auth 目录**里整份替换 `auth.info` → 客户端 5.12+ `auth-loss-observer` 判 `confirmed_expiry` → 强制登出 + 调 `/v2/auth/logout(revokeServerSession:true)` → 把另一个号 refreshToken 连根吊销（`invalid_grant: refresh token revoked`）。
- 故「同一时刻仅一个号在线」是**单目录切号**的后果，不是服务端对同机多号的硬限制。多实例各自独立 auth 目录后，替换事件不发生，连锁不触发。
### 多开是官方原生能力（app.asar 5.13.2 源码）
- `/main/workbuddy-paths.js`：`resolveWorkbuddyConfigDir()` = `WORKBUDDY_CONFIG_DIR` || `~/.workbuddy`；`getWorkbuddyUserDataDir()` = `WORKBUDDY_USER_DATA_DIR` || `<configDir>/app`。
- `/main/index.js`：`acquireSingletonLock()` 用 `app.requestSingleInstanceLock()`，按 userData 目录隔离。
- `/main/auth-storage-location.js`：`resolveDaemonAuthFilePath()` = `<WORKBUDDY_CONFIG_DIR>/auth/<id>.info`。
- `detectInstanceNumber()` / `deriveDefaultAppName()` / `deriveDefaultSchemes()`：`WORKBUDDY_INSTANCE_NUMBER` 生成独立 app 名与 deeplink scheme。

## 4. 验证状态
- [x] JS 语法 `node --check` 通过（core.js / render.js）。
- [x] `cargo check` 通过（3m05s，Finished dev profile，无错误）。
- [x] `cargo build --release` 通过（2m45s，仅 1 个无害的 `.rsrc merge failure: multiple non-default manifests` 链接警告），产物 exe sha256 `4674648e...`。
- [x] 安装核验：新 exe FileVersion=0.7.34；关闭旧 Hub（PID 2848）→ 备份 `.bak-20261221-0908` → 覆盖 → 清残留锁 → 重启，新 Hub PID 6328 正常运行；WorkBuddy 客户端 7 进程全程未动，当前会话未中断。
- [ ] GUI 端到端未验证：WebView 白屏为本项目本机既有渲染问题，且其父进程 WorkBuddy-app 正跑着当前会话，不能中断；按钮可见性/点击效果待用户下次正常打开 Hub 验证。
- 诚实边界：本改动解决「登录态互相顶掉」，不解决「官方是否允许同机多号」的政策/风控问题；未做多设备并发续期验证。

## 5. 生效方式与时点
- 需重新编译安装 Hub（覆盖 exe，备份旧版）并重启 Hub 进程后生效。
- 本机核对：Hub 侧栏每个有快照的账号行出现「独立窗口」按钮；点后 `Get-CimInstance Win32_Process` 出现带 `--user-data-dir=...\.workbuddy-N\app` 的 WorkBuddy-app.exe，且 `~\.workbuddy-N\auth\workbuddy-desktop.info` 存在。
- 同一账号每次映射到同一实例号（uid 稳定哈希），重开还是那个窗口。

## 6. 回退路径
- 单功能回退：删 `launch_isolated` 命令注册 + 前端按钮 + `launch_isolated_instance` 函数，版本回退，重新编译。
- 整批回退：用安装目录里 `.bak-20261221-<HHMM>` 的旧 exe 覆盖还原；删 `~\.workbuddy-N` 隔离目录（不影响默认实例与 vault）。
- 无不可逆改动：所有改动只在 Hub 源码与新建的 `~/.workbuddy-N`，不写默认 auth.info、不删快照、不改自动化。

## 7. 关联提交
- 同批提交 main（submodule 仓 workbuddy-account-hub）：见本轮 git log；父仓 submodule 指针随后备批提交。
- 相关：`infra/tools/launch-workbuddy-instance.ps1` + `infra/config/automations/changes/20261221-workbuddy-multi-instance-launcher.md`（同日脚本方案）；`.workbuddy/memory/2026-12-21.md` 全天诊断。
