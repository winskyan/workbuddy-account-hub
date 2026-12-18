# 20261218 账号中枢 v0.7.30：复制跟随改「单一工程」，定时任务每账号一份/切到谁启用谁，备份当前 + 自动备份 + 自动保存登录态

## 1. 背景与授权
本人 2026-12-18 在 v0.7.29（`c623a2c`，含通知置顶与复制跟随）之上提出五项要求（原话）：

> 「那给我修改原来的版本吧，带我们的修改的，版本，另外实现备份当前，实现自动备份 自动保存登录状态，
> 另外，复制的聊天记录带有工程，都放到一个工程里，另外，定时任务，每个账号都一份，保持一致，
> 现在一个账号好多定时任务了，目前只有咸鱼 ，公众号 100 102 定时任务，每个账号都有一份这个定时任务，
> 并且每个账号保持一致，切到哪个 账号，启用哪个账号的定时任务」

拆解为 5 项：(a) 恢复为我们改过的版本并在其上实现（基线 `c623a2c`，版本升 0.7.30）；
(b) 备份当前 + 自动备份 + 自动保存登录态；(c) 复制的聊天记录都归到同一个工程；
(d) 定时任务每账号一份、内容一致（4 类：闲鱼/公众号/100×5/102，共 8 条/账号）；
(e) 切到哪个账号就启用（ACTIVE）那个账号那份，其他账号暂停。本人明确授权修改代码并修本机数据。

## 2. 改动清单

| # | 项 | 改前 | 改后 | 文件 |
|---|---|---|---|---|
| 1 | (c) 复制会话工程 | 会话保留各自源 `space_id`（可能 <-含多条不同工程 / 指向别人的工程） | 每次复制选定唯一 `unified_space`（同名同路径复用 → 同路径复用 → 目标第一个活跃工程 → 克隆源主工程）；所有复制会话 `space_id = unified_space`，全部 `space_map` 指向同一工程；尾部 `unify_sessions_space` 把该账号名下 NULL/空/指向他人工程的会话也归位；补 `space_folders`/`space_library_folders` | `account_ops/src/follow_copy.rs`（807–895 段 + `unify_sessions_space` 687） |
| 2 | (d) 复制时任务同步去重 | 目标已有同名页时新增一条重复行（实测 4 组×8 类=32 条），内容以旧副本为准 | 目标侧按 `name` 归并：`pick_best_automation` 选 keeper（有工程 > ACTIVE > 最近更新 > 最早创建），同组多余行 `merge_dup_automation` 软删并改写 `sessions.session_settings`、`hub_copy_map`、删 `automation_runtime_state`；`sync_automation_content` 把 23 个内容列从源同步到 keeper；返回值新增 `automations_deduped`、`unified_space` | `follow_copy.rs`（900–1129 段、`merge_dup_automation` 608、`sync_automation_content` 634） |
| 3 | (e) 切号即启用 | 切换后任务状态/next_run_at 取决于副本，可能全 PAUSED | `switch_account_full` 在 `repair_spaces/spaces_fix` 之后无论是否复制模式都调 `activate_account_automations(&db,&target_uid)`：其他账号任务全部 PAUSED + `next_run_at=NULL`；目标账号按 name 归并重复、按 cwd 回填 space_id、全部 ACTIVE 并按 rrule 补未来 `next_run_at`（已为未来则保留）；结果摘要拼入 message，失败仅告警不阻断切换 | `account_ops/src/tasks.rs`（新建）、`account_ops/src/lib.rs`（1412 附近） |
| 4 | rrule 计算 | 无 | `next_run_from_rrule`：支持 `FREQ=WEEKLY\|DAILY\|HOURLY`、`INTERVAL`、`BYDAY`、`BYHOUR`、`BYMINUTE`、多行 `EXDATE:`（UTC 基础格式，本地时区比较）；400 天内搜索；无法解析返回 None，调用方兜底 now+300s | `tasks.rs` 117–228；`account_ops/Cargo.toml` 新依赖 `chrono = "0.4"` |
| 5 | (b) 备份当前 | 仅「备份所有账号」`backup_all` | 新增 Tauri 命令 `backup_current`（`snapshot_current`，含 token 的当前账号快照）；侧边栏按钮「备份当前」与「备份维护」面板按钮；前端 `backupCurrent()` + toast 显示 uid 与文件数 | `src/main.rs`（命令 + handler）、`src/index.html`、`src/core.js`（`backupCurrent`、expose 白名单） |
| 6 | (b) 自动备份 | 无（仅启动 4s 一次 `sync_current_snapshot` 在前端 `setInterval`） | 新线程 `spawn_auto_backup_guard`：启动 4s 首轮后每 5 分钟；读 `vault/tools.json` 的 `autoBackup`/`autoSaveLogin`（缺省 true）；`auto_backup_if_changed` 比较指纹（auth len+mtime_ns / workbuddy.db / db-wal / local_storage 文件数+总字节+最新 mtime_ns）与 `vault/<key>/.auto_backup_fp`，仅变化才 `snapshot_current` 并写指纹，避免刷爆 5 份上限；指纹里仅在 `db-wal` 非空（确有未 checkpoint 写入）时计入其 mtime，空 WAL 的客户端周期 touched 不算变化（`8acdacb`）；每次动作写 `vault/auto_backup_guard.log`（>64KB 截断） | `src-tauri/src/main.rs`（`spawn_auto_backup_guard`、`auto_guard_log`）、`account_ops/src/lib.rs`（`auto_backup_if_changed`、`current_data_fingerprint`、`file_stamp`） |
| 7 | (b) 自动保存登录态 | `sync_current_snapshot` 仅在快照缺失/`repo` 或迁移时动作 | 重写：live auth 与 `snapshot/auth.info` 字节不同（或快照不存在）就 `snapshot_current`，保证「切走→切回」写回最新 token；相同不写盘；返回 bool | `account_ops/src/lib.rs`（1720 附近） |
| 8 | 守护线程启动点 | 原在 `setup()` 内（依赖 WebView2 创建成功；本机排障时 WebView 渲染进程崩溃导致 `setup()` 永不执行，线程不跑） | 守护线程在 `run()` 单实例锁之后、`tauri::Builder` 之前启动，不依赖 `setup`；`AppHandle` 通过 `AUTO_GUARD_APP: OnceLock` 由 `setup` 注入，仅用于 `emit('auto-backup-result')`，未就绪时跳过并记日志 | `src-tauri/src/main.rs`（`run()`、`AUTO_GUARD_APP`） |
| 9 | 前端状态/开关 | 无 | `toolsCfg()` 补默认 `autoBackup=true`/`autoSaveLogin=true`；面板显示自动备份状态，`toggleAutoBackup()` 写 `vault/tools.json`；`activateTasksNow()` 调新命令 `activate_tasks_now` 立即启用当前账号任务；`render.js` 监听 `auto-backup-result` 写启动日志并刷新账号列表 | `src/api.js`、`src/render.js`、`src/index.html` |
| 10 | 版本 | 0.7.29 | 0.7.30 | `Cargo.toml`、`tauri.conf.json`、`Cargo.lock`、CHANGELOG |

