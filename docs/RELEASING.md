# 发布 Glitty

1. 更新工作区版本和 `glitty-core` 的精确依赖。运行 `python tools/release.py check`，检查版本、依赖和本地文档链接。
2. 在干净的提交上运行 `cargo publish --locked --workspace --dry-run`。把提交推送到 main，等待 Desktop 三平台测试通过。只有 Linux、Windows 和 macOS 都完成构建、测试及打包后才发布。
3. 对同一提交执行 `git tag -a v0.1.0 -m "Glitty 0.1.0"` 和 `git push origin v0.1.0`。后续版本替换版本号。标签必须与工作区版本一致。标签推送会再次运行验证，随后创建 GitHub Release，附带三个平台的压缩包和 SHA256SUMS。
4. 首发时在本机用 `cargo publish --workspace --locked` 依次上传 glitty-core 和 glitty，再用 `cargo info --registry crates-io glitty@0.1.0` 核对。若只有前者已成功，检查注册表版本后对后者执行 `cargo publish --locked -p glitty`。不要重复上传已存在的版本。
5. 后续可为两个 crate 分别在 crates.io 配置 GitHub Trusted Publishing，指定 taidge/glitty、desktop.yml 和 crates-io 环境。在 GitHub 保护该环境并限制发布标签，完成后才将仓库变量 CRATES_IO_PUBLISH 设为 true。此时标签发布成功后由 Actions 申请短期令牌并自动上传，跳过手动上传。默认关闭，不向仓库保存个人令牌。
