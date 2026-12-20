# git-repo-scanner

只读扫描本地多个目录/盘符下的 Git 仓库，按**同源（remote）**或**同名（仓库名）**分组，输出当前分支、相对线上分支的差距（ahead/behind）、HEAD、标签以及可选的本地未提交改动。支持终端表格与 JSON 输出，并可按仓库地址查找本地所有副本。

纯文件解析 `.git`（HEAD / config / packed-refs / refs）优先，尽量不启动 git 进程；只有确实需要计算版本差异、解析 annotated tag 或检查工作区改动时才调用 git。扫描过程**不修改仓库、不自动 fetch**。

## 功能

- 一次扫描多个根目录/盘符（如 `D:\project C:\`），结果合并成一张表、一份 JSON，同源副本会跨目录归为一组
- 两种分组方式：`--group-by remote`（默认，按归一化 remote 地址同源分组，兼容 https/ssh/scp、大小写与 `.git` 后缀）和 `--group-by name`（按仓库同名分组，可用于对比 fork/镜像）
- 仓库元信息：当前分支、HEAD commit 短哈希、指向 HEAD 的标签（含 annotated tag）、工作区未提交改动
- 四种相对线上状态：`✓ 同步`、`↑ 领先 / ↓ 落后`、`⊘ 线上无此分支`、`◦ detached / 无 remote`
- 异常仓库（空 `.git` / 损坏的 HEAD）显式标为 `✗ 读取失败`，不伪装成 detached
- 无权限目录自动跳过，不中断全盘扫描
- `--dirty` 检查工作区未提交改动（含未跟踪文件），适用于所有有效仓库
- `--find <地址>` 按仓库地址宽松匹配本地副本，输出分支/HEAD/标签/差距/本地改动
- 表格与 JSON 两种输出格式，`--json <路径>` 可写入指定文件
- **远端地址中的凭据自动脱敏**：`https://user:token@host/...` 显示为 `https://***@host/...`，查询参数中的 token/key/password 等敏感字段值也替换为 `***`

## 安装

### 方式一：下载预编译包（推荐）

