# STATE — git-repo-scanner

## 当前任务（已完成）
按 owner 明确授权完成自动发布与 master→main 迁移：在 `/Volumes/Mac/project/github-work/git-repo-scanner` 独立工作；实现主分支版本提升后 CI 成功自动打标签/四平台构建校验/发布 Release/同步 Homebrew；合并 PR #3 进 master 后通过自动发布流程补发当前 v1.0.0（未另升版本）；使用 GitHub 原生 rename 将 master 改为 main 并完成核验。

## 已完成与验证结果
- PR #3：https://github.com/Sunrisies/git-repo-scanner/pull/3 （合并提交 `7212232`，合并进 master）。
- 手动演练：run `50635006112`（workflow_dispatch version=v1.0.0）Prepare + 四平台 Build 成功，Publish Release skipped，仅上传 artifacts，不发布/不打标签/不同步 Formula。
- 自动发布：合并后 CI run `50635153877` 成功，自动触发 Build Release workflow_run run `50635235863`：
  - Prepare 检测 v1.0.0 标签/Release 未存在；
  - 四平台构建 + artifacts 校验通过；
  - 未覆盖已有标签，创建并推送标签 `v1.0.0` -> `7212232`（不依赖 token 触发下游，同一 run 继续）；
  - 发布 GitHub Release v1.0.0（Latest，9 个资产：4 压缩包 + 4 `.sha256` + `SHA256SUMS`）；
  - Formula 自动同步提交 `5e9d480`（`chore: sync Homebrew formula for v1.0.0 [skip ci]`）到当时默认分支 master。
- 发布资产核对：GitHub Release 资产 digest 与 `SHA256SUMS`、各 `.sha256`、`Formula/git-repo-scanner.rb` 中 v1.0.0 三个平台 sha256 完全一致；Windows 完整下载校验通过；压缩包含二进制+README+CHANGELOG（workflow 在 Ubuntu 中实际运行 Linux 二进制 --version/--help 校验）。
- GitHub 原生 rename：`POST /repos/Sunrisies/git-repo-scanner/branches/master/rename` 成功；默认分支=main；origin/main=`5e9d480`；远端无 master；分支保护与 rulesets 均为空（与迁移前一致，未绕过任何保护）。
- 迁移后验证：向 main 推送 STATE 提交（31bff80）触发 CI（main push）全绿；workflow_run 自动发布检查检测到已有 Release v1.0.0 后跳过，未重复发布、未覆盖标签、未新增 Formula 提交，且未创建/推回旧 master。

## 关键决策
- 自动发布采用 `workflow_run` 监听 CI 成功，单一 run 内完成校验/标签/发布/Formula，规避 GITHUB_TOKEN 推标签不触发下游问题。
- 标签仅在四平台构建与校验通过后创建；已有同名 Release 跳过；已有标签指向其他提交时拒绝覆盖并跳过；版本与标签不一致拒绝发布。
- Formula 同步动态调用 GitHub API 读取当前默认分支，只推当前默认分支且提交带 `[skip ci]`，迁移期间默认分支变化会重新拉取重试，避免推回旧分支。
- workflow 触发兼容 `main`/`master` 双分支；文档/默认分支引用统一为 `main`。

## 待办
- [x] 实现 workflow/脚本/文档并本地验证
- [x] PR #3 CI 全绿并合并进 master（owner 已合并）
- [x] 自动发布补发 v1.0.0（tag/四平台校验/Release/SHA256SUMS/Formula）
- [x] GitHub 原生 rename master→main 并核验默认分支/保护规则/远端分支/发布资产/Formula
- [x] 迁移后验证：向 main 推送 STATE 提交（31bff80）触发 CI run `50635842285` 全绿；随后 workflow_run Build Release run `50635939023` 成功但 Prepare 检测到 Release v1.0.0 已存在，`should_release=false`，Build/Publish Release 均 skipped，未重复发布/未移动标签/未新增 Formula 提交。

## 重要路径
- 仓库：`/Volumes/Mac/project/github-work/git-repo-scanner`
- 默认分支：`main`（原 `master` 已原生重命名）
- 工作流：`.github/workflows/{ci,release}.yml`
- 校验脚本：`scripts/verify-release-artifacts.sh` / `scripts/test-verify-artifacts.sh`
- 发布页：https://github.com/Sunrisies/git-repo-scanner/releases/tag/v1.0.0
