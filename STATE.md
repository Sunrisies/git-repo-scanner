## 当前任务（v1.2.1 已完成）
已修复已认证 GraphQL 查询其他用户时 `languages --github` / `missing --github` 恒返回 0 仓库的问题（`affiliations: [OWNER]` 是相对认证 viewer 的过滤，改为仅保留 `ownerAffiliations: [OWNER]`），经 PR #6 合并 main，由既有 Actions 自动发布 v1.2.1 并完成资产/校验和/Formula/正式包下载运行核验。

## v1.2.1 已完成与验证结果
- PR：#6 https://github.com/Sunrisies/git-repo-scanner/pull/6 （PR CI run `50979703562` 全绿；合并提交 `d31b4db`；修复提交 `367a7b7`）。
- 根因与修复：`User.repositories` 的 `affiliations: [OWNER]` 相对当前认证 viewer 过滤（只保留 viewer 自己拥有的仓库），查询其他 owner 时结果恒为 0；去掉该参数，仅用 `ownerAffiliations: [OWNER]`（被查看 owner 自己拥有的仓库）。查询本人行为不变。
- 回归测试：新增单元测试锁定 `OWNER_REPOS_QUERY` 不含 ` affiliations: [OWNER]` 且含 `ownerAffiliations: [OWNER]`；`tests/v2.rs` Mock GraphQL 请求断言同步检查。全部测试 35 单元 + 28 集成（v1/v2/v3）= 63 通过；fmt/clippy `-D warnings`/release 构建通过。
- 真实只读验证（本机 gh 凭据，只读 GraphQL/REST，输出无凭据、未克隆仓库）：`languages --github jonathanmuller` 修复前 0 → 修复后 6 个公开仓库 / 12 种语言（与 REST `/users/jonathanmuller/repos?type=owner` 一致）；Sunrisies 本人仍 167 个（公开 159 / 私有 8，分页 2 页）；sindresorhus 1149 个公开仓库（分页 12 页）；octokit 组织 71 个；jonathanmuller 匿名 REST 6 个。
- main CI run `50981396807` 全绿（Lint & Test + 三平台 Build）；自动发布 run `50982253351`（workflow_run）成功：Prepare 检测 v1.2.1 标签/Release 不存在 → 四平台构建/校验 → 创建推送标签 `v1.2.1` -> `d31b4db` → 发布 GitHub Release v1.2.1（Latest，9 个资产）→ Formula 同步提交 `f8aefda`（`chore: sync Homebrew formula for v1.2.1 [skip ci]`）到 main。
- Release 核验：https://github.com/Sunrisies/git-repo-scanner/releases/tag/v1.2.1 ；9 个资产本地完整下载后与 GitHub API digest、`SHA256SUMS`、各 `.sha256`、`origin/main:Formula/git-repo-scanner.rb` 三个平台 sha256 完全一致；压缩包含二进制 + README.md + CHANGELOG.md。
- 正式包运行：macos-aarch64 发布包在本机运行 `--version`(1.2.1)、`--help`，真实 `languages --github jonathanmuller` 返回 6 仓库、`languages --github Sunrisies` 返回 167（8 私有/2 页）、`--anonymous` REST 返回 6 仓库，均成功；macos-x86_64 与 windows-x86_64 本机无 Rosetta/Wine 未原生运行，已校验哈希/压缩包内容并确认 CI 对应平台构建成功。
- 防重复：仅存在一个 `v1.2.1` 标签（指向 `d31b4db`）与一个 Release；Formula 同步仅一次；后续 STATE 文档提交触发的 workflow_run 已核验 should_release=false 跳过，无重复发布/无覆盖标签/无新增 Formula 提交。

## 关键决策（v1.2.1）
- 查询任意 owner 的仓库一律仅用 `ownerAffiliations: [OWNER]`，绝不使用相对 viewer 的 `affiliations` 过滤；回归测试锁定查询常量与请求内容。

