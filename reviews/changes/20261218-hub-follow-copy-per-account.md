# 20261218 账号中枢：复制跟随（定时任务随账号走 + 聊天历史完整复制）

## 1. 背景与授权
本人 2026-12-18 明确要求：workbuddy 账号中枢增加「定时任务跟随账号切换」能力——
- 定时任务：切到哪个账号哪个账号执行，每个账号的定时任务都一样；
- 聊天历史随切换：会话条目、完整对话正文（含工具调用记录）、所在分组、会话工作目录一起搬；
- **复制不是转移**：原账号数据一行不动，两个号各留一份，互不影响。

经本人确认三项关键决定：① 每账号一份任务（owner=自己、切到谁谁执行）；② 完整正文（jsonl/tool-results 等）复制；③ 自动去重（来回切换不滚雪球）。
本人知悉这是改写官方 workbuddy.db 的私有行为，要求切换前整库备份、失败可回滚。

## 2. 改动清单

| # | 改前 | 改后 | 文件/位置 |
|---|------|------|-----------|
| 1 | 跟随=搬移（UPDATE user_id/automations.owner），源账号丢失对话 | 跟随=复制（新 id 副本，源行不动）；国内/国际统一 | `account_ops/src/follow_copy.rs`（新）、`lib.rs` switch_account_full |
| 2 | 只复制会话行 + 轻量 json | 复制会话行 + 完整正文（jsonl/tool-results/acp-session/file-history/artifact-index），正文内旧 id 重写为新 id | `follow_copy.rs::session_files/copy_tree_rewrite` |
| 3 | 无 | 复制分组（新 id + 副本会话 space_id 映射）、定时任务（新 id + owner=目标 + running 清零）、session_usage、automation_runtime_state | `follow_copy.rs::copy_account_data_in_db` |
| 4 | 无去重，来回切换副本累积 | `hub_copy_map` 记录 origin→各账号副本，目标已持有则跳过 | `follow_copy.rs::origin_of/already_recorded/owns_original` |
| 5 | `repair_spaces()` 每次切换/启动把全库 spaces/automations owner 强行改成当前账号 | 复制模式（hub_copy_map 存在）下跳过归属对齐与跨账号同名分组合并 | `lib.rs::repair_spaces/spaces_need_repair` |
| 6 | 手动「复制会话」只复制会话条目（旧 copy_sessions） | 改用同一全量引擎，文案更新为「复制历史与任务」 | `main.rs::copy_sessions`、`api.js`、`tools.js`、`index.html` |
| 7 | 版本 0.7.26 | 0.7.27 | `Cargo.toml`、`tauri.conf.json`、`Cargo.lock`、CHANGELOG、README |

## 3. 证据与理由
- 本机真实 `~/.workbuddy/workbuddy.db` 实测：sessions 49/44 行分属两个 uid；automations 25 行原本全归单一 uid（`owner_user_id` 集中），与「任务不跟随」现象一致。
- 会话正文实测：单个 `projects/<enc-cwd>/<sid>.jsonl` 内含该 sid 约 1050 次引用，故复制正文必须做 id 重写，而非仅改文件名。
- 定时任务由客户端按 `owner_user_id == 当前登录 uid` 执行（沿用既有代码注释与 repair_spaces 的「任务全归当前号」语义推断），故每账号一份 owner=自己即可实现「切到谁谁执行」。证据级别：本机 schema + 既有实现推断，非官方文档确认。

## 4. 验证状态
- `cargo check`（全工作区，GNU 工具链）：通过，0 error。
- `cargo test -p account_ops`：全部套件通过（含新增 `tests/follow_copy.rs` 5 项：源不动/独立副本、任务 owner 与 running 清零、正文 id 重写、幂等往返去重、分组映射与同 uid noop）。
- `cargo clippy -p account_ops -D warnings`：新模块 0 警告；仅既有 `lib.rs:3318`（Windows PROCESSENTRY32W，非本次改动）在 GNU 工具链新 clippy 下报 field_reassign_with_default，未改动（MSVC 构建不触发）。
- **未验证**：真机切换后 WorkBuddy 客户端对「每账号一份同名任务」的调度行为（是否双跑/去重）需在客户端实际观察；本次仅保证数据层每账号独立、互不覆盖。

## 5. 生效方式与时点
- 代码层：下次构建发布（0.7.27）后生效。切换链路 `switch_account_full` 在 `migrate_sessions=true`（默认）时调用 `copy_account_data_auto`。
- 既有用户：`toolsCfg().migrateSessions` 默认 true，无需改设置；旧版已把任务搬到单一 uid 的历史数据，首次切换会按复制语义给目标账号补一份（源不动）。
- 本机核对：切换后查 `workbuddy.db` 的 `hub_copy_map` 表行数与各 uid 的 sessions/automations 计数；切换摘要会显示「已复制会话 N 条、任务 M 条、正文 K 个文件」。

## 6. 回退路径
- 代码回退：revert 本提交（或切回 v0.7.26 tag）。
- 数据回退：每次复制前整库备份到 `~/.workbuddy/workbuddy.db.follow-backup.<ts>`；切换前另有 `vault/<uid>/history/<ts>/workbuddy.db.bak`。用备份覆盖当前库即可回到复制前状态。
- 关闭功能：工具 → 切换语义 → 关闭跟随（`migrateSessions=false`），切换只换登录态，不动数据（但已产生的副本需手动清理或从备份还原）。

## 7. 关联提交
- 子仓库提交号：`a55b282`（feat(follow): per-account copy semantics for history and automations），已 push 到 origin/main。
- 变更记录：本文件 + CHANGELOG v0.7.27 条目。
- 测试：`tauri-app/src-tauri/crates/account_ops/tests/follow_copy.rs`。
