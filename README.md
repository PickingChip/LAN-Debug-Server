### 简介

该项目是运行在 Linux 环境下的 J-Link 远程调试服务。它部署在机器人或实验台上位机，通过 systemd 拉起。开发者在同一局域网用浏览器访问 `http://服务器IP:8000`，即可查看已连接的 J-Link，复制无线调试 / 烧录参数，并通过 TCP 使用 J-Link 虚拟串口和网页 RTT 日志（通道 0）。

当前实现是单个 Rust 二进制 `lan-debug-server`，页面和静态资源已嵌入程序。J-Link 驱动仍需单独安装 SEGGER 官方包。

发布包按架构分开：`lan-debug-server-x86_64.tar.gz` 与 `lan-debug-server-arm64.tar.gz`。解压后即可部署，不必克隆整个仓库。

### 运行依赖

- SEGGER J-Link 软件，默认路径 `/opt/SEGGER/JLink`
- `libusb-1.0`、`libudev1`
- 运行用户需要能访问 J-Link USB 设备和串口（`plugdev`、`dialout`）

### 本地运行

```bash
cargo build --release
./target/release/lan-debug-server
```

常用参数：

```text
--bind 0.0.0.0:8000
--jlink-path /opt/SEGGER/JLink
--data-dir .
```

未指定 `--jlink-path` 时，依次查找环境变量 `JLINK_PATH`、`/opt/SEGGER/JLink`，以及 `PATH` 中的 `JLinkExe`。数据目录默认是当前工作目录，继续使用 `port.json` 和 `log/`。

### 部署

#### 自动

从 GitHub Release 下载对应架构的压缩包后：

```bash
tar -xzf lan-debug-server-arm64.tar.gz   # 或 x86_64
cd lan-debug-server-arm64
bash deploy.sh
bash deploy.sh --jlink-path /your/JLink/dir
```

如果是在源码仓库里部署：

```bash
bash pack/deploy.sh
```

未指定 `--jlink-path` 时，脚本会询问是否安装 J-Link。选 `y` 会安装 `pack/` 下当前架构的 `.deb`；选 `n` 则要求输入已安装目录，并检查其中是否包含 `JLinkExe`、`JLinkRemoteServerCLExe`、`JLinkRTTLoggerExe`。检查失败会重新询问。确认后的路径会写入 systemd。

脚本还会写入 udev 规则、安装 `/usr/local/bin/lan-debug-server`，并启用服务。部署不再依赖 `Cargo.toml`。

#### 手动

1. 安装对应架构的 J-Link `.deb`。
2. 将 `lan-debug-server` 安装到 `/usr/local/bin/`。
3. 准备数据目录，放入 `port.json`（可为 `{}`）并创建 `log/`。
4. 参考 `pack/lan-debug-server.service` 安装 systemd 单元，按实际用户和路径修改后启用。

### 使用说明

#### 概述

点击 J-Link 设备卡片上的刷新按钮显示当前连接的设备。在下方列表中选择一台后，右侧连接配置卡片会显示对应信息。

- 设备型号：手动输入芯片型号，默认记忆该 J-Link 上次填写的型号。
- launch.json：用于 Cortex-Debug 的 `ipAddress`，直接复制使用。
- 烧录参数：用于无线烧录的 `-IP` 参数，直接复制使用。

#### 无线烧录 / 无线调试

复制页面上的地址，填入原有 J-Link 无线烧录或 Cortex-Debug 配置即可。服务会为每台 J-Link 拉起 `JLinkRemoteServerCLExe`，调试端口从 `19010` 起分配。

#### 无线串口

页面会显示对应 J-Link 的串口 TCP 端口（从 `19110` 起）。使用 VSCode 串行监视器的 TCP 模式连接即可，默认波特率 115200。

#### RTT 记录

选择 J-Link，确认设备型号正确后点击开始 RTT，即可在网页查看通道 0 输出。清空只清除页面缓冲，下载可获取本次服务启动以来的 `log/rtt_<sn>.log`。

### 开发

```bash
cargo test
cargo build --release
bash pack/make-release.sh
```