## 当前任务（v1.2.0 已完成）
用户明确授权开发、合并 main 并正式发布 Sunrisies/git-repo-scanner v1.2.0：已从 main 建独立分支 `feat/v1.2.0-anonymous-rest` 完成 GitHub REST 匿名公开仓库查询、限流部分结果与匿名缓存续查、文档/版本/测试；经 PR #5 合并 main，由既有 Actions 自动发布 v1.2.0，并完成资产/校验和/Homebrew/正式包匿名运行核验。

## v1.2.0 已完成与验证结果
- PR：#5 https://github.com/Sunrisies/git-repo-scanner/pull/5 （PR CI run `50944517140` 全绿；合并提交 `97a1914`）。
- 实现：`--anonymous` CLI 选项与中文帮助；`src/github.rs` 保留已认证 GraphQL（无效凭据 401 明确报错不回退匿名），无凭据自动匿名 REST 公开查询（`/users/{owner}`/`/orgs/{owner}` 回退识别、用户/组织分页、逐仓库 `/repos/{owner}/{repo}/languages` 全部语言字节比例、空仓 `size==0`+languages 空确认）、`--anonymous` 不读不发凭据且不调用 gh、主/次级限流与 Retry-After/重置时间、部分结果字段（`partial`/`list_complete`/`incomplete_repos`/`unfinished_repos`/`warnings`）、匿名缓存 `rest-anonymous/<owner>.json`（24h TTL、`GIT_REPO_SCANNER_CACHE_DIR`、续查未完成分页/语言、拒绝含私库缓存、与认证命名空间隔离）；`src/languages.rs`/`src/missing.rs` 报告字段与表格/Markdown/导出更新，compare/missing 匿名范围仅公开仓库且未完成语言不误判；版本 1.2.0；README/CHANGELOG/AGENTS/STATE 更新；新增 `tests/v3.rs` 8 个端到端测试与 1 个 REST 单元测试。
- 本地验证：`cargo fmt --all -- --check`、`cargo clippy --locked --all-targets --all-features -- -D warnings`、`cargo test --locked --all-targets`（34 单元 + 28 集成 = 62 tests）全绿；help/version 输出核对。
- 真实公开账号验证（`env -i` 无 token、PATH 仅空目录无 gh、临时匿名缓存、未克隆任何仓库）：`languages --github octocat` 自动匿名 REST 获取 8 个公开仓库/5 种语言（`api=rest`、`anonymous=true`、`public_only=true`、`partial=false`、`total_count=8`，无 Authorization 头；Ruby/CSS/HTML/Shell/JavaScript 全语言分布）；`missing --github octocat --anonymous` 8 个未克隆公开仓库、`missing_private=0`；`compare --github octocat --anonymous` 8 个公开远端未克隆；匿名缓存仅 8 个公开仓库且无 token/私库数据。
- main CI run `50944738617` 全绿（Lint & Test + 三平台 Build）；自动发布 run `50946391316`（workflow_run）成功：Prepare 检测 v1.2.0 标签/Release 不存在 → 四平台构建与 artifact 校验 → 创建推送标签 `v1.2.0` -> `97a1914` → 发布 GitHub Release v1.2.0（Latest，9 个资产：4 压缩包 + 4 `.sha256` + `SHA256SUMS`）→ Formula 同步提交 `72b2279`（`chore: sync Homebrew formula for v1.2.0 [skip ci]`）到 main。
- Release 核验：https://github.com/Sunrisies/git-repo-scanner/releases/tag/v1.2.0 ；9 个资产本地完整下载后，GitHub API digest、`shasum -a 256 -c SHA256SUMS`、各 `.sha256`、`origin/main:Formula/git-repo-scanner.rb` 三个平台 sha256 完全一致；压缩包内容含二进制 + README.md + CHANGELOG.md；`ruby -c Formula` 与 `scripts/test-update-formula.sh` 通过。
- 正式包匿名运行：macos-aarch64 发布包在本机（arm64）`--version=1.2.0`、`--help` 含 `--anonymous`/REST/缓存说明；在 `env -i PATH=<空目录> HOME=<临时> GIT_REPO_SCANNER_CACHE_DIR=<临时>`（无 token、无 gh）运行真实 `languages --github octocat --format json` 成功：`api=rest`、`anonymous=true`、`public_only=true`、`token_source=anonymous`、8 个公开仓库/5 种语言、`partial=false`，缓存文件仅公开数据；未克隆任何仓库。
- 防重复：仅存在一个 `v1.2.0` 标签（指向 `97a1914`）与一个 Release；Formula 同步仅一次（`72b2279`）；后续 STATE 文档提交触发的 workflow_run 已核验 should_release=false 跳过，无重复发布/无覆盖标签/无新增 Formula 提交。
- 已知限制：REST repo 对象不含默认分支提交 OID，匿名 `languages --compare` 的 `sync` 仍为 `unknown`；匿名 REST 空仓以 `size==0` 且 languages 为空判定；匿名配额通常 60 次/小时，限流时输出部分结果与未完成数量，重跑缓存续查（24h TTL）；macos-x86_64 与 windows-x86_64 本机无 Rosetta/Wine 未原生运行，已校验哈希/压缩包内容并确认 CI 对应平台构建成功（Linux/macOS arm64 已运行）。

