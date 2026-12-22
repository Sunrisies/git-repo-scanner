# AGENTS.md — git-repo-scanner

## 会话记忆协议（任何 agent 进入本项目先执行）
- 开始工作前先读本目录 `STATE.md`（当前进度/决策/待办/下一步），据此接续，不要 resume/重放旧会话。
- 完整协议见 `PROJECT_MEMORY.md`；工作结束前把状态、待办、下一步写回 `STATE.md`，关键决策即时更新。
- 敏感信息（账号/密码/密钥/token）不得写入记忆文件；以用户当前指令为准。

## 项目目标
只读扫描、对比、体检、统计本地 Git 仓库：scan（同源/同名分组与元数据）、compare（真实同源+提交图关系与未推送/独有分支/浅克隆/对象共享检测）、doctor（保守风险体检，绝不清理）、size（磁盘与去重/可释放估算）；languages（GitHub 已认证 GraphQL 分页 / 无凭据或 --anonymous 匿名 REST 公开查询语言分布 / 离线本地扩展名统计 / 本地与远端对比）、missing（识别 owner 范围内未克隆仓库并保留多副本；匿名模式仅公开仓库）；支持 --summary、--filter、表格/脱敏 JSON/CSV/Markdown 导出、限流部分结果与匿名缓存续查、Homebrew 安装升级与跨平台发布。远端地址与 GitHub 错误信息中的凭据必须脱敏；不上传本地源码、私有数据或凭据。

## 技术栈
- Rust（edition 2024，MSRV 1.85+）
- 依赖：rayon、serde、serde_json、ureq（rustls，用于 GitHub GraphQL 与匿名 REST）
- GitHub Actions：PR CI（fmt/clippy/test/跨平台构建）与 v* 标签/手动打包分发

## 常用命令
```bash
cargo build --locked
cargo test --locked
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
cargo run -- --help
cargo run -- --format json .
cargo run -- compare --format json .
cargo run -- doctor --format json .
cargo run -- size --format json .
cargo run -- languages --github Sunrisies --summary
cargo run -- languages --github octocat --anonymous --summary
cargo run -- languages --local --format json .
cargo run -- languages --compare --github Sunrisies --format json .
cargo run -- missing --github Sunrisies --summary .
bash scripts/test-update-formula.sh
```

## 目录结构
- `src/main.rs`：入口与模块声明
- `src/cli.rs`：子命令/参数解析、帮助/版本、默认根目录
- `src/app.rs`：命令分发、scan/find 编排与 JSON/报告写出
- `src/scan.rs`：仓库发现（嵌套/裸仓/worktree/子模块/权限/符号链接）、`.git` 解析、HEAD/标签/状态
- `src/compare.rs`：真实同源与提交图比较、未推送/独有分支/上游/浅克隆/对象共享检测
- `src/doctor.rs`：保守只读风险体检（auto_cleanup 恒 false）
- `src/size.rs`：磁盘统计、inode 去重共享存储/硬链接、可释放估算
- `src/remote.rs`：凭据脱敏、地址归一化、仓库名提取
- `src/model.rs`：数据结构与分支状态
- `src/report.rs`：同源/同名分组、表格与 scan Markdown 报告
- `src/gitcmd.rs`：统一只读 git 调用（GIT_OPTIONAL_LOCKS=0）
- `src/github.rs`：GitHub 客户端（凭据解析、已认证 GraphQL、无凭据/--anonymous 匿名 REST 公开查询、限流/Retry-After/部分结果、匿名缓存续查与隔离、脱敏）
- `src/languages.rs`：languages 命令（GitHub/本地/对比、本地语言映射、口径说明、导出）
- `src/missing.rs`：missing 命令（规范化远端匹配、未克隆识别、多副本保留）
- `src/filter.rs`：--filter 条件解析与上下文匹配
- `src/output.rs`：表格对齐、字节/百分比格式化、CSV 转义
- `tests/cli.rs` / `tests/v1.rs` / `tests/v2.rs` / `tests/v3.rs`：端到端 CLI 集成测试（v2 含 Mock GraphQL；v3 含 Mock REST/GraphQL、匿名/强制匿名/限流/缓存/认证回归）
- `scripts/update-formula.sh` / `scripts/test-update-formula.sh`：Homebrew Formula 生成与自测
- `Formula/git-repo-scanner.rb`：本仓 Homebrew Formula（发布 workflow 自动同步）
- `.github/workflows/ci.yml`：PR/默认分支（main，兼容 master 迁移）构建测试与 Formula 校验
- `.github/workflows/release.yml`：CI 成功后按 Cargo 版本自动打标签/四平台构建校验/发布 Release/同步 Formula；支持手动 tag 与 workflow_dispatch 演练
- `scripts/verify-release-artifacts.sh`：发布 artifacts 完整性/校验和/内容验证
- `README.md` / `CHANGELOG.md`：中文使用文档与变更日志
- `PROJECT_MEMORY.md` / `AGENTS.md` / `STATE.md`：项目记忆

