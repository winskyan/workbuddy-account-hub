# 20261220 账户中枢 v0.7.32：修复切号竞态导致的"当前账号被误删/隐藏"与删除守卫加固

## 1. 背景与授权

- **发起人**：本人（工程所有者）2026-12-20 19:25 明确要求「一起做，确保所有账号能保存上，登录状态也能保持住，也能正常切换账号」。
- **问题**：本人反馈 Hub「只有已登记账号、没有当前账号」。本机排查确认不是保存/解密失效，而是当前登录账号 `3d354b9c-dcba-4745-a2a7-ddedf9c2b369` 被写进了自己的 `ignored_accounts.json` 隐藏表（updated_at=19:16:22），侧栏 `list_accounts` 过滤后当前账号整行消失。
- **根因**：`delete_account` 的「当前账号禁删」守卫只比一次 `current_account_key()` 的瞬时值。切号窗口内 auth 文件短暂指向目标号（events.jsonl 19:15:52 `switch d060d911`），守卫误判 `3d354b9c` 为「非当前」而放行删除。证据级别：**本机真实 vault / 日志 / 二进制取证**，非推测。
- **风险知悉**：改的是账号删除守卫与列表过滤逻辑（执行行为），涉及"能否删除账号"的安全边界；本人授权一并修复。版本升 0.7.32。

## 2. 改动清单

| # | 文件 | 位置 | 改前 | 改后 |
|---|------|------|------|------|
| 1 | `crates/account_ops/src/lib.rs` | `save_ignored` 后新增 `snapshot_token_alive()` | 无 | 读 `vault/<uid>/snapshot/auth.info` 的 `auth.expiresAt`（明文 epoch-ms，缺失回退 JWT `exp`），未过期返回 true，明确过期/缺失返回 false |
| 2 | `crates/account_ops/src/lib.rs` | `delete_account` 守卫 | 仅 `current_account_key()==uid` 一次比对 | 三重守卫：①`cur_key`/`cur_uid` 与 uid 比对（含企业版 key 归一 uid）②实时 auth 真实 `current_uid()` 兜底 ③`snapshot_token_alive()` 为真（活号）一律拒绝删除 |
| 3 | `crates/account_ops/src/lib.rs` | `list_accounts` 的 ignored 过滤 | `order.retain(\|k\| !ignored.contains(k))` 会把当前号也过滤掉 | `order.retain(\|k\| !ignored.contains(k) \|\| cur_key.as_deref()==Some(k.as_str()))`，当前账号即使残留 hidden 记录也强制可见（仍标 `current=true`） |
| 4 | `Cargo.toml` / `tauri.conf.json` / `Cargo.lock` | version | 0.7.31 | 0.7.32 |
| 5 | `CHANGELOG.md` | 顶部 | — | 新增 v0.7.32 节 |

未改动：续期阈值 28 天、跳过当前登录号、自动备份/自动保存登录态、复制跟随、定时任务归属、官方接口与协议。

## 3. 证据与理由

- **当前账号其实健康**：实时 auth `~/.workbuddy/auth/workbuddy-desktop.info` 的 token 19:19 刷新、AT 有效到 2027-01-17 19:19、RT 到 2027-01-19；Hub 安装目录 `decrypt_debug.log` 19:22 明确 `load_login: OK uid=3d354b9c token_len=1679`（官方 exe 自动探测命中 `versions/5.13.2/WorkBuddy-app.exe`）。保存与解密链路正常。
- **守护线程正常**：`vault/auto_backup_guard.log` 持续 `sync_current_snapshot` / `auto_backup`；当前号快照 `vault/3d354b9c.../snapshot/` 19:22 完好（auth.info 10606B 含 token、workbuddy.db 2.5MB、local_storage 17 文件、history 5 份）。`.trash/3d354b9c...1797765382727` 即 19:16 被误删移走的旧快照。
- **隐藏记录是根因**：`ignored_accounts.json` 仅含 `3d354b9c`（updated_at=1797765382728＝19:16:22），正处于 19:15–19:16 切号窗口。`list_accounts`（lib.rs:581 确保当前号出现 → 598 按 ignored 过滤）顺序导致当前号被自己的隐藏记录过滤掉。
- **方案依据**：删除功能语义是「失效账号清理」（lib.rs 注释 2168-2175），故"活号不删"是正确边界，而非额外限制；再加当前号强制可见作数据层兜底，双保险。

