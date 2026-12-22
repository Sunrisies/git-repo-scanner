# 变更日志

本项目的所有重要变更记录在此文件中。

## [1.2.1] - 2026-12-22

### 修复

- 修复已认证 GraphQL 查询 `languages --github <owner>` / `missing --github <owner>` 查询**其他用户**时恒返回 0 个仓库的问题：`User.repositories` 的 `affiliations: [OWNER]` 是相对当前认证 viewer 的过滤（只保留 viewer 自己拥有的仓库），会导致查看任意其他用户/非本人 owner 时列表为空。现仅保留 `ownerAffiliations: [OWNER]`，按“被查询 owner 自己拥有的仓库”过滤，同时保留查询本人时的私有仓库与全部分页能力。
- 增加回归断言（单元测试 + Mock GraphQL 请求检查），防止再次引入 viewer 相对过滤。

## [1.2.0] - 2026-12-22

### 新增

- 新增 GitHub REST 匿名公开仓库查询（`languages --github/--compare`、`missing`）：
  - **无凭据自动匿名**：未检测到 `GITHUB_TOKEN`/`GH_TOKEN` 且本机无可用 `gh` 凭据时，自动使用 GitHub REST 匿名公开接口（`/users/{owner}/repos` 或 `/orgs/{owner}/repos` 分页 + 每仓库 `/repos/{owner}/{repo}/languages`），不依赖 `gh`，不克隆仓库；
  - **`--anonymous` 强制匿名**：完全跳过凭据解析——不读取 `GITHUB_TOKEN`/`GH_TOKEN`、不执行 `gh auth token`、请求不携带 `Authorization` 头；即使环境中有 token 或 `gh` 已登录也只查询公开仓库；
  - **保留已认证 GraphQL，不掩盖失效凭据**：有凭据时仍使用已认证 GraphQL（保留私有仓库访问与语言分页）；凭据无效/过期（如 401）时明确报错认证失败，绝不静默回退匿名查询；
  - **用户/组织分页与全语言分布**：自动翻页（`Link: rel="next"`/每页 100），逐仓库拉取全部语言→字节映射并按字节降序计算百分比（`languages` 保留全部语言，`top_language` 仅作标注，不用主语言代替分布；`--filter lang=` 可匹配任意非主语言）；支持空仓（`size==0` + languages 为空确认 `is_empty=true`，`languages=[]`）；
  - **summary / filter / 导出**：匿名 REST 模式与已认证 GraphQL 共享 `--summary`、`--filter`、表格/脱敏 JSON/CSV/Markdown 导出；`compare` 与 `missing` 在匿名模式下只覆盖公开仓库（`public_only=true`，私有仓库不出现在结果、缓存或报告中）。
- 限流、部分结果与缓存续查：
  - 主配额耗尽报错并给出 UTC 重置时间与距重置约多少秒（REST 同时给出 `Retry-After`），不空转重试；次级限流 `retry-after ≤ 5s` 自动重试，否则报错并给出建议等待秒数；5xx/网络错误最多重试 3 次；错误信息统一脱敏；
  - 仓库列表或逐仓库语言查询中途限流/失败时保留已获取结果，报告明确 `partial`、`list_complete`、`incomplete_repos`、`unfinished_repos`、`warnings`，未完成语言数据的仓库 `languages_complete=false`（不会伪装为空仓库）；`compare` 不会对未完成语言数据的远端给出语言集合/差异结论（保持 `unknown`）；
  - 匿名缓存续查：进度写入独立命名空间 `rest-anonymous/<owner>.json`（默认保留 24 小时，可用 `GIT_REPO_SCANNER_CACHE_DIR` 指定目录），重跑同一 owner 只续查未完成分页/仓库语言，并输出 `cache.hit`/`resumed_repos`/`resumed_repo_list`/`saved`；
  - 匿名缓存隔离与私库保护：匿名缓存只写公开仓库数据、不存 token；若缓存被篡改包含 `is_private=true` 会拒绝并丢弃；已认证数据使用不同命名空间，匿名流程不读取；已认证 GraphQL 结果不缓存。
- 新增 `--anonymous` CLI 选项与中文帮助/示例说明（`languages` / `missing` 的 `--github` 查询）。
- 新增 `tests/v3.rs` 端到端测试（本机 Mock REST/GraphQL 服务）：覆盖无凭据自动匿名（PATH 中无 `gh`）、`--anonymous` 强制不读不发凭据且不调用 `gh`、用户/组织分页、每仓库全部语言字节比例与空仓、summary/filter/CSV/JSON/Markdown 导出、限流报错与重置时间、Retry-After 重试/不等待、限流部分结果与缓存续查、匿名缓存隔离/拒绝私库缓存、compare/missing 公开范围、已认证 GraphQL 回归与无效凭据不回退匿名。

