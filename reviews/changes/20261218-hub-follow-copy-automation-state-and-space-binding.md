# 20261218 账号中枢：修复复制跟随后「定时任务全关闭」「任务与会话落在工程外」

## 1. 背景与授权
本人 2026-12-18 切换账号（d060d911 → f0b13e51，切换前 w = d060d911）后反馈两件事：
1. 「切到当前，为啥，定时任务还是关闭的，没有开启」；
2. 「切换拷贝的任务，也没有对应工程里，都在工程外面」。
并要求排查「切 w133 一直失败，也查不到登录状态」。

根因经本机真实 `~/.workbuddy/workbuddy.db` + 客户端 5.13.2 `app.asar` 侧栏查询逻辑只读排查确认（见第 3 节），
属于 v0.7.27「复制跟随」引擎的缺陷 + 一处客户端行为认知错误，不是客户端 bug。本人授权按排查结论修复代码并修数据。

## 2. 改动清单

| # | 改前 | 改后 | 文件/位置 |
|---|------|------|-----------|
| 1 | 同名定时任务多条历史行时 `LIMIT 1` 取到 PAUSED 旧行 → 副本全 PAUSED、`next_run_at=NULL` | 按 `ACTIVE` > 有 `next_run_at` > 最近更新 选源行，并排除「本身是副本」的行 | `account_ops/src/follow_copy.rs::pick_best_automation` |
| 2 | 目标已有同名副本时直接跳过（旧副本 PAUSED 无法恢复） | 命中 `hub_copy_map` 的副本按源状态**只升不降**同步：源 ACTIVE 则置 ACTIVE + `COALESCE(next_run_at, 源)`；并回填 `space_id` | 同上「2.1)」段 |
| 3 | 任务 `space_id` 原样复制（实测全为 NULL），客户端侧栏把任务归到工程外 | 复制后按 `cwds[0]` 匹配目标账号自己的同路径工程回填 `space_id`（多工程且路径不匹配不硬绑） | `follow_copy.rs::backfill_automation_space` |
| 4 | 分组只克隆 `spaces` 行；`space_folders` 不复制；同名复用不看路径 | 复用条件改为「同名 + 同路径（主/创建路径归一化比较）」；复制/补全 `space_folders`、`space_library_folders` | `follow_copy.rs::load_spaces / find_target_space / ensure_space_folders / ensure_space_library_folders` |
| 5 | 会话 `session_settings.conversationTags.automationId` / `subRunId` 仍是源账号任务 id | 复制会话时按 `automation` old→new 映射（无映射按任务名回退）重写 JSON | `follow_copy.rs::remap_session_settings` |
| 6 | 目标账号名下指向「别人账号工程」的会话不处理 → 落到工程外 | 复制尾部归位：按源工程同名/同路径找到目标自己的工程后重定向；无匹配且目标仅一个工程时兜底 | `follow_copy.rs::adopt_foreign_spaces`；`lib.rs::repair_spaces` 第 4 步；`spaces_need_repair` 复制模式下也检测该情况 |
| 7 | 切换摘要不含归位/目录/标签统计 | 摘要新增「目录行」「标签重写」「会话归位」「任务状态同步」字段（JSON 返回） | `follow_copy.rs` 返回值 |
| 8 | 被服务端吊销的账号仍显示「切换」按钮，点了必被拒且原因埋在弹窗里 | 状态 `revoked`/`expired` 的账号直接显示「需重登」徽标 + tooltip 写明「在官方客户端重新登录后回 Hub 点备份当前」 | `tauri-app/src/render.js::showAccountList` |
| 9 | 版本 0.7.28 | 0.7.29 | `Cargo.toml`、`tauri.conf.json`、`Cargo.lock`、CHANGELOG |

## 3. 证据与理由
本机实测（2026-12-18 18:34 切换后，只读 SQL）：
- `automations.owner_user_id = f0b13e51` 的 8 条全 `PAUSED`、`next_run_at=NULL`、`space_id=NULL`；
  `hub_copy_map(kind='automation')` 显示 8 个 `copy_id` 的 `origin_id` 指向 d060d911 同名的 **PAUSED** 旧行
  （`8616d417/0a6dd0df/633b92f1/1f7187ff/58174f3e/4a0f8dc8/f65c9032/b53ec913`），而 d060d911 名下有 6 条 ACTIVE
  （`948dcdd0/2c3290dd/7d4aff11/6061674c/96b6067a/d5fbe4dc`，next_run_at 已排期）→ 第 1、2 项根因成立。
- `migration_meta['automation_space_backfilled_v1:f0b13e51']=1`（客户端一次性回填已被门控）→ 第 3 项根因成立。
- `space_folders` 只有 3 行（ac257793、1be48c60、7d972e3c），f0b13e51 的副本工程 `234f5d49`/`a4a6f8e3` **无任何行** → 第 4 项。
- f0b13e51 名下 97 条活跃会话中 68 条 `is_background_automation=1`，其 `session_settings` 的 `automationId`
  **0 条**指向 f0b13e51 的 8 个副本 id，全部指向 d060d911 的 automation → 第 5 项。
- f0b13e51 名下 53 条会话 `space_id='7d972e3c…'`，该工程 `user_id=d060d911`；客户端 `listSpacesWithCounts(uid)`
  只列 `spaces.user_id=当前uid`，`sidebar-list-snapshot.json` 实测 53 条 item 的 DB space_id 仍指向它 → 第 6 项。