本机数据修复（一次性，2026-12-18 22:47，备份 `workbuddy.db.v0730-cleanup-20261218-224745` 经 `sqlite3.backup` 在线备份 + integrity_check ok）：
- 33 行 automations（1 行历史已删）→ 每类保留 1 条、其余 24 条软删 + 引用归并：keep
  `b70ac199`(102)、`c75613f1/e7b0efe8/36800f23/f49578aa/32f5415a`(100×5，`36800f23` 原 PAUSED 已重启用)、
  `7cfbaf30`(闲鱼，13800 字最新版，旧 13061 字两行 `5248ed3a/4b56997f` 软删)、`d3b997f9`(公众号)；
  8 条全 `ACTIVE`、`space_id=234f5d49`、`next_run_at` 按 rrule 写入（102 23:10、闲鱼 23:00、公众号 12-19 07:00、100 五条 12-21 10:00/11:00/13:00/14:00/15:30）。
- 3 条 `space_id IS NULL` 会话（`42080650`、`7227d812`、`a1dd9cdf`）归 `234f5d49` → sessions 143 条全部在该工程。
- `automation_runtime_state` 剩 8 行；`sessions.session_settings` 指向已删任务 id 的计数 = 0。

## 3. 证据与理由
- 本机实测（2026-12-18 21:45–22:47，只读 SQL + 二进制字符串 + 进程/日志观测）：
  - `automations` 32 条有效行 owner 全为 `f0b13e51`，按 name 4 组×8 类；闲鱼组两版 prompt（13800 字 `b53ec913/7cfbaf30`、13061 字 `5248ed3a/4b56997f`），MD5 组内一致确认其余 7 类内容一致。
  - 任务/工程：目标名下 `234f5d49` 为唯一活跃「AI-Team」工程（`primary_folder_path=E:\AI-Team`, `deleted_at=-1`）；其余 4 个同名/同名变体工程均已 `deleted_at` 非空 → 统一到 `234f5d49` 是唯一合理落点。
  - 守护线程：把 `spawn_auto_backup_guard` 移到 `main()` 路径后在真实安装版验证 —— `vault/auto_backup_guard.log` 出现
    `[1797605134482] guard thread started` → `round begin` → `cfg auto_backup=true auto_save_login=true cfg_exists=true` →
    `sync_current_snapshot -> false` → `auto_backup -> Some uid=f0b13e51… files=17` → `round end, sleep 300s`；
    同时 `vault/f0b13e51…/.auto_backup_fp` 重建、`snapshot/` 17 文件更新时间戳、history 轮转为 5 份。
  - debug 版在「有 build-env PATH」shell 下 `ensure_single_instance` 的 `tasklist` 子调用阻塞（进程仅 1 线程、`Wait/LpcReply`）；
    另在本机非交互会话下 WebView2 渲染进程反复崩溃（`EBWebView/Crashpad/reports/*.dmp` 22:37–22:43 共 4 份、`Breadcrumbs` 只有 `RenderProcessGone`），
    导致原 `setup()` 内启动的线程永不执行 —— 这是把守护移到 `main()` 的直接依据。
  - 本机有多个 `WorkBuddy-app.exe` 在运行（用户正常使用），`workbuddy.db-wal` 随客户端写入增长；修复用 `BEGIN IMMEDIATE` + 在线备份，修后只读复核 8/8 ACTIVE，未被回滚。
