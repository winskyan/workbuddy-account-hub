# 20261219 账号中枢：源码构建/安装排障 + 三账号定时任务一致性修复

## 1. 背景与授权
本人 2026-12-19 提出两件事并逐项授权：
1. 反馈「源码编译的 WorkBuddy Account Hub 安装不上报错」，要求排查构建方式。
2. 强调账号切换语义（原话）：「不同账号定时任务一样，确保每个账号的定时任务一致的，切到哪个账号，哪个账号的定时任务开启，聊天记录拷贝到新的账号里，带有工程，不要都放到最外层了」，并要求先处理此项。

经交互确认：本人选择「授权全面修复」（三快照库 + live 库任务按 name 去重到每账号统一 8 条、当前账号全 ACTIVE、补 next_run_at、会话归到唯一工程、不动登录态）与「立即安装」（用新构建 setup.exe 覆盖安装）。本人知悉改多账号真实数据库有风险，修复前已在线备份。

## 2. 改动清单
| # | 项 | 改前 | 改后 | 文件/位置 |
|---|---|---|---|---|
| 1 | 构建排障 | `.build-env.sh` 重置 PATH 丢 node/npm → `npm: command not found`；`build.bat` 写死 `C:\code\workbuddy-account-hub`（本机不存在） | 构建时 source `.build-env.sh` 后把 node 目录补回 PATH；据此成功打出 v0.7.30 MSI + NSIS 安装包 | 构建脚本未改动，仅在执行时补 PATH；产物 `src-tauri/target/release/bundle/` |
| 2 | 三账号任务一致性 | win133 24 条 / d060d911 32 条 / f0b13e51 8 条，同名任务重复 3–4 份，状态/工程归属混乱 | 每账号按 name 保留 1 条 keeper，内容统一取 f0b13e51 完整版（8 类 × 22 内容列）；多余副本软删并归并 `session_settings`/`hub_copy_map`/`automation_runtime_state` | 新增 `scripts/fix_task_parity_20261219.py`（一次性脚本） |
| 3 | 状态语义 | 三账号快照状态混杂 | f0b13e51（当前账号）8 条全 ACTIVE + 未来 next_run_at；win133/d060d911 快照 8 条全 PAUSED + next_run_at=NULL（切到该账号时由 Hub `activate_account_automations` 自动启用） | 同上；算法复刻 Rust `tasks.rs::next_run_from_rrule` |
| 4 | 工程归属 | win133 8 条任务 space_id 指向他人工程；d060d911 3 条会话 space 为空 | 每账号 keeper 的 `space_id` 归到本账号唯一活跃 AI-Team 工程（win133→`7d972e3c`，d060d911/f0b13e51→`234f5d49`）；空 space 会话归位 | 同上 |
| 5 | 安装版本 | 安装目录 exe md5 `957eebb1…`、大小 18233856（非 v0.7.30） | 静默安装 v0.7.30 NSIS 包，安装目录 exe 大小 18101248 与新构建一致 | 旧 exe 备份 `workbuddy-account-hub.exe.pre-fix-20261219` |
| 6 | 数据备份 | 无 | 修复前在线备份 live + 3 快照库到 `~/.workbuddy-account-hub/vault/_backup-pre-fix-20261219-104044/`，4 库 integrity_check=ok | — |

## 3. 证据与理由
- 代码层已具备全部功能（v0.7.30）：`tasks.rs::activate_account_automations`（切到谁启用谁、按 name 归并重复、补 next_run_at）、`follow_copy.rs::unify_sessions_space`/`sync_automation_content`（会话带工程、内容同步），前序见 `reviews/changes/20261218-hub-v0730-follow-single-space-task-ownership-backup.md`。
- 本机真实数据（只读 SQL，2026-12-19 09:34–10:40）：三快照库任务 24/32/8 条、live 8 条（5 ACTIVE+3 PAUSED）；三库 8 类任务内容指纹逐类一致（取 f0b13e51 为模板）；每账号各有唯一活跃 AI-Team 工程。
- 构建实测：补回 node 路径后 `npm run tauri build`（GNU 工具链）成功产出 v0.7.30 MSI + NSIS 两个 bundle；`.rsrc` 多 manifest 仅为链接警告，不影响产物。
- 证据级别：本机真实数据库 / 真实构建产物；无外部回测，不涉及收益类结论。

## 4. 验证状态
- 修复前 4 库 `sqlite3.backup` 在线备份 + `integrity_check=ok`。
- 修复后核验（只读 SQL）：三快照库均 8 条、内容指纹一致 `2e85a15ab703`、`space_id` 无空、f0b13e51 全 ACTIVE 且 next_run_at 均为未来、win133/d060d911 全 PAUSED；live 8 条全 ACTIVE、无空 space、`active_no_future=0`；4 库 `integrity_check=ok`。
- 安装：NSIS `/S` 静默安装退出码 0，安装目录 exe 大小与新构建一致（18101248），旧版已备份。
- **未验证**：真机端到端切号（需官方客户端交互登录，本会话无法完成）；win133 登录态已被服务端吊销（401，见 `account_state.json`），需本人在官方客户端重新登录并回 Hub「备份当前」后才能切换。

## 5. 生效方式与时点
- 数据：修复已提交到 live 库与各快照库，WorkBuddy 下次读取即生效；切到 f0b13e51 时 8 条任务启用，切到 d060d911/win133 时由 Hub 自动激活该账号那份。
- 代码/安装：v0.7.30 已安装到本机；下次启动 Hub 即为新版。
- 核对：三快照库 `select count(*) from automations where deleted_at is null` = 8；`~/.workbuddy-account-hub/vault/_backup-pre-fix-20261219-104044/` 为回退点。

## 6. 回退路径
- 数据：停止 WorkBuddy/Hub 后，用 `_backup-pre-fix-20261219-104044/<账号>.db` 覆盖对应 `snapshot/workbuddy.db` 与 `~/.workbuddy/workbuddy.db`，删 `-wal/-shm` 即回到修复前。
- 安装：用 `workbuddy-account-hub.exe.pre-fix-20261219` 覆盖回旧 exe。
- 脚本：`scripts/fix_task_parity_20261219.py` 为一次性工具，不重跑即无副作用；删除即可移除。

## 7. 关联提交
- 本仓 commit（待写回）；父仓 `E:\AI-Team` submodule 指针（待写回）。
- 脚本：`scripts/fix_task_parity_20261219.py`。
- 前序：`reviews/changes/20261218-hub-v0730-follow-single-space-task-ownership-backup.md`。
