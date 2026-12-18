# 变更记录：体验版剩余口径修复 + 消息下拉层叠修复（v0.7.28）

## 1. 背景与授权

本人 2026-12-18 在安装 v0.7.27 后的使用反馈中提出两点：

1. 「体验版剩余怎么还有 500 呢，当前账号啥都没有了吧」；
2. 「点击消息图标看不到消息，被其他控件挡住了，消息的控件应该显示在最上面」。

为修复上述两处界面数据/层级缺陷发起本次改动，属本人明确授权的缺陷修复，不涉及交易/策略行为。

## 2. 改动清单

| 文件 | 改前 | 改后 |
|------|------|------|
| `tauri-app/src-tauri/crates/wb_api/src/lib.rs` `parse_user_resource` | 余量/已用/总量仅读 `CapacityRemain*` / `CapacityUsed*` / `CapacitySize*` 族 | 改为**优先读 `CycleCapacityRemain*` / `CycleCapacityUsed*` / `CycleCapacitySize*` 族**，缺失时再依次回退 `SlicePeriod*`、`Capacity*`、`Remain/Used/Size` |
| `tauri-app/src/render.js` `parseQuota` | `CapacityRemainPrecise ?? CapacityRemain` 等 | 同样改为 `CycleCapacity*` 优先回退（保持前后端口径一致） |
| `tauri-app/src/index.html` `.topbar` | 无 `position/z-index` | 增加 `position:relative;z-index:30`，使内部 `.notify-dropdown`（z-index:70）浮于 `.card` 之上 |
| `Cargo.toml` / `tauri.conf.json` / `Cargo.lock` | 0.7.27 | 0.7.28 |
| `CHANGELOG.md` | — | 新增 v0.7.28 条目 |

## 3. 证据与理由

- **体验版剩余 500**：实测当前账号（f0b13e51）额度接口缓存 `~/AppData/Roaming/WorkBuddy Account Hub/cache/f0b13e51-*.json` 中体验版包（CapacityType=4）：
  `CapacityRemainPrecise=500, CapacityUsedPrecise=0, CapacitySizePrecise=500`，但
  `CycleCapacityRemainPrecise=0, CycleCapacityUsedPrecise=500, CycleCapacitySizePrecise=500, CycleStartTime=2026-12-01, CycleEndTime=2026-12-31 23:59:59`。
  即整月周期额度已用尽（CycleRemain=0），而 CapacityRemain 是 pool 总额度仍报 500。
  公开资料同口径：余额应读 `CycleCapacityRemainPrecise` 家族，不是 `CapacityRemain`（后者整月花完仍报满额）。
  三账号对比：赠送包（CapacityType=1）两家族数值一致，故仅影响体验版，优先 Cycle 不改变赠送包口径。
- **消息下拉遮挡**：`index.html` 中 `.topbar` 与 `.card` 均设置 `backdrop-filter`，各自产生独立层叠上下文；`.notify-dropdown{z-index:70}` 只在 topbar 上下文内生效无法越级，DOM 顺序在后的卡片会覆盖它。给 `.topbar` 提升层级为根因层修复。

## 4. 验证状态

- 静态核对：代码改动即上述范围；`cargo test -p wb_api` / `cargo check` 及 release 构建在执行中（见提交后回填）。
- 体验版口径：以本机缓存实测字段验证预期结果应为 `trialRemain=0`（改前 500）。
- 未真机复测：两处修复的界面效果需在新构建安装后由本人点击确认（消息面板可见、体验版剩余显示 0）。

## 5. 生效方式与时点

- 重新构建并替换安装目录 exe 后生效（本机 `C:\Users\Administrator\AppData\Local\WorkBuddy Account Hub\workbuddy-account-hub.exe`，版本 0.7.28）。
- 构建命令须带 `--features tauri/custom-protocol`，否则启动连 dev server 打不开页面（见 2026-12-18 日志）。
- 生效核对：exe FileVersion=0.7.28；界面「体验版剩余」显示 0；点击消息图标下拉可见。

## 6. 回退路径

- 代码回退：`git revert <本次提交>`。
- 运行回退：安装目录保留旧版备份（`workbuddy-account-hub.exe.bak-*` / `.broken-*`），可拷回替换。
- 仅额度口径回退：把 `remain_k/used_k/size_k` 的 `CycleCapacity*` 前缀项删掉即恢复旧读法。

## 7. 关联提交

- 子仓库提交号：`7dfd666`（fix(ui): read CycleCapacity quota for trial packages and raise topbar above cards）。
- 关联文档：`CHANGELOG.md` v0.7.28 条目、本文件。
