# 发布流程

全自动：**改版本号 → 推送 main → 自动打 tag 并发布 Release**。

## 工作流

- `.github/workflows/ci.yml`：每次推送 main 和 PR 时，在
  Windows / macOS Intel（macos-13）/ macOS Apple Silicon（macos-14）/ Linux
  上跑 fmt 检查、clippy、核心测试和 GUI 编译检查。
- `.github/workflows/release.yml`：推送 main 时触发：
  1. 读取根目录 `Cargo.toml` 的 workspace `version`，拼出 tag `v<version>`；
  2. tag 已存在则跳过（普通推送不会重复发布）；
  3. tag 不存在则四平台构建 release 二进制并打包
     （Windows `.zip`，其余 `.tar.gz`，附 `.sha256` 校验文件）；
  4. 自动创建 tag 和 GitHub Release 并上传全部产物。

## 发新版

1. 修改根目录 `Cargo.toml` 中 `[workspace.package]` 的 `version`（如 `0.1.0` → `0.2.0`）；
2. 提交并推送 main；
3. 等 Release 工作流跑完，Releases 页面即出现 `v0.2.0`。

不需要手动打 tag。手动重跑当前版本：在 GitHub Actions 页面手动触发
Release 工作流（workflow_dispatch），会重新构建并覆盖上传当前版本产物。

## 说明

- 发布包不包含 sing-box 内核（GPL-3.0 许可隔离，见 ARCHITECTURE.md）。
- macOS 产物未签名/公证，自用时需在系统设置中允许运行；
  正式分发需 Apple 开发者证书签名。
