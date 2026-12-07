# git-repo-scanner

扫描本地多个目录/盘符下的所有 Git 仓库，按 remote 分组输出表格，显示分支、相对线上分支的差距（ahead/behind）以及可选的本地未提交改动检查。

纯文件解析 `.git`（HEAD / config / packed-refs）优先，尽量不启动 git 进程；只有确实检测到版本差异时才调用 `git rev-list`。

## 功能

- 一次扫描多个根目录（如 `D:\project C:\`），结果合并成一张表、一份 JSON，同 remote 的副本会跨盘归到一组
- 四种输出状态：`✓ 同步`、`↑ 领先 / ↓ 落后`、`⊘ 线上无此分支`、`◦ detached / 无 remote`
- 异常仓库（空 `.git` / 损坏的 HEAD）显式标为 `✗ 读取失败`，不伪装成 detached
- 无权限目录自动跳过，不中断全盘扫描
- `--find` 按仓库地址宽松匹配本地副本（忽略大小写、协议前缀、尾部 `.git`）
- `--dirty` 对同步仓库精确检查未提交改动（含未跟踪文件）
- `--json` 指定输出路径

## 用法

```text
git-repo-scanner [--dirty] [--json <路径>] [扫描根目录]...
git-repo-scanner --find <git地址> [扫描目录]...
```

参数：

| 参数 | 说明 |
| --- | --- |
| `[扫描根目录]...` | 可传多个；默认取当前目录，可用 `SEARCH_ROOT` 环境变量覆盖 |
| `--dirty` | 对「✓ 同步」仓库检查本地未提交改动（精确但较慢） |
| `--find <地址>` | 查询某仓库在本地有哪些副本 |
| `--json <路径>` | 指定 JSON 输出路径（默认 `repos-<目录名>.json`） |
| `--help` / `-h` | 显示中文帮助 |

示例：

```bash
# 扫描当前目录
git-repo-scanner

# 同时扫描两个盘，并检查本地改动
git-repo-scanner --dirty D:\project C:\

# 指定 JSON 输出位置
git-repo-scanner --json D:\out\repos.json D:\project

# 查找某个仓库的所有本地副本
git-repo-scanner --find github.com/foo/bar.git D:\project C:\
```

输出示例：

```text
       Branch  Diff          本地改动
https://github.com/foo/bar.git
├─ D:/project/bar
│  main  ✓ 同步  有改动
└─ C:/work/bar
   main  ↑1        —
```

说明：

- **Diff** 是相对线上同名分支的差距，基于本地上次 `fetch` 的缓存，**不会自动 fetch**。
- **本地改动** 仅在「✓ 同步」且加了 `--dirty` 时检查；红=有改动，绿=干净，灰/—=未检查。
- 结果以表格打印到终端，同时写入 JSON 文件。

## 构建

需要 Rust 1.85+（edition 2024）。

```bash
cargo build --release
```

产物在 `target/release/git-repo-scanner`（Windows 为 `git-repo-scanner.exe`）。

## 发布

GitHub Actions 会在推送 `v*` 标签时自动为 Linux、macOS、Windows 构建发布版，并上传到对应的 GitHub Release。

```bash
git tag v0.1.1
git push origin v0.1.1
```

也可以手动触发 workflow（Actions → Build Release → Run workflow）。
