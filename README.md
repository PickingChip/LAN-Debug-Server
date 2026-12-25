# LAN Debug Server

## 简介

LAN Debug Server 是运行在 Linux 上位机上的 J-Link 远程调试服务。把它部署到机器人或实验台的 Linux 设备后，同一局域网内的开发者可以通过浏览器访问调试页面，查看当前连接的 J-Link，完成开发板的无线调试、无线烧录、虚拟串口连接，以及 RTT 日志查看。

当前主分支是 Rust 实现。程序发布为单个二进制 `lan-debug-server`，网页和静态资源已经嵌入程序，目标机器不需要安装 Python，也不需要再配置虚拟环境。J-Link 驱动仍使用 SEGGER 官方安装包。

旧的 Python / Flask 实现保留在 `python` 分支，仅供查阅。

## 功能

- 自动发现上位机上连接的 J-Link
- 为每台 J-Link 启动远程调试服务，调试端口从 `19010` 起分配
- 把 J-Link 虚拟串口桥接到 TCP，端口从 `19110` 起，默认波特率 `115200`
- 在网页上查看 RTT 通道 0 日志，支持清空显示和下载完整记录
- 记住每台 J-Link 上次填写的芯片型号，以及分配过的端口

## 运行依赖

- Linux 上位机，当前发布包支持 `x86_64` 和 `arm64`
- SEGGER J-Link 软件。官方安装后默认位于 `/opt/SEGGER/JLink`
- 系统库：`libusb-1.0`、`libudev1`
- 运行用户需要能访问 J-Link USB 设备和串口，通常加入 `plugdev`、`dialout` 组

## 快速开始

从 [GitHub Releases](https://github.com/PickingChip/LAN-Debug-Server/releases) 下载对应架构的压缩包：

- `x86_64` 机器：`lan-debug-server-x86_64.tar.gz`
- `arm64` 机器，例如树莓派或 ARM 上位机：`lan-debug-server-arm64.tar.gz`

```bash
tar -xzf lan-debug-server-x86_64.tar.gz
cd lan-debug-server-x86_64
bash deploy.sh
```

部署完成后，用浏览器打开：

```text
http://上位机IP:8000
```

## 部署

### 自动部署

Release 压缩包解压后，目录中已经包含：

- `lan-debug-server`：服务程序
- `deploy.sh`：一键部署脚本
- `lan-debug-server.service`：systemd 服务文件
- 对应架构的 J-Link `.deb`

执行：

```bash
bash deploy.sh
```

如果 J-Link 已经安装在其他目录，可以先指定路径：

```bash
bash deploy.sh --jlink-path /your/JLink/dir
```

未指定 `--jlink-path` 时，脚本会询问是否安装 J-Link：

- 选 `y`：安装当前目录下匹配本机架构的 `.deb`
- 选 `n`：输入已安装的 J-Link 目录。目录中必须包含 `JLinkExe`、`JLinkRemoteServerCLExe`、`JLinkRTTLoggerExe`。检查失败会重新询问

脚本还会安装系统依赖、写入 udev 规则、把程序安装到 `/usr/local/bin/lan-debug-server`，并启用 systemd 服务。

如果是在源码仓库中部署：

```bash
bash pack/deploy.sh
```

### 手动运行

已经安装好 J-Link 时，也可以直接运行二进制：

```bash
./lan-debug-server
```

常用参数：

```text
--bind 0.0.0.0:8000
--jlink-path /opt/SEGGER/JLink
--data-dir .
```

未指定 `--jlink-path` 时，程序会依次查找环境变量 `JLINK_PATH`、`/opt/SEGGER/JLink`，以及 `PATH` 中的 `JLinkExe`。  
`--data-dir` 用于存放 `port.json` 和 `log/`，默认是当前工作目录。

### 手动安装为服务

1. 安装对应架构的 J-Link `.deb`
2. 将 `lan-debug-server` 安装到 `/usr/local/bin/`
3. 准备数据目录，创建 `log/`，并放入 `port.json`（内容可以是 `{}`）
4. 参考 `lan-debug-server.service` 或仓库中的 `pack/lan-debug-server.service`，按实际用户和路径修改后启用 systemd

常用命令：

```bash
sudo systemctl status lan-debug-server
sudo journalctl -u lan-debug-server -f
sudo systemctl restart lan-debug-server
sudo systemctl stop lan-debug-server
```

## 使用说明

### 查看设备

打开网页后，点击 **JLink 设备** 卡片上的刷新按钮，列表会显示当前连接的 J-Link 序列号、调试端口和串口端口。点击某一行后，右侧会显示这台设备的连接配置。

![设备列表](./Picture/PixPin_2026-05-05_15-34-19.png)

- **设备型号**：手动输入当前 J-Link 连接的芯片型号，例如 `STM32F103RC`。服务会按序列号记住上次填写的型号
- **launch.json**：Cortex-Debug 使用的 `ipAddress`，可直接复制
- **烧录参数**：无线烧录使用的 `-IP` 参数，可直接复制

### 无线调试

1. 在网页中选择目标 J-Link
2. 复制 `launch.json` 中的地址，例如 `"ipAddress": "192.168.1.10:19011"`
3. 把它填进本地 Cortex-Debug 配置
4. 按原来的方式启动调试

![选择调试地址](./Picture/PixPin_2026-05-05_15-50-40.png)

![写入 launch.json](./Picture/PixPin_2026-05-05_15-51-07.png)

![开始调试](./Picture/PixPin_2026-05-05_15-58-03.png)

### 无线烧录

1. 在网页中选择目标 J-Link
2. 复制烧录参数，例如 `-IP 192.168.1.10:19011`
3. 在本地烧录工具中填入该参数后执行烧录

![复制烧录参数](./Picture/PixPin_2026-05-05_15-46-19.png)

![配置烧录工具](./Picture/PixPin_2026-05-05_15-46-55.png)

![执行烧录](./Picture/PixPin_2026-05-05_15-48-16.png)

### 无线串口

网页会显示对应 J-Link 的串口 TCP 端口。使用 VSCode 串行监视器的 TCP 模式连接该地址即可，默认波特率 `115200`。

![查看串口端口](./Picture/PixPin_2026-05-05_16-00-27.png)

![TCP 连接串口](./Picture/PixPin_2026-05-05_16-04-25.png)

### RTT 日志

1. 选择要查看的 J-Link
2. 确认芯片型号填写正确
3. 点击 **开始 RTT**

网页会持续显示通道 0 的输出。**清空** 只清除页面显示，不会删除后台日志。**下载** 可以获取本次服务启动以来的完整记录 `log/rtt_<序列号>.log`。

![开始 RTT](./Picture/PixPin_2026-05-05_16-06-32.png)

![RTT 输出](./Picture/image-20260505161028613.png)

## 开发

```bash
cargo test
cargo build --release
bash pack/make-release.sh
```

`pack/make-release.sh` 会生成 `dist/lan-debug-server-x86_64.tar.gz` 和 `dist/lan-debug-server-arm64.tar.gz`。交叉编译 `arm64` 需要本机可用的 `zig`。
