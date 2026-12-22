## 当前任务（v1.2.0 进行中）
用户明确授权开发、合并 main 并正式发布 Sunrisies/git-repo-scanner v1.2.0：已从最新 main 建独立分支 `feat/v1.2.0-anonymous-rest`，实现 GitHub 匿名 REST 公开仓库查询（无凭据自动匿名、`--anonymous` 强制不读不发凭据且不调用 gh、保留已认证 GraphQL 且无效凭据不回退、用户/组织分页、每仓库全部语言字节比例、空仓、summary/filter/导出、compare/missing 公开范围、限流/Retry-After/部分结果、匿名缓存续查与隔离）、中文帮助/README/CHANGELOG、版本 1.2.0、新增 tests/v3.rs（8 个集成测试）与单元测试。
- 本地验证：`cargo fmt --check`、`cargo clippy --locked --all-targets --all-features -- -D warnings`、`cargo test --locked --all-targets`（34 单元 + 28 集成）全绿。
- 真实公开账号验证（`env -i` 无 token、PATH 仅空目录无 gh、临时匿名缓存）：`languages --github octocat` 匿名 REST 获取 8 个公开仓库/5 种语言（`partial=false`，无 Authorization）；`missing --github octocat --anonymous` 8 未克隆公开、0 私有；`compare --github octocat --anonymous` 8 个公开远端未克隆；均无需克隆。
- 待办：提交并推送分支 → 用 gh 开 PR → 修复 CI 至全绿 → 合入 main → 跟进自动发布 → 核验 v1.2.0 四平台资产/校验和/Homebrew/正式包匿名运行/不重复发布 → 写回最终 STATE。

## v1.1.0 历史任务（已完成）
用户明确授权开发、合并 main 并正式发布 Sunrisies/git-repo-scanner v1.1.0：已从 main 开独立分支 `feat/v1.1.0-languages-github` 完成 languages/missing 功能、测试与中文文档；经 PR #4 合并 main，由既有 Actions 自动发布 v1.1.0，并完成资产/校验和/Homebrew/下载运行核验。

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

## v1.1.0 已完成与验证结果
- PR：#4 https://github.com/Sunrisies/git-repo-scanner/pull/4 （PR CI run `50828547747` 全绿；合并提交 `2785861`）。
- 实现：`languages --github/--local/--compare`、`missing --github`、`--summary`、`--filter`、表格/JSON/CSV/Markdown 导出；`src/github.rs` GraphQL 分页客户端（认证 GITHUB_TOKEN→GH_TOKEN→`gh auth token`、限流/错误处理、脱敏）、`src/languages.rs`、`src/missing.rs`、`src/filter.rs`、`src/output.rs`；版本 1.1.0；README/CHANGELOG/AGENTS/STATE 更新；33 单元 + 20 集成测试；既有命令兼容。
- 真实只读验证（本机 gh 凭据，只读 GraphQL，无克隆/无源码或凭据上传）：`languages --github Sunrisies` 分页 2 页获取 167 个可访问仓库（公开 159 / 私有 8 / fork 13 / 归档 1 / 空仓 7，41 种语言）；`missing --github Sunrisies` 识别未克隆 166、已克隆 1（筛选/汇总/CSV 正常）；`languages --compare --github Sunrisies` 正确匹配本地仓库并给出 branch/sync/dirty/语言对比；`languages --local` 离线状态 ok/empty/invalid 与字节/占比正确；公开组织 octokit 验证 Organization 查询（71 仓库）。所有输出与错误信息均无 token 泄露。
- main CI run `50830930676`：首次因 macos-15 runner 排队 15 分钟后被取消导致失败（Build Release run `50833985951` 因此 skipped，未发布）；使用 `gh run rerun --failed` 重跑 attempt 2 全绿（未绕过保护/未跳过检查，main 当时无保护规则）。
- 自动发布 run `50834439324`（workflow_run，成功）：Prepare 检测 v1.1.0 标签/Release 不存在 → 四平台构建与校验通过 → 创建推送标签 `v1.1.0` -> `2785861` → 发布 GitHub Release v1.1.0（Latest，9 个资产）→ Formula 同步提交 `8396665`（`chore: sync Homebrew formula for v1.1.0 [skip ci]`）到 main。
- Release 核验：https://github.com/Sunrisies/git-repo-scanner/releases/tag/v1.1.0 ；4 压缩包 + 4 `.sha256` + `SHA256SUMS`；全部资产本地下载后与 GitHub API digest、`SHA256SUMS`、各 `.sha256`、`Formula/git-repo-scanner.rb` 三个平台 sha256 完全一致；压缩包含二进制+README+CHANGELOG。
- 下载运行：macos-aarch64 发布包在本机（arm64）运行 `--version`(1.1.0)、`--help`、`languages --local` 及真实只读 `languages --github Sunrisies --summary` 成功；linux-x86_64 发布包在 Docker（linux/amd64）运行 `--version`/`--help` 成功；macos-x86_64 与 windows-x86_64 本机无 Rosetta/Wine 未能运行，已校验哈希与压缩包内容并确认 CI 对应平台构建成功。
- 防重复：仅存在一个 v1.1.0 标签与 Release；Formula 同步仅一次；Release 之后无重复发布/无覆盖标签/无新增 Formula 提交（后续 STATE 文档提交触发的 workflow_run 已核验 should_release=false 跳过）。

