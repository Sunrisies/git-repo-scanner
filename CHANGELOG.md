# 变更日志

本项目的所有重要变更记录在此文件中。

## [1.0.0] - 2026-12-20（待发布）

> 代码已完成并通过本地/CI 演练；等待 owner 审核合并 PR 后打 `v1.0.0` 标签发布，届时 Actions 会自动构建产物并同步 Homebrew Formula。

### 新增

- 新增 `compare` 子命令：按真实同源与本地提交图比较仓库与上游，输出 `same` / `ahead` / `behind` / `diverged` / `unknown`，并检测未推送提交、独有本地分支、上游缺失/过期、浅克隆和同源副本对象未共享；默认离线并明确列出局限。
- 新增 `doctor` 子命令：只读评估风险（`low` / `medium` / `high` / `unknown`），检查暂存/未暂存/未跟踪/忽略文件、stash、独有提交与独有本地分支、子模块、共享 worktree、浅克隆等；证据不足标未知；`auto_cleanup` 恒为 `false`，绝不自动清理。
- 新增 `size` 子命令：统计仓库磁盘占用，按文件身份（inode）全局去重共享 git 存储与硬链接；保守估算同源低风险重复副本可释放空间，只估算不删除。
- 新增 `--report <路径>`：scan/compare/doctor/size/find 均可导出脱敏 Markdown 报告。
- 新增本仓 Homebrew Formula（`Formula/git-repo-scanner.rb`）与 `scripts/update-formula.sh`；标签发布 workflow 自动同步 Formula，不新建外部 tap 仓库。
- 新增 `CHANGELOG.md`，并在发布压缩包内附带 README 与 CHANGELOG。

### 改进

- 扫描发现能力：支持嵌套仓库、裸仓、worktree、子模块；不跟随符号链接（避免循环/越界）；权限/IO 错误跳过并计数；`GIT_OPTIONAL_LOCKS=0` 保持只读不写 index。
- 表格/JSON 输出补充仓库形态（normal/bare/worktree/submodule）；所有输出继续对远端凭据与敏感查询参数脱敏。
- 新增 `gitcmd` 统一只读 git 调用；代码拆分为 cli/app/scan/compare/doctor/size/remote/model/report/gitcmd 模块。
- CI 增加 Formula 同步脚本离线自测与 Formula Ruby 语法校验。

### CI / 发布 / 分支迁移

- CI 增加 `workflow_dispatch` 与 `main`/`master` 兼容触发；增加 shell 脚本语法检查。
- `Build Release` 改为自动发布流水线：主分支版本提升且 CI 成功后通过 `workflow_run` 触发，做幂等/防重复/防覆盖标签检查，四平台构建与 artifact 校验，创建标签（仅缺失时，不覆盖已有标签）、发布 Release，并动态同步本仓 Homebrew Formula 到当前默认分支；手动 tag push 同样走校验发布，`workflow_dispatch` 仅构建 artifacts 作为演练。
- 默认分支通过 GitHub 原生 rename 从 `master` 迁移为 `main`；文档/CI/发布流程去除硬编码 `master` 推送目标，迁移期兼容双分支并避免推回旧分支。
- 版本号保持 `1.0.0`，通过自动发布流程补发 v1.0.0 正式版本。

## [0.2.0] - 2026-12-20

- 通过 PR #1 合并（merge commit `1ec8276`）。
- 新增 `--version`、`--format table|json`、`--group-by remote|name`、HEAD/标签/`--dirty` 全仓库检查、`--find` JSON、远端凭据脱敏、CI 与最小权限跨平台 Release workflow、11 个单元测试 + 9 个端到端测试。
- 代码拆分为 main/cli/app/scan/remote/model/report 模块。

## [0.1.1] - 2026-12-07

- 首次发布跨平台 GitHub Release（Linux x64、macOS Intel/Apple Silicon、Windows x64）与中文 README。

## [0.1.0] - 2026-12-07

- 初始版本：扫描本地 Git 仓库，按 remote 分组显示分支/Diff/工作区改动，支持 `--find`。
