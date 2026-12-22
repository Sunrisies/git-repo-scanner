# git-repo-scanner

只读扫描、对比、体检、统计本地 Git 仓库，支持 macOS / Linux / Windows。默认离线、不修改被扫描仓库、不自动 fetch；所有 remote 地址中的凭据自动脱敏。

版本：`1.2.0`

## 功能一览

| 命令 | 作用 |
| --- | --- |
| `git-repo-scanner [scan]` | 扫描本地仓库，按同源 remote 或同名分组，输出分支、相对线上 Diff、HEAD、Tags、工作区改动；表格 / 脱敏 JSON |
| `git-repo-scanner compare` | 按真实同源与本地提交图比较仓库与上游：`same` / `ahead` / `behind` / `diverged` / `unknown`，检测未推送提交、独有本地分支、上游缺失/过期、浅克隆、对象未共享 |
| `git-repo-scanner doctor` | 只读风险评估（`low` / `medium` / `high` / `unknown`）：暂存/未暂存/未跟踪/忽略文件、stash、独有提交、子模块、共享 worktree、浅克隆等；证据不足标未知；**绝不自动清理** |
| `git-repo-scanner size` | 磁盘占用统计，按 inode 去重共享 git 存储与硬链接；保守估算同源低风险重复副本的可释放空间 |
| `git-repo-scanner --find <地址>` | 按同源地址查找本地所有副本 |
| `git-repo-scanner languages --github <owner>` | 获取 owner 仓库的语言字节与占比、空仓状态（有凭据用已认证 GraphQL 分页，可访问公开/私有仓库；无凭据自动匿名 REST 公开查询；`--anonymous` 强制匿名；只读、不克隆） |
| `git-repo-scanner languages --local` | 离线本地逐仓库统计语言（HEAD 树 blob 字节按扩展名映射，明确标注与 GitHub Linguist 的口径差异） |
| `git-repo-scanner languages --compare --github <owner>` | 本地与远端按规范化完整远端匹配，对比语言、分支、同步、修改状态（无法判断标 `unknown`）；匿名模式仅匹配公开仓库 |
| `git-repo-scanner missing --github <owner>` | 识别 owner 扫描范围内尚未在本地克隆的仓库；按规范化完整远端匹配并保留同一远端的多份本地副本；匿名模式仅覆盖公开仓库 |

通用能力：

- 支持指定多个路径/盘符；`SEARCH_ROOT` 环境变量可提供默认扫描根目录
- 支持嵌套仓库、裸仓（bare）、链接 worktree、子模块；不跟随符号链接（防循环/越界）；权限/IO 错误跳过并计数
- `--format table|json|csv`（`csv` 仅 `languages` / `missing`）、`--json <路径>`、`--csv <路径>`、`--report <路径>`（脱敏 Markdown 报告）
- 新命令支持 `--summary`（仅汇总）与 `--filter <条件>`（`name=` / `lang=` / `top=` / `visibility=` / `fork=` / `archived=` / `empty=` / `dirty=` / `state=` / `sync=` / `missing=`，裸词按名称子串；多条件 AND）
- 远端凭据脱敏：`https://user:token@host/...` → `https://***@host/...`；敏感查询参数值同样脱敏；GitHub 错误信息与响应片段同样脱敏
- 所有 git 调用设置 `GIT_OPTIONAL_LOCKS=0`，只读探测不刷新/写入 index
- 纯文件解析 `.git` 优先，必要时才调用 git

## 安装

### 方式一：Homebrew（macOS / Linux）

Formula 维护在本仓库的 `Formula/git-repo-scanner.rb`；**不创建外部 tap 仓库**。可直接把本仓作为 tap：

```bash
brew tap Sunrisies/git-repo-scanner https://github.com/Sunrisies/git-repo-scanner
# Homebrew 7+ 会拒绝加载非官方 tap，需要先信任本仓 tap：
brew trust --tap sunrisies/git-repo-scanner
brew install git-repo-scanner
git-repo-scanner --version

# 之后升级
brew update
brew upgrade git-repo-scanner
```

也可以把本地仓库作为 tap 安装（Homebrew 7+ 同样需要 trust）：

```bash
brew tap sunrisies/git-repo-scanner-local "$(pwd)"
brew trust --tap sunrisies/git-repo-scanner-local
brew install sunrisies/git-repo-scanner-local/git-repo-scanner
# 更新仓库并重新 pull 后升级
brew upgrade sunrisies/git-repo-scanner-local/git-repo-scanner
```

> 主分支（`main`，迁移期兼容 `master`）版本提升且 CI 成功后，Release workflow 会自动打标签、构建四平台产物、校验、发布 Release，并运行 `scripts/update-formula.sh` 把最新版本/URL/SHA256 提交回当前默认分支的 `Formula/git-repo-scanner.rb`（只推当前默认分支，绝不推回旧分支）；升级前先 `git pull` 或 `brew update`。公式指向最新已同步的发布版本，`v1.2.0` 发布后即可升级到 1.2.0。Homebrew 7+ 若提示 `Untrusted` / `Not trusted tap`，执行一次 `brew trust --tap sunrisies/git-repo-scanner` 即可。