从 [GitHub Releases](https://github.com/Sunrisies/git-repo-scanner/releases) 下载对应平台的压缩包：

| 平台 | 文件示例 | 二进制 |
| --- | --- | --- |
| Linux x64 | `git-repo-scanner-<版本>-linux-x86_64.tar.gz` | `git-repo-scanner` |
| macOS Intel | `git-repo-scanner-<版本>-macos-x86_64.tar.gz` | `git-repo-scanner` |
| macOS Apple Silicon | `git-repo-scanner-<版本>-macos-aarch64.tar.gz` | `git-repo-scanner` |
| Windows x64 | `git-repo-scanner-<版本>-windows-x86_64.zip` | `git-repo-scanner.exe` |

每个压缩包都附带同名 `.sha256` 文件，Release 还提供汇总的 `SHA256SUMS`。

**校验并解压（Linux）：**

```bash
sha256sum -c git-repo-scanner-<版本>-linux-x86_64.tar.gz.sha256
tar -xzf git-repo-scanner-<版本>-linux-x86_64.tar.gz
sudo install -m 755 git-repo-scanner-<版本>-linux-x86_64/git-repo-scanner /usr/local/bin/
git-repo-scanner --version
```

**校验并解压（macOS）：**

```bash
shasum -a 256 -c git-repo-scanner-<版本>-macos-aarch64.tar.gz.sha256
tar -xzf git-repo-scanner-<版本>-macos-aarch64.tar.gz
sudo install -m 755 git-repo-scanner-<版本>-macos-aarch64/git-repo-scanner /usr/local/bin/
git-repo-scanner --version
```

**校验并解压（Windows PowerShell）：**

```powershell
Get-FileHash .\git-repo-scanner-<版本>-windows-x86_64.zip -Algorithm SHA256
# 输出应与 .sha256 文件中哈希一致
Expand-Archive .\git-repo-scanner-<版本>-windows-x86_64.zip -DestinationPath .
.\git-repo-scanner-<版本>-windows-x86_64\git-repo-scanner.exe --version
```

也可以把解压出的目录加入 `PATH` 后直接运行 `git-repo-scanner`。

### 方式二：从源码构建

需要 Rust 1.85+（edition 2024）。

```bash
cargo build --release --locked
# 产物：target/release/git-repo-scanner（Windows 为 git-repo-scanner.exe）
```

## 使用

```text
git-repo-scanner [选项] [扫描根目录]...
git-repo-scanner --find <git地址> [扫描目录]...
```

无参数或 `--help` / `-h` 显示帮助；`--version` / `-V` 显示版本号。

### 参数

| 参数 | 说明 |
| --- | --- |
| `[扫描根目录]...` | 可传多个；未传时取 `SEARCH_ROOT` 环境变量，否则取当前目录 |
| `--dirty` | 检查所有有效仓库的工作区未提交改动（含未跟踪文件，精确但较慢） |
| `--format <table\|json>` | 输出格式：`table`（默认，终端表格）或 `json`（打印 JSON 到 stdout） |
| `--group-by <remote\|name>` | 分组方式：`remote`（默认，同源 remote）或 `name`（仓库同名） |
| `--json <路径>` | 将 JSON 写入指定文件（表格模式未指定时默认写入当前目录 `repos-<目录名>.json`） |
| `--find <地址>` | 按仓库地址宽松匹配（忽略协议前缀、凭据、大小写与尾部 `.git`）查询本地副本；默认同时检查本地改动 |
| `--version`, `-V` | 显示版本号 |
| `--help`, `-h` | 显示中文帮助 |

环境变量：`SEARCH_ROOT` 为默认扫描根目录（优先级高于当前目录）。

### 示例

```bash
# 扫描当前目录（输出表格 + 写入 repos-<目录名>.json）
git-repo-scanner .

# 同时扫描两个盘并检查本地改动
git-repo-scanner --dirty D:\project C:\

# JSON 输出到终端
git-repo-scanner --format json /path/to/projects

# 按仓库同名分组，JSON 写入指定文件
git-repo-scanner --format json --group-by name --json out/repos.json ~/project

# 查找某个仓库的所有本地副本
git-repo-scanner --find github.com/foo/bar /path/to/projects

# 查找结果输出 JSON
git-repo-scanner --find git@github.com:foo/bar.git --format json /path/to/projects
```

### 表格输出

```text
   Branch  Diff     HEAD     Tags               本地改动
https://***@github.com/foo/bar.git
├─ D:/project/bar
│  main    ✓ 同步   3f2a1b0  v1.2.0              干净
└─ C:/work/bar
   main    ↑1       9c8d7e6  —                   有改动
```

（终端中会按状态着色：绿=同步/干净，黄=领先，红=落后/有改动，品红=分叉，灰=未检查/无法比较。）

- **Branch**：当前分支；detached HEAD 显示 `<detached>`，损坏仓库显示 `<异常>`
- **Diff**：相对线上 origin/同名分支（或配置的上游分支）的差距，基于本地上次 `fetch` 的缓存，**不会自动 fetch**
- **HEAD**：HEAD 指向的 commit 短哈希；detached 时也会显示
- **Tags**：指向 HEAD 的标签，多个用逗号分隔；无标签显示 `—`
- **本地改动**：仅在加 `--dirty` 时检查；红色=有改动，绿色=干净，灰色 `—`=未检查或无法检查
- 同源分组的组头只显示一次脱敏后的 remote 地址；`--group-by name` 时组头显示 `同名：<name>`，每个副本路径后附带其脱敏 remote

状态图例：`✓ 同步=与线上一致  ↑=领先未push  ↓=落后需pull  ⊘=线上无此分支  ◦=无法比较  ✗=读取失败`。

### JSON 输出

全量扫描的 JSON 顶层是分组数组：

```json
[
  {
    "group_by": "remote",
    "key": "github.com/foo/bar",
    "name": "bar",
    "remote_url": "https://***@github.com/foo/bar.git",
    "repos": [
      {
        "path": "/path/to/bar",
        "name": "bar",
        "branch": "main",
        "head": "3f2a1b0...（完整 commit SHA）",
        "tags": ["v1.2.0"],
        "status": "Synced",
        "dirty": false,
        "remote": "https://***@github.com/foo/bar.git"
      }
    ]
  }
]
```

- `status` 取值：`"Synced"`、`"Diverged"`（`{"Diverged":{"ahead":1,"behind":0}}`）、`"NoUpstream"`、`"Detached"`、`"NoRemote"`、`"Invalid"`
- `dirty` 取值：`true`（有改动）、`false`（干净）、`null`（未加 `--dirty` 或无法检查）
- `remote_url` / `remote` 均已脱敏，不会出现凭据
- `--group-by name` 时组的 `remote_url` 为 `null`，每个 repo 仍带自己的脱敏 `remote`

`--find` 的 JSON 结构：

```json
{
  "address": "https://***@github.com/foo/bar.git",
  "roots": ["/path/to/projects"],
  "count": 2,
  "skipped_dirs": 0,
  "repos": [ /* 与上面 repos 元素同结构 */ ]
}
```

## 开发与测试

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets
cargo build --locked --release
```

测试包含各模块内的单元测试（地址脱敏/归一化、分组、参数解析、状态标签等）与 `tests/cli.rs` 中的端到端测试（真实 git 仓库、表格/JSON/分组/查找/--dirty/异常仓库/多根目录）。

## 代码结构

| 文件 | 职责 |
| --- | --- |
| `src/main.rs` | 程序入口，解析命令行并分发帮助/版本/执行 |
| `src/cli.rs` | 选项解析、帮助/版本文本、默认根目录与状态图例 |
| `src/app.rs` | 全量扫描/`--find` 流程编排、JSON 文件输出 |
| `src/scan.rs` | 目录递归扫描、`.git` 纯文件解析、HEAD/标签/状态/工作区检测 |
| `src/remote.rs` | 远端地址凭据脱敏、地址归一化、仓库名提取 |
| `src/model.rs` | 数据结构与分支状态定义 |
| `src/report.rs` | 同源/同名分组、排序与表格渲染 |
| `tests/cli.rs` | 端到端 CLI 集成测试 |

## 发布与 CI

- **PR/主分支 CI**（`.github/workflows/ci.yml`）：`pull_request` 与推送到 `master` 时运行，包含格式检查、Clippy、测试、release 构建，以及 Ubuntu / macOS / Windows 三平台构建；权限仅 `contents: read`。
- **版本发布/手动打包**（`.github/workflows/release.yml`）：
  - 推送 `v*` 标签：自动构建 4 个平台并发布 GitHub Release，附件包含独立 CLI 压缩包、各自的 `.sha256` 以及汇总 `SHA256SUMS`。
  - 手动触发（`workflow_dispatch`）：只构建并上传 artifacts（不创建 Release），可在对应 run 页面下载；可选 `version` 输入，留空时包名为 `manual-<短SHA>`。
  - 最小权限：workflow 顶层与 build 任务仅 `contents: read`，只有标签触发的 release 任务拥有 `contents: write`。

| 任务 | Runner | Rust target | 压缩包 |
| --- | --- | --- | --- |
| `linux-x86_64` | `ubuntu-latest` | `x86_64-unknown-linux-gnu` | `.tar.gz` |
| `macos-x86_64` | `macos-15` | `x86_64-apple-darwin` | `.tar.gz` |
| `macos-aarch64` | `macos-15` | `aarch64-apple-darwin` | `.tar.gz` |
| `windows-x86_64` | `windows-latest` | `x86_64-pc-windows-msvc` | `.zip` |

维护者发布步骤（PR 合并后）：

```bash
git tag v0.2.0
git push origin v0.2.0
```

推送标签后等待 `Build Release` workflow 完成即可在 Releases 页面看到对应版本与校验文件。
