# 20261220 账户中枢 v0.7.33：当前账号健康点/需重登误报修复 + 左下角版本号显示

## 1. 背景与授权

- **发起人**：本人（工程所有者）2026-12-20 19:42 反馈三点：①当前账号仍显示红色小图标；②切到其他账号后当前账号仍显示"需要登录"；③软件左下角显示当前版本号。
- **问题**：`account_state.json` 里当前号 `3d354b9c` 残留 18:02 的 `revoked`（作为旧号被单会话顶掉时的记录），但实时 token 有效到 2027-01-17、侧栏却显示红点 + "需重登"。属状态显示与真实登录态脱节，非保存/登录功能失效。
- **风险知悉**：改的是状态对账（只动当前号）与前端显示逻辑，属 UI/执行行为变更；本人明确要求。版本升 0.7.33。证据级别：**本机真实 vault / 日志 / 实时 auth 文件取证**。

## 2. 改动清单

| # | 文件 | 位置 | 改前 | 改后 |
|---|------|------|------|------|
| 1 | `crates/account_ops/src/lib.rs` | 新增 `reconcile_current_state(vault, cur_key)` | 无 | 当前号只要 `login_for_account` 拿到 token（实时 auth 有效），就把状态机该条纠正为 ok：清 failures/needs_review/熔断、http=200、刷新 last_verified；不动其他账号 |
| 2 | `src/main.rs` | `get_all` 包装 | 只注入 `current_key` | 追加调 `reconcile_current_state`，使刷新后 `__accStates` 里当前号为 ok |
| 3 | `src/main.rs` | 新增命令并注册 `app_version()` | 无 | 返回编译期 `env!("CARGO_PKG_VERSION")`，供前端显示版本 |
| 4 | `src/render.js` | `showAccountList` badge 段 | 非当前号 revoked 显示"需重登"（当前号也受牵连） | 加 `!isCur` 条件：当前号永不显示"需重登" |
| 5 | `src/render.js` | `showAccountList` 健康点段 | 健康点读 `__accStates` 的 state（含陈旧 revoked） | 当前号强制 `pfState='ok'`、忽略状态机残留，绿点 + title「正常（当前登录账号，官方客户端实时维护）」 |
| 6 | `src/index.html` | 侧栏底部 | 无版本显示 | 加 `<div id="app-version">`，`margin-top:auto` 吸底 |
| 7 | `src/core.js` | `loadAll` | 无版本加载 | 调 `app_version` 填入左下角「WorkBuddy 账户中枢 · v0.7.33」 |
| 8 | `Cargo.toml` / `tauri.conf.json` / `Cargo.lock` | version | 0.7.32 | 0.7.33 |

未改动：其他账号的真实 revoked 状态、切换前体检 `guard_target`、续期阈值 28 天、删除守卫、自动备份/保存、官方接口。

## 3. 证据与理由

- 当前号实时有效：实时 auth `~/.workbuddy/auth/workbuddy-desktop.info` token 19:19 刷新、AT 到 2027-01-17；`decrypt_debug.log` 19:22 `load_login: OK uid=3d354b9c`。
- 状态机陈旧：`account_state.json` 里 `3d354b9c` 为 `revoked/401`、`last_verified` 18:02（切走期间被顶）；`d060d911`/`c1b177a2` 为 ok。
- 显示来源：`render.js:702-705` 的"需重登"徽标、`742-744` 的健康点均读 `window.__accStates`（来自 `get_all`/`account_states` 的状态机），因此陈旧 revoked 直接渲染成红点 + 需重登。
- 方案依据：当前号登录态由官方客户端实时维护，能 `load_login` 即为在用；只纠正当前号、不碰其他号的真实吊销，避免让 `guard_target` 放行切到死 token。

## 4. 验证状态

- `cargo test -p account_ops --no-run`（GNU 工具链）编译通过；`cargo test -p account_ops --test delete_account` 4 项过（前序 v0.7.32 用例未受影响）。
- `cargo test -p account_ops --no-run` 覆盖新增 `reconcile_current_state` 编译。
- 构建 v0.7.33 安装包成功、安装覆盖、exe FileVersion 核验（见第 5/7 节）。
- **未验证 / 原因**：真实 GUI 下红点转绿、"需重登"消失、左下角版本号显示未做端到端截图（本会话 WebView 环境不稳定）；逻辑靠代码审查与编译保证。切号端到端同上。
- 如实区分：工程编译通过 ≠ GUI 已实测。

## 5. 生效方式与时点

- **代码**：需重新编译安装 v0.7.33（Rust/前端均内嵌 exe）。
- **状态对账**：新版 Hub 启动、`get_all` 首次加载即纠正当前号状态机（即时）；旧 exe 不会触发。
- **本机核对方法**：
  - 侧栏左下角显示「WorkBuddy 账户中枢 · v0.7.33」。
  - 当前账号行健康点为绿色、无"需重登"字样。
  - `account_state.json` 里当前 key 的 `state` 变 `ok`、`failures=0`、`needs_review=false`。
- **注意**：切到别的号后，原号若真被官方单会话顶掉会重新变 revoked（真实状态，正确）——那是单会话机制，不是本次误报。

## 6. 回退路径

- **代码**：`git revert <本提交>`（submodule 内 + 父仓指针），重新构建安装。
- **配置级止血**：状态对账只改当前号，如需临时关闭可回退 `get_all` 里那一行调用，不影响其他功能。
- **备份**：改动前 v0.7.32 commit `4a6ed30`、已装 exe 备份 `workbuddy-account-hub.exe.bak-20261220-1937`（v0.7.31）保留。
- **风险边界**：只纠正当前号；若当前号其实已被吊销但 `load_login` 仍能解出旧 token（极端），会短暂显示正常——但当前号本就是客户端在用的号，概率极低，且下次现场探测会纠正。

## 7. 关联提交

- 关联变更：CHANGELOG v0.7.33 节；前序 `reviews/changes/20261220-hub-v0732-delete-guard-race-fix.md`。
- 关联 commit：本文件随 submodule v0.7.33 提交入库，父仓更新 submodule 指针。
- 项目日志：`.workbuddy/memory/2026-12-20.md` 19:42 段。