## 关键约束
- 只读且默认离线，不修改被扫描仓库，不自动 fetch/clone/清理；git 探测设置 `GIT_OPTIONAL_LOCKS=0`。仅 `languages --github/--compare` 与 `missing` 只读调用 GitHub GraphQL 或匿名 REST。
- GitHub 凭据解析顺序 GITHUB_TOKEN → GH_TOKEN → `gh auth token`：有凭据用已认证 GraphQL（保留私有仓库，无效凭据必须明确报错、绝不静默回退匿名）；无凭据自动匿名 REST 公开查询（不依赖 gh）；`--anonymous` 强制不读不发送凭据且不调用 gh；匿名模式仅公开仓库，不能泄露私库数据。
- 匿名 REST 每仓库需拉取全部语言字节分布（不能用主语言代替）；限流给出重置/重试时间，支持部分结果字段（partial/list_complete/incomplete_repos/unfinished_repos）与匿名缓存续查；匿名缓存写 `rest-anonymous/` 命名空间（仅公开数据、不含 token）并与认证数据隔离；已认证 GraphQL 不缓存。
- 凭据只放请求头，不写入任何输出/文件/记忆；错误与响应片段必须脱敏；不上传源码、私有数据或凭据；自定义 GraphQL/REST 端点仅允许 https 或本机回环地址。
- `languages --local` 与 GitHub Linguist 口径不同（扩展名映射、HEAD 树 blob 字节、不做 vendored/生成文件/二进制排除、未提交不计入、未知归 Other）；对比中同步状态缺少证据一律 `unknown`。
- 优先纯文件解析 `.git`，仅在需要精确 ahead/behind/提交图/标签/工作区/子模块状态时调用 git。
- 不跟随符号链接；权限/IO 错误跳过并计数；证据不足标未知。
- 输出（表格、JSON、Markdown 报告、--find）中的所有 remote 地址必须隐藏凭据。
- Homebrew 采用本仓 Formula 方案，不新建外部 tap 仓库。
- 保留已有 CLI 能力（多根目录、--dirty、--find、--json、SEARCH_ROOT、异常仓库跳过/标记）。
- 发布 workflow 遵循最小权限：prepare/build 为 contents: read，仅 release 任务 contents: write。
- 默认分支为 `main`（迁移期兼容 `master`），Formula 同步始终推当前默认分支；不得覆盖已有标签或重复发布 Release。
- 自动发布同一 workflow run 内完成，不依赖 `GITHUB_TOKEN` 推送标签触发下游；Formula 提交带 `[skip ci]`。

## 重要路径
- 仓库：`git@github.com:Sunrisies/git-repo-scanner.git`
- 本地工作目录：`/Volumes/Mac/project/github-work/git-repo-scanner`（历史目录 `~/orca/projects/git-repo-scanner`）