## 关键决策（v1.2.0）
- 接口选择：`--anonymous` 完全不解析凭据；否则有 `GITHUB_TOKEN`/`GH_TOKEN`/`gh auth token` 用已认证 GraphQL（保留私有仓库；401 明确失败不回退），无凭据自动匿名 REST（不依赖 gh，仅公开仓库）。
- 匿名 REST 语言口径：逐仓库 `/languages` 拉取全部语言字节并按总字节计算占比，`languages` 输出全部语言；`top_language` 仅标注，过滤 `lang=` 匹配任意语言。
- 匿名缓存固定 `rest-anonymous/` 命名空间（仅公开仓库、无 token、24h TTL、环境变量 `GIT_REPO_SCANNER_CACHE_DIR` 可覆盖），加载时拒绝并丢弃含 `is_private=true` 的缓存；已认证 GraphQL 不缓存，匿名不读认证命名空间。
- 限流与部分结果：主配额耗尽立即报错并给出 UTC 重置时间/距重置秒数（REST 含 Retry-After），不空转重试；`retry-after <= 5s` 最多重试 3 次，>5s 直接报错并给等待秒数；语言/列表中途限流保留已获取结果，`languages_complete=false` 标记未完成，重跑缓存续查。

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
- [x] v1.2.1：修复 GraphQL 查询其他 owner 返回 0 仓库、回归测试、PR #6 CI 全绿并合并 main、自动发布 v1.2.1 与资产/Formula/正式包核验
- [x] v1.2.0：实现匿名 REST 公开查询/强制匿名/限流部分结果/缓存续查与隔离、文档、版本 1.2.0 与测试
- [x] v1.2.0：PR #5 CI 全绿并合并 main
- [x] v1.2.0：自动发布 v1.2.0，核验四平台资产/校验和/Homebrew/正式包匿名运行/不重复发布
- [x] v1.1.0：实现 languages/missing、过滤/汇总/CSV/JSON/Markdown、文档、版本与测试
- [x] v1.1.0：PR #4 CI 全绿并合并 main
- [x] v1.1.0：自动发布 v1.1.0，核验四平台资产/校验和/Homebrew/下载运行/不重复发布
- [x] v1.0.0 实现 workflow/脚本/文档并本地验证、合并与自动发布（历史记录见下）

## 重要路径
- 仓库：`/Volumes/Mac/project/github-work/git-repo-scanner`
- 默认分支：`main`（原 `master` 已原生重命名）
- 工作流：`.github/workflows/{ci,release}.yml`
- 校验脚本：`scripts/verify-release-artifacts.sh` / `scripts/test-verify-artifacts.sh`
- 发布页：https://github.com/Sunrisies/git-repo-scanner/releases/tag/v1.2.1 （历史 v1.2.0：https://github.com/Sunrisies/git-repo-scanner/releases/tag/v1.2.0 ；v1.1.0：https://github.com/Sunrisies/git-repo-scanner/releases/tag/v1.1.0 ；v1.0.0：https://github.com/Sunrisies/git-repo-scanner/releases/tag/v1.0.0 ）
