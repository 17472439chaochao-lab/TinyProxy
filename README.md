# TinyProxy

一个简单、轻量的跨平台代理客户端。市面上的代理软件大多庞大复杂，
TinyProxy 只做最常用的事：导入订阅、选节点、一键启停。

## 特性（目标）

- 平台：Windows、macOS（Intel / Apple Silicon）、Linux
- 协议：Shadowsocks、VMess、VLESS（含 Reality）、Trojan、Hysteria2、TUIC
- 通用订阅（base64 分享链接）导入
- 系统代理开关、TUN 模式
- 规则分流：国内直连、其余走代理
- Rust + Slint 原生界面，无 WebView 依赖

## 架构

协议实现不自己造轮子，使用成熟的 [sing-box](https://sing-box.sagernet.org/)
作为独立进程内核；本仓库的 Rust 代码负责订阅解析、配置生成、内核进程
管理、系统代理设置和界面。详见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

注意：sing-box 为 GPL-3.0，本仓库代码为 MIT。内核二进制**不包含在仓库中**，
需单独下载放到程序目录或数据目录的 `core/` 下，首次运行自动下载在计划中。

## 图标

应用与托盘图标为蜂鸟图案（透明底）。仓库中以 base64 文本保存
（`assets/icon.png.b64`、`assets/icon-256.png.b64`），运行
`python3 scripts/gen-icons.py` 可生成各尺寸 PNG、`icon.ico`（Windows）、
`icon.icns`（macOS）与托盘图标；构建时也会自动生成 Windows exe 图标。

## 开发

```sh
cargo test -p tinyproxy-core   # 核心逻辑测试
cargo run -p tinyproxy-gui     # 启动界面
```

## 状态

早期骨架：订阅内容解析、sing-box 配置生成、系统代理命令、界面骨架已就绪；
订阅链接拉取、内核自动下载、延迟测速、流量统计、打包发布待做。

## License

MIT

IP geolocation data by [DB-IP](https://db-ip.com) (CC BY 4.0); the
offline country database is downloaded at runtime, not bundled.