## 4. 验证状态

- `cargo test -p account_ops --no-run`（GNU 工具链 `RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-gnu`）编译通过。
- `cargo test -p account_ops --test delete_account`：5 项全过（含新增 `deleting_account_with_valid_token_is_rejected` 活号拒删、`deleting_current_account_is_rejected` 当前号拒删；1 项本机真实 vault 用例按既有惯例 ignored）。
- 四账号快照复核（本次同时执行）：3d354b9c/d060d911/c1b177a2/f0b13e51 均有 snapshot/auth.info（含 token，AT 到 2027-01-16/17、RT 到 1/18/19）+ workbuddy.db（1.7–2.5MB）+ local_storage 17 文件 + history 5 份，全部完好。
- 本机数据恢复（本次同时执行）：`ignored_accounts.json` 清空 uids（备份 `ignored_accounts.json.bak-20261220-1926`），当前号快照完整性已复核；`.trash` 旧快照保留未删。
- **未验证 / 原因**：
  - 真实 UI 点「删除当前账号」报错文案需运行新 exe 交互确认（本会话 WebView 环境不稳定）。
  - 真实切号端到端（需官方客户端交互登录）未做；本次只做代码+数据层修复与只读核验。
  - 未做多 Hub 实例并发删除验证（本机单实例）。
- 如实区分：**工程编译通过 ≠ 端到端已验证**；守卫逻辑靠单测/编译与代码审查保证。

## 5. 生效方式与时点

- **代码**：需重新编译并安装新版 Hub（前端 + Rust 均内嵌 exe，源码改动不作用于旧 exe）。版本 0.7.32。
- **数据恢复**：即时生效——`ignored_accounts.json` 已清空，当前账号下次 `get_all`/侧栏刷新即重新出现（无需重启 Hub，但重启更稳妥）。
- **本机核对方法**：
  - 侧栏「已登记账号」列表重新出现当前号 `3d354b9c` 且标为当前。
  - `cat ~/.workbuddy-account-hub/ignored_accounts.json` 的 `uids` 为空。
  - 尝试删除当前号应被拒绝并提示「当前登录账号，不能删除」或「登录态仍在有效期内」。

## 6. 回退路径

- **代码单项**：`git revert <本提交>`（submodule 内 revert + 父仓 submodule 指针 revert），重新 `cargo build --release` 安装。
- **数据**：`cp ignored_accounts.json.bak-20261220-1926 ignored_accounts.json` 即回到含当前号的隐藏状态（不推荐，仅用于对照）。
- **配置级止血**：不需要；本次未加新开关。
- **备份**：改动前 commit `6e061ef`（v0.7.31）与已装 exe 备份 `workbuddy-account-hub.exe.bak-20261220-1911` 均在。
- **风险边界**：新守卫会让「删除一个 token 仍有效的账号」被拒绝——这是删除语义的收紧（活号本就不该当失效号清理）；若用户确需移除活号，须先在官方客户端退出登录使其 token 失效。

## 7. 关联提交

- 关联变更：CHANGELOG v0.7.32 节。
- 关联 commit：本文件随 submodule v0.7.32 提交入库，父仓仅更新 submodule 指针。
- 关联记录：`reviews/changes/20261220-hub-autorenew-28day.md`（v0.7.31 前置）；项目日志 `.workbuddy/memory/2026-12-20.md` 19:24 排障段。
