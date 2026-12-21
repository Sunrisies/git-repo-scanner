## 当前任务（进行中）
用户明确授权开发、合并 main 并正式发布 Sunrisies/git-repo-scanner v1.1.0：在 `/Volumes/Mac/project/github-work/git-repo-scanner` 从最新 main 开独立分支 `feat/v1.1.0-languages-github`；实现 `languages`（--github GraphQL 分页 / --local 离线 / --compare 对比）与 `missing --github`，支持 --summary/--filter/表格/JSON/CSV、中文文档、CHANGELOG、版本 1.1.0 与测试；真实只读验证 Sunrisies 账号；后续 gh 开 PR、检查至 CI 全绿、合并 main、跟进自动发布 v1.1.0 并核验四平台资产/校验和/Homebrew/下载运行。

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

## v1.1.0 开发进度
- 已从 main（464a323）开分支 `feat/v1.1.0-languages-github`（工作区原 main 干净，未触碰 remote-only 旧分支）。
- 已实现：`src/github.rs`（GraphQL 客户端/认证 gh|env/分页/限流/脱敏）、`src/languages.rs`（github/local/compare）、`src/missing.rs`、`src/filter.rs`、`src/output.rs`；CLI/帮助/版本 1.1.0；README/CHANGELOG/AGENTS 已更新。
- 本地验证：`cargo fmt --check`、`cargo clippy --locked --all-targets --all-features -- -D warnings`、`cargo test --locked` 全部通过（33 单元 + 20 集成）。
- 真实只读验证（gh 凭据、只读 GraphQL）：`languages --github Sunrisies` 成功分页 2 页获取 167 个可访问仓库（公开 159 / 私有 8 / fork 13 / 归档 1 / 空仓 7，41 种语言）；`missing --github Sunrisies` 识别未克隆 166 个、已克隆 1 个（多副本 0）；`languages --compare --github Sunrisies` 匹配本地仓库并给出同步/修改/语言状态；输出与错误信息均无凭据泄露；未克隆/未上传任何源码。
- 待办：PR 创建与 CI 全绿 → 合并 main → 自动发布 v1.1.0 → 核验 Release 资产/SHA256SUMS/Formula/下载运行 → 更新 STATE 提交 main 验证不重复发布。

## 关键决策
- 自动发布采用 `workflow_run` 监听 CI 成功，单一 run 内完成校验/标签/发布/Formula，规避 GITHUB_TOKEN 推标签不触发下游问题。
- 标签仅在四平台构建与校验通过后创建；已有同名 Release 跳过；已有标签指向其他提交时拒绝覆盖并跳过；版本与标签不一致拒绝发布。
- Formula 同步动态调用 GitHub API 读取当前默认分支，只推当前默认分支且提交带 `[skip ci]`，迁移期间默认分支变化会重新拉取重试，避免推回旧分支。
- workflow 触发兼容 `main`/`master` 双分支；文档/默认分支引用统一为 `main`。

## 待办
- [ ] v1.1.0：PR CI 全绿并合并 main
- [ ] v1.1.0：跟进自动发布并核验四平台资产/校验和/Homebrew/下载运行
- [x] v1.0.0 实现 workflow/脚本/文档并本地验证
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