## 关键决策（v1.1.0）
- GitHub 集成使用 Rust 原生 HTTPS GraphQL（ureq + rustls，无系统 TLS 依赖）；认证顺序 GITHUB_TOKEN → GH_TOKEN → `gh auth token`；只读查询，不 clone/fetch/写仓库；凭据仅放请求头，不落盘不输出，错误与响应片段统一脱敏。
- 语言口径：GitHub 用 Linguist 统计（GraphQL languages），本地离线用 HEAD 树 `git ls-tree -r -l -z` blob 字节按扩展名/文件名映射，明确在命令输出、README、CHANGELOG 标注口径差异；对比同步状态仅在本地分支=远端默认分支且本地 tracking 引用与远端当前提交一致时判定，否则 `unknown`（不自动 fetch）。
- 匹配与多副本：规范化完整远端地址 `host/owner/repo`（忽略协议/凭据/大小写/.git）；`missing` 保留同一远端全部本地副本；未匹配本地仓库单列 `other_local_repos`。
- 过滤/导出：`--filter` 多条件 AND、裸词按名称子串；`--summary` 仅汇总（JSON `summary_only=true` 且明细为空）；`--format csv`/`--csv` 仅对新命令开放；`--json`/`--report` 全命令可用；Markdown 报告与表格/CSV/JSON 全部脱敏。

## 关键决策（v1.0.0）
- 自动发布采用 `workflow_run` 监听 CI 成功，单一 run 内完成校验/标签/发布/Formula，规避 GITHUB_TOKEN 推标签不触发下游问题。
- 标签仅在四平台构建与校验通过后创建；已有同名 Release 跳过；已有标签指向其他提交时拒绝覆盖并跳过；版本与标签不一致拒绝发布。
- Formula 同步动态调用 GitHub API 读取当前默认分支，只推当前默认分支且提交带 `[skip ci]`，迁移期间默认分支变化会重新拉取重试，避免推回旧分支。
- workflow 触发兼容 `main`/`master` 双分支；文档/默认分支引用统一为 `main`。

## 待办
- [x] v1.1.0：实现 languages/missing、过滤/汇总/CSV/JSON/Markdown、文档、版本与测试
- [x] v1.1.0：PR #4 CI 全绿并合并 main
- [x] v1.1.0：自动发布 v1.1.0，核验四平台资产/校验和/Homebrew/下载运行/不重复发布
- [x] v1.0.0 实现 workflow/脚本/文档并本地验证、合并与自动发布（历史记录见下）

## 重要路径
- 仓库：`/Volumes/Mac/project/github-work/git-repo-scanner`
- 默认分支：`main`（原 `master` 已原生重命名）
- 工作流：`.github/workflows/{ci,release}.yml`
- 校验脚本：`scripts/verify-release-artifacts.sh` / `scripts/test-verify-artifacts.sh`
- 发布页：https://github.com/Sunrisies/git-repo-scanner/releases/tag/v1.1.0 （历史 v1.0.0：https://github.com/Sunrisies/git-repo-scanner/releases/tag/v1.0.0 ）
