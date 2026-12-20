# 20261220 账户中枢 — 自动续期阈值 7→28 天（账号保活约一个月）

## 1. 背景与授权

- **发起人**：本人（工程所有者）2026-12-20 明确要求「动手，改掉，至少要一个月能保持登录就行」。
- **问题**：本机 4 个 WorkBuddy 账号总是自动过期、不能持久保持登录，`account_state.json` 长期有 2 个号处于 `revoked`（401）。
- **风险知悉**：改的是自动续期阈值，属配置/调度行为变更。用户明确要求"至少一个月"，接受 RT 轮换（旧 RT 作废、Hub 有备份）的既有代价；不触碰官方单会话策略。证据级别为**本机 vault 真实数据取证**（非推测）。

## 2. 改动清单

| 文件 | 配置键/位置 | 改前 | 改后 |
|------|------|------|------|
| `tauri-app/src-tauri/src/main.rs` | `spawn_renew_guard` → `auto_refresh_sweep(Some(...))` | `Some(7)` | `Some(28)` |
| `tauri-app/src-tauri/src/main.rs` | `auto_refresh_sweep` → `let days = days.unwrap_or(...)` | `7` | `28` |
| `tauri-app/src/api.js` | 守护开启提示文案 | 「仅续期 7 天内过期」 | 「续期 28 天内过期（保持约一个月登录态）」 |
| `tauri-app/src/api.js` | 手动扫描 `invoke('auto_refresh_sweep', { days })` | `7` | `28` |
| `tauri-app/src/index.html` | 阈值说明文案 | 「剩余 < 7 天」 | 「剩余 < 28 天」 |
| `tauri-app/src-tauri/Cargo.toml` | `version` | `0.7.30` | `0.7.31` |
| `tauri-app/src-tauri/tauri.conf.json` | `version` | `0.7.30` | `0.7.31` |
| `CHANGELOG.md` | 顶部 | — | 新增 v0.7.31 节 |

未改动：守护周期（30 分钟）、账号间限速（400ms）、跳过当前登录账号、`refresh_account` 四道保险、官方接口与协议。

## 3. 证据与理由

- **本机 vault 实测**（`C:\Users\Administrator\.workbuddy-account-hub\vault`，2026-12-20 18:44）：
  - `tools.json` = `{"migrateSessions":true,"autoRenew":true}` → 守护已开，排除"开关没开"。
  - 4 个账号快照 AT 剩 27–28 天、RT 剩 29–30 天、均加密信封正常；但 `account_state.json` 中 `f0b13e51`、`3d354b9c` 为 `revoked`/401。
  - `events.jsonl` 显示反复 `switch` + `probe 401`，符合官方单会话互相顶掉。
- **归因**：阈值 7 天 < 所有快照 AT 剩余（27–28 天）→ `auto_refresh_sweep` 中 `left_ms < days*24h` 恒为 false → 守护从不调用 `refresh_account`。快照只能自然衰减，revoked 号无自救机会。这是"开关已开却仍失效"的确定性解释。
- **方案依据**：CHANGELOG v0.6.17 已用真实账号实测——续期成功后 `refreshExpiresIn` 重置满 60 天、RT 寿命顺延可无限保活。故把阈值提到接近 AT 寿命（28 < 30），让守护在 AT 最后 2 天续期即可持续保鲜。

## 4. 验证状态

- **工程验证**：`npm run tauri build` 编译通过、产物版本更新为 0.7.31（见第 7 节与构建输出）。
- **逻辑验证**：改后阈值 28 天 < 本机快照 AT 27–28 天，`need` 判定转为 true，守护将对非当前账号实际调用续期。
- **未验证 / 原因**：
  - 未验证守护连续运行 30 天后 AT 是否稳定维持 28–30 天（需时间，非代码问题）。
  - 未做多设备/多 Hub 实例并发续期验证（本机单实例场景；并发抢 RT 风险见第 6 节）。
  - 2 个已 revoked 号能否被救回取决于其 RT 是否被服务端连根吊销：能则自动恢复，不能则需重登（CHANGELOG v0.6.17 反例 `invalid_grant: Session doesn't have required client`）。
- 如实区分：**工程通过 ≠ 收益已验证**；"至少一个月保活"是基于 RT 顺延实测的机制保证，长期效果需运行观察。

## 5. 生效方式与时点

- **生效方式**：需重新编译并运行新版 Hub（前端 + Rust 逻辑均内嵌 exe，源码改动不自动作用于旧 exe）。
- **时点**：新版 Hub 启动后守护线程首轮在 2 分钟后执行，此后每 30 分钟一轮；阈值 28 天立即生效。
- **本机核对方法**：
  - exe 版本：产物文件名/属性含 `0.7.31`。
  - 运行时：`vault/<uid>/snapshot/auth.info` 的 `auth.lastRefreshTime` 在守护轮次后更新，`expiresAt`/`refreshExpiresAt` 距当前约 30/60 天。
  - 守护有事件推送 `renew-guard-result`（仅 refreshed/failed > 0 时 emit）。

## 6. 回退路径

- **单项回退**：把 `main.rs` 两处 `28` 改回 `7`（`Some(7)` 与 `unwrap_or(7)`），前端文案与 `days` 同步改回，重新 build。
- **整批回退**：`git revert` 本提交（submodule 内 revert + 父仓 submodule 指针 revert）。
- **配置级止血（不改代码）**：`autoRenew` 置 false 即停守护，恢复纯手动续期。
- **备份**：改动前 v0.7.30 的 commit `e2b27d0` 与已构建产物 `target/release/` 保留，可随时切回。
- **风险边界**：阈值 28 天会让守护对"接近到期"的号更积极续期，RT 轮换更频繁；若同一账号在别处（另一台机器/另一个 Hub 实例）也在续期，可能互踢。本机单实例无此问题；多实例用户应保持仅一处开守护。

## 7. 关联提交

- 关联变更：CHANGELOG v0.7.31 节。
- 关联 commit：本文件随 submodule v0.7.31 提交入库（`[FIX] auto-renew threshold 7 to 28 days for month-long login`），远端推送后 commit hash 见 git log；父仓仅更新 submodule 指针。
- 关联项目记录：本文件即策略修改记录本体；CHANGELOG v0.7.31 节为版本说明。