### 方式二：下载预编译包（推荐通用）

从 [GitHub Releases](https://github.com/Sunrisies/git-repo-scanner/releases) 下载对应平台压缩包（压缩包内含 `git-repo-scanner` 可执行文件、`README.md`、`CHANGELOG.md`）：

| 平台 | 文件示例 | 二进制 |
| --- | --- | --- |
| Linux x64 | `git-repo-scanner-<标签>-linux-x86_64.tar.gz` | `git-repo-scanner` |
| macOS Intel | `git-repo-scanner-<标签>-macos-x86_64.tar.gz` | `git-repo-scanner` |
| macOS Apple Silicon | `git-repo-scanner-<标签>-macos-aarch64.tar.gz` | `git-repo-scanner` |
| Windows x64 | `git-repo-scanner-<标签>-windows-x86_64.zip` | `git-repo-scanner.exe` |

每个压缩包附带同名 `.sha256`，Release 同时提供汇总 `SHA256SUMS`。

```bash
# Linux：校验、解压、安装
sha256sum -c git-repo-scanner-v1.2.0-linux-x86_64.tar.gz.sha256
tar -xzf git-repo-scanner-v1.2.0-linux-x86_64.tar.gz
sudo install -m 755 git-repo-scanner-v1.2.0-linux-x86_64/git-repo-scanner /usr/local/bin/

# macOS：校验、解压、安装
shasum -a 256 -c git-repo-scanner-v1.2.0-macos-aarch64.tar.gz.sha256
tar -xzf git-repo-scanner-v1.2.0-macos-aarch64.tar.gz
sudo install -m 755 git-repo-scanner-v1.2.0-macos-aarch64/git-repo-scanner /usr/local/bin/
```

Windows PowerShell：

```powershell
Get-FileHash .\git-repo-scanner-v1.2.0-windows-x86_64.zip -Algorithm SHA256
Expand-Archive .\git-repo-scanner-v1.2.0-windows-x86_64.zip -DestinationPath .
.\git-repo-scanner-v1.2.0-windows-x86_64\git-repo-scanner.exe --version
```

### 方式三：从源码构建

需要 Rust 1.85+（edition 2024）：

```bash
cargo build --release --locked
# 产物：target/release/git-repo-scanner（Windows 为 git-repo-scanner.exe）
```

## 使用

```text
git-repo-scanner [scan] [选项] [扫描根目录]...
git-repo-scanner compare [选项] [根目录]...
git-repo-scanner doctor [选项] [根目录]...
git-repo-scanner size [选项] [根目录]...
git-repo-scanner languages --github <owner> [--anonymous] [选项]
git-repo-scanner languages --local [选项] [根目录]...
git-repo-scanner languages --compare --github <owner> [--anonymous] [选项] [根目录]...
git-repo-scanner missing --github <owner> [--anonymous] [选项] [根目录]...
git-repo-scanner --find <git地址> [扫描目录]...
```

无参数或 `--help` / `-h` 显示帮助；`--version` / `-V` 显示版本号（`1.2.0`）。

### 通用参数

| 参数 | 说明 |
| --- | --- |
| `[扫描根目录]...` | 可传多个；未传时取 `SEARCH_ROOT`，否则当前目录 |
| `--format <table\|json\|csv>` | `table`（默认）、`json`（脱敏 JSON 输出到 stdout）或 `csv`（仅 `languages` / `missing`） |
| `--json <路径>` | 将脱敏 JSON 写入指定文件（表格 scan 未指定时默认 `repos-<目录名>.json`） |
| `--csv <路径>` | 将 CSV 写入指定文件（仅 `languages` / `missing`；`--format csv` 直接打印到 stdout） |
| `--report <路径>` | 导出脱敏 Markdown 报告（自动创建父目录，适用于所有命令） |
| `--dirty` | scan 模式：检查所有有效仓库工作区未提交改动（含未跟踪文件）；`languages --local` 同样用 `--dirty` 检查改动 |
| `--group-by <remote\|name>` | scan 分组：`remote`（默认，同源归一化）或 `name`（同名仓库） |
| `--find <地址>` | 查找本地副本（忽略协议前缀、凭据、大小写、`.git`） |
| `--github <owner>` | GitHub 用户名或组织名（`languages` / `missing`，只读 API：有凭据用已认证 GraphQL，无凭据自动匿名 REST） |
| `--anonymous` | 强制匿名 REST 公开仓库查询：不读取/不发送任何凭据、不调用 `gh`；仅公开仓库（用于 `languages` / `missing` 的 GitHub 查询） |
| `--local` | `languages`：离线本地逐仓库统计（按扩展名映射） |
| `--compare` | `languages`：本地与远端匹配对比（需同时指定 `--github <owner>`） |
| `--summary` | 仅输出汇总，不输出逐仓库明细（`languages` / `missing`，表格/JSON/CSV 均适用） |
| `--filter <条件>` | 过滤输出范围（`languages` / `missing`；可重复或逗号分隔，多条件 AND） |
| `--version`, `-V` / `--help`, `-h` | 版本 / 帮助 |

### scan：扫描与分组

```bash
git-repo-scanner .
git-repo-scanner --dirty --format json --group-by name .
git-repo-scanner --report report.md ~/projects
```

表格列：`Branch`、`Diff`、`HEAD`、`Tags`、`本地改动`；组头为脱敏 remote（`--group-by name` 时显示 `同名：<name>` 并在路径行附带脱敏 remote）。状态：`✓ 同步`、`↑ 领先 / ↓ 落后`、`⊘ 线上无此分支`、`◦ detached / 无 remote`、`✗ 读取失败`。Diff 基于本地上次 fetch 缓存，不自动 fetch。

### compare：真实同源 + 提交图比较

```bash
git-repo-scanner compare ~/projects
git-repo-scanner compare --format json --report compare.md ~/projects
```

- 关系值：`same`（相同）、`ahead`（领先）、`behind`（落后）、`diverged`（分叉）、`unknown`（未知）
- 真实同源：优先使用分支配置的 upstream（`branch.<name>.remote/merge`）；没有配置时若 `refs/remotes/origin/<branch>` 存在则回退比较并标记 `upstream_config_missing`；上游 remote 与主 remote 归一化地址不一致时标记 `stale`
- 检测：未推送提交（本地所有分支相对全部 remote-tracking 引用的提交数与列表，列表最多 100 条并标记 truncated）、独有本地分支（无同名 remote-tracking 分支）、上游缺失/过期、浅克隆（`.git/shallow`，非相同 tip 保守标 `unknown`，未推送统计置 null）、同源副本对象未共享（objects 目录不同；worktree 共享 common dir 视为共享）
- 默认离线：只使用本地对象与 remote-tracking 引用，不连接远端、不 fetch；无法判断远端服务器最新状态
- 表格/JSON 展示每仓库路径、形态、分支、关系、ahead/behind、merge-base、未推送数量/示例提交、独有分支、上游状态、对象共享、局限列表

### doctor：保守只读风险体检

```bash
git-repo-scanner doctor --dirty .          # --dirty 对 doctor 无额外影响，仍会检查
git-repo-scanner doctor --format json --report doctor.md ~/projects
```

检查项（只读）：

- 工作区：暂存（staged）、未暂存（unstaged）、未跟踪（untracked）、忽略文件（ignored）数量
- stash 数量；独有/未推送提交；独有本地分支
- 子模块（`.gitmodules` + `git submodule status --recursive`，记录 clean/uninitialized/modified/conflict）
- 共享 worktree（`git worktree list --porcelain` 与扫描范围内共享 common git dir）
- 浅克隆、detached HEAD、上游缺失/过期、裸仓等

风险等级：`low`（低）/ `medium`（中）/ `high`（高）/ `unknown`（未知）。

- 已知有风险因素：未提交改动、stash、独有提交、子模块、共享 worktree（高）；忽略文件、独有分支（仅引用）、detached、上游缺失/过期、裸仓（中）
- 任一探测证据不足（仓库损坏、git 失败、浅克隆历史不完整等）→ 风险标 `unknown`，并给出 `unknown_reasons`
- `read_only: true`、`auto_cleanup: false`：**工具绝不自动清理或修改任何文件**
- 用户人工处理后可重新运行 `doctor` 复扫验证（同一命令重新评估，无需缓存）

### size：磁盘占用、去重与可释放估算

```bash
git-repo-scanner size ~/projects
git-repo-scanner size --format json --report size.md ~/projects
```

- 统计文件大小（不含目录元数据），不跟随符号链接（循环链接安全）
- `total_physical_bytes`：按文件身份（Unix `dev+inode`）全局去重，共享 git 存储（worktree common dir）与硬链接只计一次
- `naive_total_bytes`：各仓库引用字节之和；`deduped_bytes`：两者差值
- 每仓库：`referenced_bytes`、`worktree_bytes`、`git_bytes`、`unique_bytes`、`shared_bytes`、`hardlinked_files`、`shared_git_with`、`doctor_risk`
- `reclaimable_bytes`（谨慎下限）：仅当同一真实同源组内存在至少 2 个 `doctor` 低风险副本时，保留一个，估算其余低风险副本的 `unique_bytes`；不包含共享/硬链接字节；不会自动删除任何东西
- `complete`：存在权限/IO 错误、跳过目录或无法读取的仓库时为 `false`，并说明统计可能偏低
- 非 Unix 平台无法按 inode 去重硬链接，会在 `limitations` 中说明

### languages：GitHub / 本地 / 对比

```bash
# 1) GitHub 远端：有凭据用已认证 GraphQL（公开+私有）；无凭据/--anonymous 自动匿名 REST（仅公开）
git-repo-scanner languages --github Sunrisies
git-repo-scanner languages --github Sunrisies --summary
git-repo-scanner languages --github Sunrisies --filter "lang=rust,visibility=private" --format json
git-repo-scanner languages --github Sunrisies --summary --format csv --csv langs.csv
# 无凭据、不发送凭据的公开仓库查询（用户或组织分页 + 每仓库全部语言字节比例）
git-repo-scanner languages --github octocat --anonymous --summary

# 2) 本地离线：逐仓库按 HEAD 树统计（不联网）
git-repo-scanner languages --local .
git-repo-scanner languages --local --dirty --report local-langs.md ~/projects

# 3) 对比：本地 vs GitHub 远端（语言、分支、同步、修改状态；无法判断标 unknown）
git-repo-scanner languages --compare --github Sunrisies ~/projects
git-repo-scanner languages --compare --github Sunrisies --filter sync=unknown --format json ~/projects
```

**认证与接口选择（只读，不上传源码/私有数据/凭据）**

- **有凭据 → 已认证 GraphQL（保留原能力）**：凭据解析顺序 `GITHUB_TOKEN` → `GH_TOKEN` → 本机 `gh auth token`；使用 GraphQL 分页获取 owner 全部可访问公开/私有仓库与全部语言字节，访问私有仓库需要 token 具备 `repo` 权限；只发送只读查询（不执行 mutation、不 clone、不 fetch、不 push）。
- **无效凭据不掩盖**：环境变量或 `gh` 提供的凭据若被 GitHub 判定无效/过期（如 401），命令明确报错并提示认证失败，**绝不会静默回退为匿名查询**。
- **无凭据 → 自动匿名 REST 公开查询**：未发现任何凭据（包括系统未安装/未登录 `gh`）时自动使用 GitHub REST 匿名公开接口，不依赖 `gh`，只返回公开仓库。
- **`--anonymous` 强制匿名**：完全跳过凭据解析——不读取 `GITHUB_TOKEN`/`GH_TOKEN`、不执行 `gh auth token`、请求不携带 `Authorization` 头；即使环境中有 token 或 `gh` 已登录，也只查询公开仓库。
- 输出只记录凭据来源（`GITHUB_TOKEN` / `GH_TOKEN` / `gh` / `anonymous`），绝不输出或落盘 token；所有 GitHub 错误信息、响应片段、本地 remote 地址均脱敏（`***`）。
- 自定义测试端点环境变量：`GIT_REPO_SCANNER_GITHUB_GRAPHQL_URL`（GraphQL）、`GIT_REPO_SCANNER_GITHUB_API_URL`（REST，匿名查询用），都只接受 `https://` 或本机回环地址（避免明文外发凭据）。

**匿名 REST 公开查询口径**

- 用户/组织识别与分页：先读取 `/users/{owner}` 判断类型（组织必要时回退 `/orgs/{owner}`）；用户仓库列表 `GET /users/{owner}/repos?type=owner&per_page=100&page=N`，组织仓库列表 `GET /orgs/{owner}/repos?type=public&per_page=100&page=N`，按 `Link: rel="next"` 或每页 100 条自动翻页。
- **每仓库全部语言字节比例**：对每个仓库调用 `GET /repos/{owner}/{repo}/languages` 获取完整语言→字节映射，按字节降序计算百分比（保留 2 位小数）并输出全部语言（`languages`），`top_language` 仅作主语言标注，绝不用主语言代替分布；`--filter lang=` 可匹配任意非主语言。
- 空仓库：REST 仓库对象没有 `isEmpty` 字段，使用 `size == 0` 初判并结合 `/languages` 是否为空确认（输出 `is_empty=true`、`languages=[]`）；若 `size=0` 但 languages 有数据会修正为非空。
- REST 仓库对象不含默认分支提交 OID，因此 `languages --compare` 的 `sync` 可能为 `unknown`（证据不足保持未知）；其余匹配、分支/修改/语言对比逻辑与 GraphQL 模式一致。
- `--anonymous` / 自动匿名的 `languages --compare` 与 `missing` 只覆盖 owner 的**公开仓库**；私有仓库不会出现在结果、缓存或报告中。

**限流、部分结果与缓存续查**

- 匿名 REST 配额较低（通常 60 次/小时）：限流响应（403/429 且主配额耗尽）直接报错并给出 UTC 重置时间与距重置约多少秒，不空转重试；次级限流（`retry-after`）≤5 秒自动重试，>5 秒明确报错并给出建议等待秒数；5xx/网络错误最多重试 3 次。
- **部分结果**：仓库列表或逐仓库语言查询中途限流/失败时保留已获取结果，不丢弃；报告明确给出 `partial=true`、`list_complete`、`incomplete_repos`（未完成数量）、`unfinished_repos`（未完成仓库列表）与 `warnings`（含重置/重试时间），未完成语言数据的仓库 `languages_complete=false`，不会用空语言伪装成已完成。
- **匿名缓存续查**：匿名 REST 进度写入独立缓存命名空间 `rest-anonymous/<owner>.json`（默认保留 24 小时，可用 `GIT_REPO_SCANNER_CACHE_DIR` 指定目录）；重跑同一 owner 时跳过已完成的仓库列表分页与语言请求，只续查未完成部分，并给出 `cache.hit` / `resumed_repos` / `resumed_repo_list` / `saved`。
- **匿名缓存隔离与私库保护**：匿名缓存只写入公开仓库数据，绝不包含 token 或私库数据；若缓存被篡改包含 `is_private=true` 会被拒绝并丢弃，已认证数据使用不同命名空间，匿名流程不会读取；已认证 GraphQL 结果不缓存。

**GitHub 模式输出**

- 顶层字段：`api`（`graphql` / `rest`）、`anonymous`、`public_only`、`token_source`、`partial`、`list_complete`、`incomplete_repos`、`unfinished_repos`、`cache`（匿名 REST 时含 `hit`/`resumed_repos`/`resumed_repo_list`/`saved`）、`rate_limit`、`warnings` 等；
- 每个仓库：`name_with_owner`、`url`、`ssh_url`、`is_private`、`is_fork`、`is_archived`、`is_empty`、`disk_usage_kb`、`default_branch`、`default_branch_oid`、`pushed_at`、`updated_at`、`total_bytes`、`top_language`、`languages`（`name`/`color`/`bytes`/`percent`，百分比保留 2 位小数）、`languages_complete`；
- 自动分页：GraphQL 仓库连接每页 100 个、按 `hasNextPage` 继续，单仓库语言超过 100 种时继续分页补齐；匿名 REST 按 `Link rel="next"` 翻页并逐个请求 `/languages`；
- `--summary`：`summary` 含仓库总数、公开/私有、fork/归档/空仓数、总字节、语言数、按语言汇总（`bytes`/`percent`/`repos_count`/`top_repos_count`）；JSON 中 `summary_only=true` 且 `repos=[]`；
- 限流处理：主配额耗尽直接报错并给出 UTC 重置时间（REST 还给出距重置约多少秒与 Retry-After）；次级限流（`retry-after`）在 5 秒内自动重试，否则明确报错并给出建议等待秒数；5xx/网络错误最多重试 3 次；所有错误均脱敏；部分结果与缓存续查见上文；
- CSV：明细每个“仓库-语言”一行（空仓库也保留一行空语言/0 字节；未完成仓库 `languages_complete=false`，JSON/Markdown/表格与 stderr 会明确提示部分结果与未完成数量）；`--summary` 时导出语言汇总（`language,bytes,percent,repos_count,top_repos_count`）。

**本地模式口径与差异（重要）**

- 离线只读：对每个本地仓库执行 `git ls-tree -r -l -z HEAD`，按 HEAD 提交树中每个 blob 的 git 字节数与文件路径扩展名/特殊文件名映射语言；
- 与 GitHub Linguist 口径不同：本地不做 vendored / 生成文件 / 文档 / 二进制内容排除，不做内容级语言识别，未跟踪或未提交改动不计入（统计基数为 `HEAD` 树），无法识别归入 `Other`，因此本地字节/占比与 GitHub 页面不会完全一致，语言集合也可能不同；
- 仓库状态：`ok`（已统计）、`empty`（无提交）、`invalid`（`.git` 异常）、`unknown`（HEAD 树读取失败）；
- CSV：明细每个“仓库-语言”一行；`--summary` 时导出语言汇总。

**对比模式口径与状态**

- 匹配键：规范化完整远端地址（`github.com/<owner>/<repo>`，忽略协议、凭据、大小写与尾部 `.git`）；同一远端的多份本地副本分别保留；
- `branch_state`：`same`（本地当前分支 = 远端默认分支）、`different`、`unknown`；
- `sync`：`synced` / `ahead` / `behind` / `diverged` / `unknown`。只有在本地分支等于远端默认分支、本地存在对应 remote-tracking 引用且该引用提交与远端默认分支当前提交一致时（并且未 shallow/缺对象）才判定；缺少引用、本地缓存与远端不一致、分支不同、空仓库、无 remote 或无法读取时一律标 `unknown`，**不自动 fetch**；
- `dirty`：`git status --porcelain`（含未跟踪文件）；裸仓库或无法读取时为 `unknown`（JSON `null`）；
- 语言对比：`local_languages`、`remote_languages`、`language_diff`（按语言给出本地/远端字节与占比）、`top_language_match`（主语言是否一致）、`languages_match`（语言集合是否一致，受口径差异影响）；
- 远端未克隆仓库在 JSON 的 `remote_only` 中列出（表格仅显示数量，完整清单可用 `missing`）；CSV 明细每本地仓库一行，`--summary` 导出指标汇总。
- 匿名模式（无凭据自动 / `--anonymous`）：仅使用公开仓库，字段 `api=rest`、`anonymous=true`、`public_only=true`；因 REST 无默认分支 OID，`sync` 多为 `unknown`；部分结果中未完成语言数据的仓库不会给出语言集合/差异结论（保持 `unknown`）并列出 `unfinished_repos`。

### missing：识别扫描范围内未克隆仓库

```bash
git-repo-scanner missing --github Sunrisies ~/projects
git-repo-scanner missing --github Sunrisies --summary
git-repo-scanner missing --github Sunrisies --filter "state=missing,visibility=private" --format csv --csv missing.csv
```

- 扫描范围：指定 owner 下当前凭据可访问的全部公开/私有仓库（可再用 `--filter` 收缩）；本地扫描根目录仅用于匹配哪些仓库已克隆；
- 匹配与多副本：按规范化完整远端地址匹配；同一远端的多份本地副本全部保留在 `cloned[].copies`（`copy_count` 计数，不合并、不丢弃）；凭据已脱敏；
- 输出：`missing`（未克隆仓库，含完整仓库信息与 `normalized`）、`cloned`（已克隆远端 + 全部本地副本路径/分支/HEAD/脱敏 remote）、`other_local_repos`（remote 指向其他 host/owner、无 remote 或 `.git` 异常，不计入未克隆判定）；
- `summary`：`remote_total`、`scope_total`、`missing_total`、`missing_public`、`missing_private`、`cloned_remotes`、`local_copies_total`、`multi_copy_remotes`、`other_local_repos`；
- CSV：明细每仓库一行，`status` 为 `missing` 或 `cloned`（含 `copies` 与 `local_paths`）；`--summary` 导出 `metric,value` 汇总；
- 只读：不自动 clone、不 fetch、不修改本地仓库；未检查工作区改动（`dirty` 过滤不适用）。
- 匿名模式（无凭据自动 / `--anonymous`）：扫描范围仅 owner 公开仓库（`public_only=true`，`missing_private=0`），私有仓库不会出现；部分结果与缓存续查语义同 `languages --github`，未完成语言数据时 `lang` 过滤可能无法匹配。

### 过滤与导出通用说明

- `--filter` 条件可重复或逗号分隔，全部条件 AND；裸关键词等价于 `name=<关键词>`（大小写不敏感子串，匹配仓库名/路径/脱敏 remote）；
- 支持键：`name`/`q`/`repo`、`lang`/`language`、`top`/`top_language`、`visibility=public|private`、`fork=`、`archived=`、`empty=`、`dirty=`、`state=ok|empty|invalid|unknown|missing|cloned`、`sync=synced|ahead|behind|diverged|unknown`、`missing=true|false`；
- 无法判断的属性视为不匹配（例如本地命令没有 `visibility`、`missing` 命令没有 `dirty`；对比模式 `top=` 优先取远端主语言，语言集合取本地与远端并集）；
- 过滤只缩小展示/汇总/导出范围，不减少 `languages --github` / `missing` 已分页获取的全部仓库（元数据中保留 `fetched_repos` 与筛选后数量）；
- `--summary` 只输出汇总：JSON 中明细数组为空且 `summary_only=true`；CSV 输出该命令的汇总视图；Markdown 报告同样只含汇总；
- JSON 写入 `--json <路径>`、CSV 写入 `--csv <路径>`、Markdown 写入 `--report <路径>`，自动创建父目录；与 `--format` 可同时使用。

### JSON 与报告导出

- `scan --format json`：分组数组，每组含 `group_by`、`key`、`name`、`remote_url`、`repos`；repo 含 `path`、`name`、`kind`、`branch`、`head`、`tags`、`status`、`dirty`、`remote`
- `compare --format json`：`command`、`version`、`offline`、`roots`、`skipped_dirs`、`summary`、`limitations`、`repos`（字段见上）
- `doctor --format json`：`command`、`version`、`read_only`、`offline`、`auto_cleanup`、`summary`、`limitations`、`repos`
- `size --format json`：`command`、`version`、`read_only`、`offline`、`summary`、`limitations`、`shared_git_storages`、`reclaimable_candidates`、`repos`
- `--find --format json`：`{ address, roots, count, skipped_dirs, repos }`
- `languages --github --format json`：`command`、`mode=github`、`version`、`owner`、`owner_type`、`token_source`、`api`、`anonymous`、`public_only`、`fetched_repos`、`filtered_repos`、`pages_fetched`、`total_count`、`filter`、`summary_only`、`partial`、`list_complete`、`incomplete_repos`、`unfinished_repos`、`cache`、`rate_limit`、`warnings`、`summary`、`repos`、`limitations`
- `languages --local --format json`：`command`、`mode=local`、`version`、`offline=true`、`roots`、`skipped_dirs`、`check_dirty`、`filter`、`summary_only`、`summary`、`repos`（`path`/`name`/`branch`/`head`/`remote`/`state`/`dirty`/`total_bytes`/`languages`）、`limitations`
- `languages --compare --format json`：`command`、`mode=compare`、`owner`、`owner_type`、`token_source`、`api`、`anonymous`、`public_only`、`roots`、`skipped_dirs`、`fetched_repos`、`filtered_local_repos`、`summary_only`、`partial`、`list_complete`、`incomplete_repos`、`unfinished_repos`、`cache`、`rate_limit`、`warnings`、`summary`（含 `sync`/`dirty`/`branch`/`top_language`/`language_set` 计数）、`local_repos`、`remote_only`、`limitations`
- `missing --format json`：`command`、`mode=github`、`owner`、`owner_type`、`token_source`、`api`、`anonymous`、`public_only`、`roots`、`skipped_dirs`、`fetched_repos`、`scope_repos`、`summary_only`、`partial`、`list_complete`、`incomplete_repos`、`unfinished_repos`、`cache`、`rate_limit`、`warnings`、`summary`、`missing`、`cloned`、`other_local_repos`、`limitations`
- 所有输出（终端表格、JSON、CSV、Markdown 报告）中的 remote 凭据、敏感查询参数与 GitHub 错误信息均已脱敏为 `***`
- `--report <路径>` 生成中文 Markdown 报告，包含汇总、仓库明细、局限说明与只读/不清理声明

## 边界与安全

- **嵌套仓库**：发现父仓库后仍继续扫描其工作树以发现嵌套仓库/子模块（跳过 `.git`）
- **裸仓**：识别 `core.bare=true` 且含 HEAD/objects/refs 的目录，不进入其内部对象目录
- **worktree / 子模块**：解析 `.git` 文件中的 `gitdir:` 与 `commondir`，共享 common git dir 的仓库在 size/compare/doctor 中正确关联
- **权限错误**：无法读取的目录跳过并计入 `skipped_dirs`，不中断扫描；size 标 `complete=false`
- **符号链接安全**：目录遍历与尺寸统计均不跟随符号链接（防止循环与越界）；`.git` 为符号链接时视为异常
- **只读**：所有 git 探测设置 `GIT_OPTIONAL_LOCKS=0`；doctor 永不清理；size/compare 不写仓库
- **离线局限**：scan/compare/doctor/size/find 与 `languages --local` 默认离线、不访问远端，无法确认远端最新状态；上游“过期”仅基于本地配置/引用/对象关系判断
- **GitHub 只读**：仅 `languages --github` / `languages --compare --github` / `missing --github` 只读调用 GitHub API（有凭据用已认证 GraphQL；无凭据自动匿名 REST 公开查询；`--anonymous` 强制不读取/不发送凭据且不调用 `gh`；均不 clone、不 fetch、不写仓库、不上传本地源码或私有数据）；凭据只放入 `Authorization` 请求头，不写入输出/报告/缓存；无效凭据明确报错、不回退匿名；匿名缓存仅存公开仓库数据且与认证命名空间隔离；非 HTTPS 的自定义端点仅允许本机回环地址

## 开发与测试

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets
cargo build --locked --release # 注意：若设置 CARGO_TARGET_DIR 以该目录为准
bash scripts/test-update-formula.sh
bash scripts/test-verify-artifacts.sh target/release/git-repo-scanner
ruby -c Formula/git-repo-scanner.rb
```

测试覆盖：34 个单元测试 + 28 个端到端集成测试（真实 git 仓库 + 本机 Mock GitHub GraphQL/REST 服务，覆盖 languages 三种模式与分页、missing 多副本、匿名 REST 无凭据自动匿名、`--anonymous` 强制不读不发凭据且不调用 gh、用户/组织分页、每仓库全部语言字节分布、空仓、限流/Retry-After/重试时间/部分结果、匿名缓存续查与隔离、compare/missing 公开范围、已认证 GraphQL 回归与无效凭据不回退匿名、限流/认证错误脱敏、CSV/JSON/Markdown 导出与过滤、compare/doctor/size、嵌套/裸仓/worktree/子模块/权限/符号链接、只读复扫、硬链接与共享存储去重等）。

### 代码结构

| 文件 | 职责 |
| --- | --- |
| `src/main.rs` | 入口与模块声明 |
| `src/cli.rs` | 子命令与选项解析、帮助/版本、默认根目录 |
| `src/app.rs` | 命令分发、scan/find 流程、JSON/报告写出 |
| `src/scan.rs` | 仓库发现、`.git` 纯文件解析、HEAD/标签/状态/工作区、裸仓/worktree/子模块 |
| `src/compare.rs` | 真实同源与提交图比较、未推送/独有分支/上游/浅克隆/对象共享检测 |
| `src/doctor.rs` | 保守只读风险体检 |
| `src/size.rs` | 磁盘统计、inode 去重、可释放估算 |
| `src/remote.rs` | 凭据脱敏、地址归一化、仓库名 |
| `src/model.rs` | 数据结构与分支状态 |
| `src/report.rs` | 同源/同名分组、表格与 scan Markdown 报告 |
| `src/gitcmd.rs` | 统一只读 git 子进程调用（`GIT_OPTIONAL_LOCKS=0`） |
| `src/github.rs` | GitHub 客户端：凭据解析（GITHUB_TOKEN/GH_TOKEN/gh；无凭据/`--anonymous` 自动或强制匿名 REST 公开查询）、已认证 GraphQL 分页、REST 用户/组织分页与逐仓库语言查询、限流/Retry-After/部分结果、匿名缓存续查与隔离、脱敏 |
| `src/languages.rs` | `languages` 命令：GitHub/本地/对比模式、本地扩展名语言映射、口径说明、汇总与导出 |
| `src/missing.rs` | `missing` 命令：规范化远端匹配、未克隆识别、多副本保留、汇总与导出 |
| `src/filter.rs` | `--filter` 条件解析与匹配上下文 |
| `src/output.rs` | 表格对齐、字节/百分比格式化、CSV 转义 |
| `tests/cli.rs` / `tests/v1.rs` / `tests/v2.rs` / `tests/v3.rs` | 端到端 CLI 集成测试（v2 覆盖 languages/missing 与 Mock GraphQL；v3 覆盖匿名 REST、无凭据/强制匿名、分页、限流部分结果与缓存续查、缓存隔离、公开范围与认证回归） |
| `scripts/update-formula.sh` | 根据发布校验和生成/同步 Homebrew Formula |
| `scripts/test-update-formula.sh` | Formula 同步脚本离线自测 |
| `Formula/git-repo-scanner.rb` | 本仓 Homebrew Formula（由 release workflow 同步） |
| `CHANGELOG.md` | 中文变更日志 |

## CI 与发布

默认分支为 `main`（从 `master` 通过 GitHub 原生重命名迁移；迁移兼容期 workflow 同时监听 `main` 与 `master`，并始终通过 GitHub API 动态读取当前默认分支来同步 Formula，绝不推回旧分支）。

- **CI**（`.github/workflows/ci.yml`）：`pull_request`、推送到默认分支 `main`（兼容 `master`）以及手动 `workflow_dispatch` 触发，运行 fmt、clippy `-D warnings`、全部测试、shell 脚本语法检查、Formula 同步脚本自测、Formula Ruby 语法校验、release 构建及 Ubuntu / macOS / Windows 三平台构建；权限仅 `contents: read`。
- **Build Release**（`.github/workflows/release.yml`）：
  - **自动发布**：`workflow_run` 监听 `CI` 完成事件（仅默认分支 `main`/`master` 的 `push` 且 CI 成功）。`prepare` 读取 `Cargo.toml` 版本并做幂等/防覆盖检查：若同名 Release 已存在则跳过（防重复发布）；若同名标签已存在且指向其他提交则拒绝覆盖并跳过；否则四平台构建 → `scripts/verify-release-artifacts.sh` 校验 4 个压缩包、`.sha256`、压缩包内容并实际运行 Linux 二进制 `--version`/`--help` → 不存在标签时创建并推送标签（使用 `GITHUB_TOKEN` 推送标签不会触发下游 workflow，因此同一 run 继续完成发布与 Formula 同步）→ 发布 GitHub Release → 动态获取当前默认分支并同步本仓 `Formula/git-repo-scanner.rb`（提交带 `[skip ci]`，防止递归）
  - **手动推送 `v*` 标签**：同样进入校验/构建/发布/Formula 同步流程；已有 Release 跳过，不覆盖已有标签
  - **手动演练（`workflow_dispatch`）**：只构建并上传四平台 artifacts（不发布 Release、不打标签、不同步 Formula），可填 `version` 输入（如 `v1.2.0`）
  - 最小权限：workflow 顶层与 prepare/build 任务 `contents: read`，仅 release 任务 `contents: write`；并发组按目标提交串行，避免同一提交重复发布

| 任务 | Runner | Rust target | 压缩包 |
| --- | --- | --- | --- |
| `linux-x86_64` | `ubuntu-latest` | `x86_64-unknown-linux-gnu` | `.tar.gz` |
| `macos-x86_64` | `macos-15` | `x86_64-apple-darwin` | `.tar.gz` |
| `macos-aarch64` | `macos-15` | `aarch64-apple-darwin` | `.tar.gz` |
| `windows-x86_64` | `windows-latest` | `x86_64-pc-windows-msvc` | `.zip` |

### 维护者发布步骤

**推荐：版本提升后自动发布（无需手动打标签）**

```bash
git checkout main && git pull
# 修改 Cargo.toml 的 version（如 1.0.1）与 Cargo.lock / CHANGELOG，提交并合并到 main
```

合并到 `main` 后 CI 自动运行；CI 成功后 `Build Release` 自动检测到新版本：校验/防覆盖 → 四平台构建与校验 → 创建并推送标签 `vX.Y.Z` → 发布 GitHub Release → 同步 `Formula/git-repo-scanner.rb` 到当前默认分支。已有同名 Release 的版本不会重复发布；已有标签不会被移动或覆盖。

**可选：手动标签发布**

```bash
git checkout main && git pull
git tag v1.0.1 && git push origin v1.0.1
```

手动推送的 `v*` 标签同样会校验/构建/发布并同步 Formula（已有 Release 则跳过）。

**手动演练（不发布）**

在 Actions 页面手动运行 `Build Release` 并填写 `version`（如 `v1.2.0`），只会构建并上传四平台 artifacts，不会打标签/发布/修改 Formula。

发布后验证：

1. Release 资产包含 4 个压缩包、4 个 `.sha256` 与 `SHA256SUMS`，校验全部通过
2. `Formula/git-repo-scanner.rb` 已更新为对应版本与新的 URL/SHA256
3. `brew update && brew upgrade git-repo-scanner` 升级到新版本（或新环境 `brew tap ... && brew install`）

## 分支迁移说明（master → main）

- GitHub 原生重命名默认分支 `master` → `main` 后，旧 `master` 名称不应再被推送；本次 migration 后所有文档、脚本、workflow 的默认分支引用更新为 `main`。
- 迁移兼容：`ci.yml` / `release.yml` 的触发分支同时包含 `main` 与 `master`；Formula 同步只用 GitHub API 读取当前默认分支并推送到该分支，若迁移期间默认分支发生变化会重新拉取并在新默认分支生成/推送，避免推回旧分支。
- 不使用 PAT 或额外 token：自动发布在同一 workflow run 内完成打标签、构建、发布与 Formula 同步，规避 `GITHUB_TOKEN` 推送标签不触发下游 workflow 的问题；Formula 同步提交带 `[skip ci]` 防递归。
