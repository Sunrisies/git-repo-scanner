# STATE — git-repo-scanner

## 当前任务
按 owner 明确授权：在 `/Volumes/Mac/project/github-work/git-repo-scanner` 独立工作，实现主分支版本提升后 CI 成功自动打标签/四平台构建校验/发布 Release/同步 Formula，兼容 master→main 迁移；测试并开 PR，检查通过后按授权合并进 master，再用 GitHub 原生 rename 改为 main，核验默认分支、保护规则、CI、发布资产与 Formula；以自动流程补发当前 v1.0.0（当前未发布、不另行升版本）。

## 当前进度
- 已核实：PR #2 已合并（1fc7a09），v1.0.0 尚未打标签/发布；最新 Release 仍为 v0.1.1；默认分支 master，无分支保护/rulesets，default workflow permissions=read。
- 已克隆到 `/Volumes/Mac/project/github-work/git-repo-scanner` 并从 origin/master 建分支 `chore/auto-release-main-migration`。
- 已重写 CI/release workflow：
  - CI 触发 pull_request + push main/master + workflow_dispatch；增加 shell 脚本语法/Formula 校验。
  - Build Release：workflow_run 监听 CI 成功后自动发布（Cargo.toml 版本 → 幂等/防覆盖检查 → 四平台 build → verify artifacts → 创建缺失标签/不覆盖已有标签 → 发布 Release → 动态默认分支同步 Formula），保留手动 tag push 校验发布与 workflow_dispatch 仅 artifacts 演练。
  - 新增 scripts/verify-release-artifacts.sh 校验压缩包/哈希/内容与 Linux 二进制。
- 已更新 README/CHANGELOG/AGENTS/STATE 的 main 引用与自动发布说明。

## 关键决策
- 不使用 PAT：自动发布通过 workflow_run 在同一 run 完成标签/构建/发布/Formula，规避 GITHUB_TOKEN 推标签不触发下游。
- 标签只在四平台构建与校验成功后创建；已有同名 Release 跳过；已有标签指向其他提交时拒绝覆盖。
- Formula 同步通过 GitHub API 动态读取 default_branch，迁移期间只推当前默认分支且提交带 [skip ci]。
- 合并 PR 后等待 CI/自动发布完成再执行 GitHub 原生 rename master→main，避免迁移竞态。

## 待办
- [x] 实现 workflow/脚本/文档更新
- [x] 本地验证：cargo fmt/clippy/test 全绿、YAML 语法、shell 语法、Formula 自测、verify artifacts 正向/篡改自测通过
- [ ] 推送分支、开 PR、等待 CI 全绿
- [ ] 按授权合并 PR 进 master，观察 CI 成功后自动发布 v1.0.0（tag/四平台资产/校验/Release/Formula 同步）
- [ ] GitHub 原生 rename master→main；核验默认分支、保护规则、CI、发布资产、Formula；防止推回旧分支
- [ ] 核验迁移后 CI/自动发布不重复发布；汇报链接与验证结果

## 重要路径
- 仓库：`/Volumes/Mac/project/github-work/git-repo-scanner`
- 分支：`chore/auto-release-main-migration`
- 工作流：`.github/workflows/{ci,release}.yml`
- 校验脚本：`scripts/verify-release-artifacts.sh`
