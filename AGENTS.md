# AGENTS.md — git-repo-scanner

## 会话记忆协议（任何 agent 进入本项目先执行）
- 开始工作前先读本目录 `STATE.md`（当前进度/决策/待办/下一步），据此接续，不要 resume/重放旧会话。
- 完整协议见 `PROJECT_MEMORY.md`；工作结束前把状态、待办、下一步写回 `STATE.md`，关键决策即时更新。
- 敏感信息（账号/密码/密钥/token）不得写入记忆文件；以用户当前指令为准。

## 项目目标
只读扫描本地多个目录下的 Git 仓库：按同源（remote）或同名分组，输出分支、相对线上状态（ahead/behind）、HEAD、标签及可选的未提交改动，支持表格与 JSON、按地址查找副本。远端地址中的凭据必须脱敏。

## 技术栈
- Rust（edition 2024，MSRV 1.85+）
- 依赖：rayon、serde、serde_json
- GitHub Actions：PR CI（fmt/clippy/test/跨平台构建）与 v* 标签/手动打包分发

## 常用命令
```bash
cargo build --locked
cargo test --locked
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
cargo run -- --help
cargo run -- --format json .
```

## 目录结构
- `src/main.rs`：入口与模块声明
- `src/cli.rs`：参数解析、帮助/版本、默认根目录
- `src/app.rs`：扫描/查找流程编排与 JSON 输出
- `src/scan.rs`：目录扫描、`.git` 纯文件解析、HEAD/标签/状态/工作区
- `src/remote.rs`：凭据脱敏、地址归一化、仓库名提取
- `src/model.rs`：数据结构与分支状态
- `src/report.rs`：同源/同名分组与表格渲染
- `tests/cli.rs`：端到端 CLI 集成测试
- `.github/workflows/ci.yml`：PR/主分支构建测试
- `.github/workflows/release.yml`：标签发布与手动打包
- `README.md`：中文安装、使用、发布说明
- `PROJECT_MEMORY.md` / `AGENTS.md` / `STATE.md`：项目记忆

## 关键约束
- 只读扫描，不修改被扫描仓库，不自动 fetch。
- 优先纯文件解析 `.git`，仅在需要精确 ahead/behind/特殊标签/工作区状态时调用 git。
- 输出（表格、JSON、--find）中的所有 remote 地址必须隐藏凭据。
- 保留已有 CLI 能力（多根目录、--dirty、--find、--json、SEARCH_ROOT、异常仓库跳过/标记）。
- 发布 workflow 遵循最小权限：构建任务 contents: read，仅标签发布任务 contents: write。
- 不合并 PR、不创建标签、不实际发布 Release（由 owner 执行）。

## 重要路径
- 仓库：`git@github.com:Sunrisies/git-repo-scanner.git`
- 本地工作目录：`~/orca/projects/git-repo-scanner`