- 证据级别：本机真实 DB / 真实二进制 / 真实日志；**无外部回测**，不涉及收益类结论。

## 4. 验证状态
- `cargo test -p account_ops --no-run` 编译全部测试通过；以最小 PATH 直接执行（规避 GNU 工具链 DLL 冲突）：
  - `tests/tasks.rs` 6 项全过：rrule 周/日/小时 + EXDATE 跳过；切换激活目标/暂停其他/space 回填/保留未来 next_run_at；重复任务合并（保留 keeper、软删 dup、改写 session_settings 与 hub_copy_map、清 runtime）；无 automations 表跳过不报错。
  - `tests/follow_copy.rs` 12 项全过（含新增 `copied_sessions_all_land_in_single_target_space`、`duplicate_target_automations_are_collapsed_and_content_synced`）。
  - `tests/repair_spaces.rs` 3、`tests/copy_sessions.rs` 6、`tests/account_key.rs` 5、`tests/delete_account.rs` 3、`tests/switch_semantics.rs` 1 全过。
- 真实 rrule 抽样（临时测试，未入库，已删）：8 条 keeper 的库内 `next_run_at` 与 `next_run_from_rrule` 计算**逐条相等**（`match=true`，均 > now）。
- `cargo build --release --features tauri/custom-protocol` 成功；安装目录 exe md5 `9ba417887e928e44e62f413e1a66c8ab` 与产物一致；启动后 PID 20772 `MainWindowTitle=WorkBuddy 账户中枢`、23–24 线程，守护日志/快照/指纹均按预期写入。
- **未验证**：
  - 真实交互桌面下 WebView 正常时 `setup()` → `AUTO_GUARD_APP` 注入后 `emit('auto-backup-result')` 的前端提示链路（本会话环境 WebView 崩溃无法触发 `setup`，仅验证到线程与落盘）。
  - 真机 **切号** 端到端（需在官方客户端交互登录/切号；本次只验证单元测试与本机当前账号数据修复）。
  - `auto_backup_if_changed` 仅在「删指纹/改 db-wal」条件下验证会写；连续两轮无变化应返回 `None` 的分支未经 5 分钟等待实测（逻辑为指纹相等即 None，已有单测通过）。

## 5. 生效方式与时点
- 立即生效（本机已安装 0.7.30 release 并已启动 PID 20772）。自动备份/自动保存登录态：启动后 4 秒首轮 + 每 5 分钟检查；`vault/tools.json` 可关（缺省 true）。
- 本机任务收敛：DB 已修，客户端下次读取即生效；`next_run_at` 已写入，客户端调度器将在对应时间触发（102 23:10、闲鱼 23:00、公众号 12-19 07:00、100 五条 12-21 起）。
- 核对方式：`vault/auto_backup_guard.log` 有 `guard thread started`/`round begin` 即守护在跑；`vault/<key>/.auto_backup_fp` mtime 随数据变化；`vault/<key>/history/` 有新 ts 目录；`sqlite3 ~/.workbuddy/workbuddy.db "select count(*),sum(status='ACTIVE') from automations where deleted_at is null"` → `8|8`。

## 6. 回退路径
- 代码：`git revert <本次 commit>`（或在子仓库回退到 `c623a2c`），重新 `cargo build --release --features tauri/custom-protocol` 覆盖安装；旧 exe 备份在安装目录 `workbuddy-account-hub.exe.v29-20261218-2018` 等。
- 数据：`~/.workbuddy/workbuddy.db.v0730-cleanup-20261218-224745`（在线一致性备份，修复前）；停止 WorkBuddy 后用该文件覆盖 `workbuddy.db` 并删 `-wal/-shm` 即回到 32 条旧布局。
- 自动备份/登录态功能可单独通过 `vault/tools.json` 的 `autoBackup:false` / `autoSaveLogin:false` 关闭，无需回退代码。

## 7. 关联提交
- 子仓库 `winskyan/workbuddy-account-hub`：本次 commit（见 `git log`，待写回）；父仓 `E:\AI-Team` submodule 指针 commit（待写回）。
- 前序：`c623a2c`（合并 v0.7.29 复制跟随 + 通知置顶）、`reviews/changes/20261218-hub-follow-copy-automation-state-and-space-binding.md`。
- 相关文档：`CHANGELOG.md` v0.7.30 段、`.workbuddy/memory/2026-12-18.md`。
