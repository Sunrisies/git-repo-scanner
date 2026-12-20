# STATE — git-repo-scanner

## 目标（当前任务）
按规划实现 v1.0.0：compare / doctor / size 三个只读命令，完善嵌套/裸仓/worktree/子模块/权限/符号链接处理，表格与脱敏 JSON/Markdown 报告导出，Homebrew Formula 与 Actions 自动同步，版本 1.0.0，中文文档与 CHANGELOG，完整测试与只读/安装/发布演练；从最新 master 开独立分支，提交并开 PR，不合并、不打标签、不实际发布。

## 当前进度
- 已核实 PR #1 已合并（merge commit 1ec8276），最新发布仍为 v0.1.1；已从 origin/master 创建新分支 `feat/v1.0.0-tools`。
- 已开始拆分前任务完成，现有模块 main/cli/app/scan/remote/model/report 与 11 单元 + 9 端到端测试。
- 已实现 v1.0.0 全部功能：compare/doctor/size、嵌套/裸仓/worktree/子模块/权限/符号链接、脱敏 JSON/Markdown 报告、Homebrew Formula 与同步脚本、workflow 更新、版本 1.0.0、README/CHANGELOG、17 单元 + 14 端到端测试。
- 本地 fmt/clippy/test/release build/Formula 自测/brew style 通过；已对 ~/orca/projects 完成 10 仓真实只读验收（scan/compare/doctor/size，无凭据泄漏）。

## 关键决策
- 保持只读，不修改被扫描仓库，不自动 fetch；新命令默认离线并明确局限。
- 子命令：`compare`（真实同源 + 提交图比较）、`doctor`（保守风险评估）、`size`（磁盘/去重/可释放估算），保留原默认扫描命令。
- `--report <path>` 导出脱敏 Markdown 报告；`--format json`/`--json` 保持脱敏 JSON。
- Homebrew 采用本仓 `Formula/git-repo-scanner.rb` 方案，不新建外部 tap 仓库；标签发布 workflow 自动更新 formula。
- 版本升至 1.0.0；未获合并授权不合并不打标签。

## 待办
- [x] 扩展 repo 模型/扫描：nested、bare、worktree、submodule、权限、symlink 安全
- [x] 实现 compare / doctor / size 与报告导出
- [x] Homebrew Formula + 更新脚本 + workflow 同步
- [x] Cargo.toml 1.0.0、README/CHANGELOG
- [x] 完整测试、真实只读验收（本地）
- [x] 提交推送并开 PR #2：https://github.com/Sunrisies/git-repo-scanner/pull/2
- [x] 手动 workflow_dispatch 发布演练 run 50606514252（version=v1.0.0）：四平台产物/校验和/压缩包含 README+CHANGELOG 全部通过，Publish Release skipped，未产生新 Release
- [x] 用真实演练产物生成 Formula 并用本机 Homebrew 本地 tap 完成 0.1.1 → 1.0.0 安装升级、brew test 与 compare 冒烟（演练后已清理本地 tap/安装）
- [x] 真实只读验收：~/orca/projects 10 个仓库运行 scan/compare/doctor/size，前后 git status 与 .git/index mtime 完全不变，无凭据泄漏
- [ ] 等待最终 PR CI 全绿并汇报验收证据、PR 与剩余发布步骤

## 重要路径
- 分支：`feat/v1.0.0-tools`（基于 origin/master 1ec8276）
- 仓库：`~/orca/projects/git-repo-scanner`
- 既有 PR #1：https://github.com/Sunrisies/git-repo-scanner/pull/1