### 改进

- 版本提升至 `1.2.0`；`languages --github`/`--compare`/`missing` 报告新增 `api`、`anonymous`、`public_only`、`partial`、`list_complete`、`incomplete_repos`、`unfinished_repos`、`cache` 等字段，仓库新增 `languages_complete`。
- README 补充中文文档：认证与接口选择（GraphQL/匿名 REST/`--anonymous`）、无效凭据处理、用户/组织分页、全语言分布口径、空仓判定、限流与重试时间、部分结果与缓存续查、匿名缓存隔离与私库保护、compare/missing 公开范围与限制。
- 所有既有命令与已认证 GraphQL 行为保持兼容（`--filter`/`--summary`/导出/脱敏不变）。

## [1.1.0] - 2026-12-21

### 新增

- 新增 `languages` 子命令，支持三种模式：
  - `languages --github <owner>`：Rust 原生 GraphQL 客户端（ureq + rustls）分页获取指定 owner 全部可访问公开/私有仓库，读取全部语言字节与占比、空仓状态、默认分支与最新提交、fork/归档/磁盘占用等；无需克隆仓库；支持 `--summary`、`--filter`、表格 / JSON / CSV 导出与 Markdown 报告；
  - `languages --local [根目录]...`：离线只读逐仓库统计，基于 `git ls-tree -r -l -z HEAD` 的 blob 字节按扩展名/特殊文件名映射语言；明确注明与 GitHub Linguist 的口径差异（不排除 vendored/生成文件/二进制、不做内容识别、未提交改动不计入、未知归 `Other`）；
  - `languages --compare --github <owner> [根目录]...`：按规范化完整远端地址匹配本地副本与远端仓库（多副本分别保留），输出语言明细/主语言与语言集合是否一致、本地与远端分支、同步状态（`synced`/`ahead`/`behind`/`diverged`/`unknown`）与修改状态（`dirty`）；缺少跟踪引用、缓存与远端不一致、分支不同、空仓/无 remote 等一律标 `unknown`（不自动 fetch）。
- 新增 `missing --github <owner> [根目录]...`：识别 owner 扫描范围内尚未在本地克隆的仓库；按规范化完整远端地址匹配，保留同一远端的多份本地副本（`copies`/`copy_count`），单列未匹配的本地仓库（`other_local_repos`）；支持 `--summary`、`--filter`、表格/JSON/CSV/Markdown。
- 新增通用 `--filter <条件>`（`name`/`lang`/`top`/`visibility`/`fork`/`archived`/`empty`/`dirty`/`state`/`sync`/`missing`，可重复或逗号分隔，AND；裸词按名称子串）、`--summary`、`--csv <路径>` 与 `--format csv`（仅 `languages`/`missing`）。
- GitHub 认证解析顺序：`GITHUB_TOKEN` → `GH_TOKEN` → `gh auth token`；只读 GraphQL，不 clone/fetch/写仓库；凭据仅放入请求头，不写入输出/文件/记忆；错误信息、响应片段、本地 remote 地址统一脱敏（`***`）。
- 限流与错误处理：主配额耗尽报错并给出 UTC 重置时间；次级限流（`retry-after` ≤5s）自动重试，否则明确报错；5xx/网络错误最多重试 3 次；401/403/404/GraphQL 错误给出中文提示；自定义 GraphQL 端点仅允许 `https://` 或本机回环地址（测试/自建兼容用）。
- 新增单元测试与 `tests/v2.rs` 端到端集成测试（本机 Mock GraphQL 服务，覆盖分页、语言二次分页、限流/认证脱敏、过滤、CSV/JSON/Markdown 导出、同步状态、多副本保留与离线本地统计）。

### 改进

- `--format` 扩展 `csv`（保留 `table`/`json` 兼容）；`--report` 适用于全部命令。
- 版本提升至 `1.1.0`；新增依赖 `ureq`（rustls，无系统 TLS 依赖）用于原生 HTTPS GraphQL 请求。
- README 补充中文文档：语言统计口径差异、对比状态判定条件、认证与脱敏、过滤条件、导出格式与限制说明。
- 所有既有命令（scan/compare/doctor/size/find）参数、输出与离线只读行为保持兼容。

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
