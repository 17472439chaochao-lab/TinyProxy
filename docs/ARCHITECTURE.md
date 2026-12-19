# TinyProxy 架构说明

## 定位

简单、轻量、够用。不追求功能堆叠：导入订阅 → 选节点 → 启停，
系统代理和 TUN 两个开关，规则分流默认开启。

## 技术选型

| 部分 | 选择 | 原因 |
|---|---|---|
| 语言 | Rust | 跨平台单二进制、性能与体积好 |
| 界面 | Slint | 原生渲染、无 WebView 依赖，Linux 不用装一堆库 |
| 内核 | sing-box（独立进程） | 协议最全（SS/VMess/VLESS/Trojan/Hysteria2/TUIC）、自带 TUN 与规则引擎 |
| 订阅 | 通用订阅（base64 分享链接） | 兼容面最广 |

## 许可隔离

本仓库代码 MIT。sing-box 为 GPL-3.0，因此：

- 内核二进制不进仓库、不打包进发布物；
- 程序运行时从 sing-box 官方 Release 下载到数据目录（计划中），
  或由用户自行放置；
- 两者是独立进程，通过生成的配置文件与 Clash API 通信。

分流规则集（geosite-cn / geoip-cn 的 `.srs`）由内核运行时远程下载更新，
仓库不保存规则数据。

## 模块

- `crates/tinyproxy-core`
  - `subscription`：通用订阅解析（ss/vmess/vless/trojan/hysteria2/tuic 分享链接 → 节点）
  - `config`：sing-box 配置生成（mixed 入站、可选 TUN、规则分流、DNS、Clash API）
  - `core_proc`：内核二进制查找、配置校验（`sing-box check`）、进程启停
  - `sysproxy`：系统代理开关（Windows 注册表 / macOS networksetup / Linux gsettings）
- `crates/tinyproxy-gui`：Slint 界面与事件接线

## 平台要点

- Windows：系统代理写 HKCU Internet Settings；TUN 需管理员权限（Wintun 由内核处理）。
- macOS：系统代理走 `networksetup`（需识别当前网络服务名，不能写死 Wi-Fi）；
  TUN 需 root；正式分发需签名与公证，自用可绕过。
- Linux：系统代理走 GNOME `gsettings`（KDE 待支持）；TUN 需 root 或 CAP_NET_ADMIN。

## 路线图

1. ✅ 骨架：订阅解析、配置生成、系统代理、界面
2. 订阅链接拉取（HTTP）与定时更新、订阅持久化
3. 内核自动下载与版本管理（按平台/架构）
4. 节点延迟测速（Clash API）、流量统计
5. 设置持久化（平台配置目录）、开机自启、托盘图标
6. 打包：Windows 安装包、macOS dmg（Intel/ARM）、Linux AppImage/tar
7. CI 多平台构建与发布
