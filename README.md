# Rust Proxy

面向 Windows x64 的桌面代理客户端，使用 Rust 和 egui 构建界面，由独立的 [Mihomo](https://github.com/MetaCubeX/mihomo) 进程处理网络流量。当前为开发预览版。

[使用与开发手册](docs/guide.md) · [多订阅](docs/guide.md#多订阅) · [分流方案](docs/guide.md#分流方案) · [数据与恢复](docs/guide.md#数据与恢复)

## 功能

- 管理多份 Clash/Mihomo YAML 订阅，切换节点、批量测速及配置自动选择策略。
- 编辑分流规则，通过 JavaScript 处理配置，运行中可校验和热重载。
- 管理 Windows 系统代理、应用代理和用户环境变量，按需启用 TUN。
- 在托盘切换代理状态，查看连接、内核日志和按订阅统计的流量。

## 从源码运行

准备 Windows x64、Rust stable（MSVC 工具链）、Visual Studio C++ Build Tools、Windows SDK 和 PowerShell。安装 Git 后，在 PowerShell 中执行：

```powershell
git clone https://github.com/ctrlkk/rust-proxy.git
cd rust-proxy
.\build.ps1
.\target\release\rust-proxy.exe
```

首次构建会下载并校验固定版本的 Mihomo。保持 `rust-proxy.exe` 和 `mihomo.exe` 在同一目录。首次启动时在「订阅」添加可信的 HTTPS YAML 地址，选择节点并启动内核。默认本机 HTTP/SOCKS5 端口为 `7890`。

TUN 会更改路由和 DNS，可能影响 VPN 或远程连接。按需在「设置 → 系统服务」安装服务并授权。默认关闭窗口会隐藏到托盘；要停止内核并恢复系统代理，请从托盘菜单退出。

## 检查与打包

[Windows CI](https://github.com/ctrlkk/rust-proxy/actions/workflows/ci.yml) 在推送到 `main`、向 `main` 提交 PR 或手动选择 **Run workflow** 时运行。使用 Windows Server 2025、Rust 1.95.0 和 Inno Setup 6.7.3，执行下方完整检查和打包。真实内核测试使用本机回环地址，不需要私人订阅。成功后可从运行详情页的 **Artifacts** 下载便携版、安装包和校验文件，保留 7 天，不自动发布 Release。

```powershell
.\build.ps1 -Check                # 格式、Clippy、测试及构建
.\build.ps1 -Package              # 便携版 ZIP
.\build.ps1 -Package -Installer   # 同时生成 ZIP 和安装包，需 Inno Setup 6.7
.\build.ps1 -Check -Package -Installer  # 与 CI 相同的检查、测试和打包
```

产物和 `SHA256SUMS.txt` 位于 `dist/`。安装版和便携版共用 `%LOCALAPPDATA%\RustProxy`。请勿将订阅、配置备份、日志或签名证书提交到仓库。详见[构建说明](docs/guide.md#开发)和[源码导航](docs/guide.md#源码导航)。

## 许可证与第三方组件

本项目原创代码按 [GNU GPL 第 3 版](LICENSE)（`GPL-3.0-only`）授权，不提供担保。第三方组件保留各自的许可证。

- [Mihomo v1.19.35 源码](https://github.com/MetaCubeX/mihomo/tree/v1.19.35)及其 [GPL 许可证](https://github.com/MetaCubeX/mihomo/blob/v1.19.35/LICENSE)。仓库不包含内核二进制文件，本地打包时会加入。
- 安装器使用 [Inno Setup 6.7.3](https://github.com/jrsoftware/issrc/tree/is-6_7_3) 和上游[简体中文翻译](https://github.com/jrsoftware/issrc/blob/is-6_7_3/Files/Languages/Unofficial/ChineseSimplified.isl)，见 [Inno Setup 许可证](docs/Inno-Setup-LICENSE.txt)。
- Rust 依赖版本记录在 `Cargo.lock`。对外分发二进制文件前，请核对依赖许可、版权声明和对应源码的提供方式。
