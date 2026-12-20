# STATE — git-repo-scanner

## 目标
在既有扫描逻辑上补齐 CLI 能力（版本、表格/JSON、同名/同源分组、HEAD/标签/工作区状态、凭据脱敏），补齐测试与中文文档，完善 PR CI 与多平台 Release 打包工作流，并通过 PR 交付（不合并、不打标签、不发布）。

## 当前进度
- 已从最新 master（89c79f2）创建功能分支 `feat/cli-metadata-and-release`。
- 已实现 CLI 增强：`--version/-V`、`--format table|json`、`--group-by remote|name`、HEAD/标签/工作区状态、`--find` JSON、remote 凭据与敏感查询参数脱敏、`--dirty` 覆盖所有有效仓库。
- 已新增 11 个单元测试与 9 个端到端 CLI 测试（真实 git 仓库）。
- 已按模块拆分代码：`main.rs` 入口，`cli.rs` 参数/帮助，`app.rs` 流程编排，`scan.rs` 扫描解析，`remote.rs` 地址脱敏，`model.rs` 数据结构，`report.rs` 分组表格。
- 已新增 `.github/workflows/ci.yml`，改造 `release.yml` 为 job 级最小权限、跨平台可移植 sha256、手动构建版本名安全化与 `SHA256SUMS`。
- 已更新中文 README（安装/使用/JSON/开发/发布）并补齐项目记忆文件。
- 本地验证通过：fmt、clippy `-D warnings`、test、release build、打包+校验+解压运行；已对 `~/orca/projects` 实际只读扫描确认无凭据泄漏。
- 已推送分支并创建 PR：https://github.com/Sunrisies/git-repo-scanner/pull/1
- 已验证 PR CI（修复前 commit 4956edf 全绿）与手动触发 Build Release（run 50603916758 四个平台全部成功，artifacts 仅含压缩包+sha256，校验通过，Publish Release skipped，未产生新 Release）。

## 关键决策
- 保持纯文件优先解析，仅按需调用 git（精确差异/annotated tag 解析/工作区状态）。
- 默认按同源（归一化 remote）分组，新增 `--group-by name` 支持同名分组。
- 所有输出路径统一脱敏 remote 凭据（userinfo → `***`，敏感查询参数值 → `***`）。
- `--dirty` 扩展为检查所有有效仓库（不再仅同步仓库）。
- JSON 模式仅打印 JSON 到 stdout；显式 `--json` 同时写文件；表格模式保留默认 `repos-<目录名>.json`。
- 发布 workflow 使用 job 级最小权限；标签触发才发布 Release，手动触发仅上传 artifacts。
- 版本升至 0.2.0；为保持 Rust 1.85 MSRV 不启用 let-chains（clippy 以显式 allow 处理）。

## 已完成项
- [x] `src/main.rs` CLI 增强与单元测试
- [x] `tests/cli.rs` 集成测试
- [x] `ci.yml` 与最小权限 `release.yml`
- [x] 中文 README
- [x] 本地构建/测试/工作流打包逻辑验证

## 待办
- [x] 推送分支并创建 PR（#1）
- [x] 通过 workflow_dispatch 实际验证 release 打包 workflow（run 50603916758，仅 artifacts，不发布）
- [x] 推送代码拆分/文档更新提交（2d5509e），最终 PR CI run 50604114395 全绿
- [x] 手动 Build Release run 50604123313 四个平台成功、产物校验通过、无新 Release
- [x] PR #1 状态 CLEAN / MERGEABLE（未合并、未打标签、未发布）

## 下一步
PR #1 已可合并，等待 owner 审核合并；不要合并、打标签或发布 Release。

## 重要路径
- 分支：`feat/cli-metadata-and-release`（基于 master 89c79f2）
- PR：https://github.com/Sunrisies/git-repo-scanner/pull/1
- `src/{main,cli,app,scan,remote,model,report}.rs`、`tests/cli.rs`、`.github/workflows/{ci,release}.yml`、`README.md`