- 5.13.2 `app.asar`：`sidebarTaskCte` 按 `automationId` 聚合，`ACTIVE_SPACE_EXISTS` 只认 `spaces.id` 存在，
  `backfillAutomationSpaceIdsOnce` 以 `migration_meta['automation_space_backfilled_v1:<uid>']` 为门控。
- 关于 w133：客户端日志 `username/userNickname = "win133"` 对应 uid `3d354b9c-dcba-4745-a2a7-ddedf9c2b369`；
  Hub `vault/account_state.json` 该账号 `state=revoked, http_status=401, failures=1, needs_review=true`，
  `events.jsonl` 12-18 18:09:30 / 18:34:01 两次 probe 均 401；15:10 时还是 200。即**登录态被服务端吊销**，
  `guard_target` 按设计返回 `TARGET_REVOKED`。不是 Hub 坏了，也无法由 Hub 自动恢复（RT 已失效，只能官方客户端重新登录）。
  证据级别：本机状态文件 + 客户端日志；**未验证**是否有其他账号会连带吊销它，仅记录时间线相关。

## 4. 验证状态
- 新增 5 项回归测试（`tests/follow_copy.rs` 宽表夹具，复现真实 schema）：
  `automation_copy_picks_active_row_not_paused_duplicate`、`existing_paused_copy_is_reactivated_when_source_is_active`、
  `space_folders_are_copied_for_same_path_reuse`、`foreign_space_sessions_are_adopted_by_targets_own_space`、
  `session_settings_automation_id_is_rewritten_to_target_copy`。
  原有 5 项 + 新增 5 项共 **10 项全部通过**（GNU 工具链，`follow_copy-*.exe` 直接执行，1.13s）。
- `account_key` 测试 5 项通过。
- 首次实现踩到 SQLite `?1/?2` 与裸 `?` 混用绑定错位（`existing_paused_copy…` 失败），已改统一编号并通过。
- **本机构建环境注意**：rustc GNU target 自带旧版 self-contained `libstdc++.a`，会抢先于 WinLibs 的被链接，
  报 `std::__get_once_callable`/`nanosleep64` 未定义。解决：`.build-env.sh` 里 `RUSTFLAGS` 加 `-L native=<WinLibs/lib>`，
  PATH 把 MinGW `bin` 放前、rustup gnu toolchain `bin` 放后。该脚本为本地构建辅助，**不入库**（`.gitignore` 未含，提交时排除）。
- release 应用（`cargo build --release --features tauri/custom-protocol`）重新编译，见第 5 节。
- **未验证**：真机切换后客户端对「修好的 ACTIVE 副本」是否立即排期（`next_run_at` 取自源账号时间戳，
  若已过期客户端是否重新计算需观察）；本机数据修复后需在客户端实际确认任务出现在工程内并触发。

## 5. 生效方式与时点
- 代码层：0.7.29 构建并覆盖安装到 `%LOCALAPPDATA%\WorkBuddy Account Hub\` 后生效。
  下次切换（`migrateSessions=true`）走 `copy_account_data_auto` → 新引擎；已存在的副本按「2.1)」段自动升级。
- 已产生的坏数据（本机）：备份 `workbuddy.db` 后直接修
  - f0b13e51 的 8 个任务：3 条对应源为 ACTIVE 的置 `ACTIVE` + 补 `next_run_at`（其余 5 条源本就是 PAUSED，保持 PAUSED 由本人决定是否启用）；
  - 8 条任务 `space_id=234f5d49`（E:/AI-Team 工程）；
  - 53 条 `space_id=7d972e3c…` 的会话改 `234f5d49`；
  - 为 `234f5d49`/`a4a6f8e3` 补 `space_folders` 行；
  - 68 条后台会话的 `automationId` 重写为对应目标任务副本 id（按源 automation 名匹配）。
- 核对：重新打开客户端，看侧栏任务是否在「AI-Team」工程内、状态为启用、`next_run_at` 非空；`workbuddy.db` 复查
  `automations WHERE owner_user_id=f0b13e51` 的 status/next_run_at/space_id 与 `sessions` 的 space_id。
- 关于 w133：无法由 Hub 恢复，必须在官方 WorkBuddy 客户端用 win133 重新登录，再回 Hub 点「备份当前」更新
  `vault/3d354b9c…/snapshot/auth.info`，之后才能切换；新版 UI 会显示「需重登」而不是可点的「切换」按钮。

## 6. 回退路径
- 代码回退：revert 本提交（回到 v0.7.28）。
- 数据回退：修复前备份 `~/.workbuddy/workbuddy.db.fix-backup.<ts>`；恢复用该备份覆盖即可。
- 本次代码改动均只在复制引擎和 UI 徽标；关闭「会话跟随」（`tools.migrateSessions=false`）则不触发复制引擎。

## 7. 关联提交
- 子仓库提交：`6483b4f`（[FIX] follow-copy: keep automation ACTIVE state, bind space, rewrite session automationId (v0.7.29)）。
- 关联：`reviews/changes/20261218-hub-follow-copy-per-account.md`（v0.7.27 记录）、CHANGELOG v0.7.29。
- 测试：`tauri-app/src-tauri/crates/account_ops/tests/follow_copy.rs`。
