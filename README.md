# Rust Proxy

面向 Windows x64 的桌面代理客户端，使用 Rust 和 egui 构建界面，由独立的 [Mihomo](https://github.com/MetaCubeX/mihomo) 进程处理网络流量。当前为开发预览版。

[使用与开发手册](docs/guide.md) · [多订阅](docs/guide.md#多订阅) · [分流方案](docs/guide.md#分流方案) · [数据与恢复](docs/guide.md#数据与恢复)

## 功能

- 管理多份 Clash/Mihomo YAML 订阅，切换节点、批量测速及配置自动选择策略。
- 编辑分流规则，通过 JavaScript 处理配置，运行中可校验和热重载。
- 管理 Windows 系统代理、应用代理和用户环境变量，按需启用 TUN。
- 在托盘切换代理状态，查看连接、内核日志和按订阅统计的流量。
- 在「设置 → 启动」开启「开机自启动」后，Windows 登录当前账户时会通过计划任务无延迟触发启动。客户端初始化期间使用高优先级，随后恢复普通优先级。
- 在「流量统计」先选择全部流量或某个订阅，再按全部、直连或代理筛选出站流量。筛选同时应用于概览、软件排行和全部域名。直连计入连接建立时的主订阅，代理按实际出口节点归属。
- 「软件排行」按今日、本月或累计查看各进程的下载和上传。勾选「记录域名用量」后，点击进程名查看该软件的主域名排行，或切换至「全部域名」查看跨软件汇总。域名记录默认关闭，支持保留 30、90、365 天或永久保留。明细按 Mihomo 活动连接约每秒采样一次，短连接和断开前的流量可能漏计。
- 内置 SQLite，流量统计保存在 `%LOCALAPPDATA%\RustProxy\traffic.db`。首次初始化自动导入 `traffic.json`，保留原文件作为备份。清除域名历史或设置有限保留期时，也会清除旧备份里的域名。

## 从源码运行

准备 Windows x64、Rust stable（MSVC 工具链）、Visual Studio C++ Build Tools、Windows SDK 和 PowerShell。安装 Git 后，在 PowerShell 中执行：

```powershell
git clone https://github.com/ctrlkk/rust-proxy.git
cd rust-proxy
.\build.ps1
.\target\release\rust-proxy.exe
```

首次构建会下载并校验固定版本的 Mihomo。保持 `rust-proxy.exe` 和 `mihomo.exe` 在同一目录。首次启动时在「订阅」添加可信的 HTTPS YAML 地址，选择节点并启动内核。默认本机 HTTP/SOCKS5 端口为 `7890`。

升级时默认沿用之前的安装位置。全新安装默认面向所有用户，安装到 `%ProgramFiles%\RustProxy`，可选择其他受保护的本地目录。所有用户安装时客户端与服务共用 `rust-proxy.exe`；仅为当前用户安装时，服务使用受保护的独立副本。安装器会同步更新已有服务。

普通代理始终在本地运行，无需安装服务。普通账户使用 TUN 前，在「设置 → 系统服务」安装服务并授权。服务仅在使用 TUN 时启动，关闭 TUN、停止内核或退出客户端时停止。TUN 会更改路由和 DNS，可能影响 VPN 或远程连接。关闭窗口后托盘、内核和流量统计继续运行；要完全退出并恢复系统代理，请从托盘菜单退出。

## 检查与打包

日常推送和 PR 不触发 CI。需要云端打包时，在 [Windows CI](https://github.com/ctrlkk/rust-proxy/actions/workflows/ci.yml) 选择 **Run workflow**。成功后从运行详情页的 **Artifacts** 下载便携版、安装包和校验文件，保留 7 天。手动运行不会发布 Release。

Windows CI 按系统镜像、Rust 工具链和依赖配置缓存编译结果。只修改客户端版本号可复用同一个缓存；依赖变化时会尝试恢复同一工具链的最近缓存，由 Cargo 检查并重编受影响的部分。更新依赖后，可在 `main` 上手动运行一次，为后续版本标签预热缓存。

发布时先提交并推送版本变更，确保 `Cargo.toml` 和 `Cargo.lock` 已同步。以下示例适用于 `version = "0.1.0"`：

```powershell
git tag v0.1.0
git push origin v0.1.0
```

只有推送 `v主.次.修订` 格式的数字标签时才走发布流程。流水线核对版本，完成测试、打包和 SHA256 校验后，自动创建 [GitHub Release](https://github.com/ctrlkk/rust-proxy/releases)，附带更新说明和三个文件。

本地检查与打包：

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
