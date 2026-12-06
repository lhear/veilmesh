# veilmesh

`veilmesh` 通过 IPv6 QUIC 直连不同主机的虚拟 IP。各节点在 MQTT 房间内自动交换底层 IPv6 地址、UDP 端口、虚拟 IP、ECDSA P-384 公钥和 SNI，且仅在发现对端且地址唯一时添加主机路由。每条普通 TCP 连接使用一条独立的 QUIC 双向流。UDP 和 ICMP 使用同一条 QUIC 连接上的数据报。

## 快速启动两个节点

将对应平台的可执行文件放入工作目录。在 Linux 或 macOS 上，第一台机器可以用一条命令初始化房间并启动：

```sh
sudo ./veilmesh init --address 10.100.0.2/24 --run
```

默认连接 `tls://broker.emqx.io:8883`，随机生成房间名和密钥，并写入当前目录的 `veilmesh.toml`。若使用自建 broker，可加上 `--url 'tls://user:password@broker.example:8883'`。在第一台机器上另开终端，进入相同目录并导出房间文件。

```sh
sudo ./veilmesh export-room room.toml
```

将 `room.toml` 安全传给第二台机器，并为它选择房间网段内的另一个地址。

```sh
sudo ./veilmesh init --join room.toml --address 10.100.0.3/24 --run
```

`--join` 读取房间的信令配置、虚拟网段和 MTU，每台机器各自生成并保存节点身份。两台主机都需要能连上同一 MQTT broker，并具备可达的 IPv6 UDP 路径；默认按系统 IPv6 路由选择公网源地址，主动发起出站 UDP 有助于打通有状态防火墙的返回路径。若网络完全封锁 UDP，则需要先调整网络条件。

在第一台机器上运行 `ping 10.100.0.3` 验证连通性。之后再次启动可直接运行下表命令，也可通过 `-c PATH` 指定配置文件：

| 平台 | 已配置后的启动命令 | 所需权限 |
|---|---|---|
| Linux | `sudo ./veilmesh` | `root`，或具备创建 TUN 与配置路由所需的 `CAP_NET_ADMIN` |
| macOS | `sudo ./veilmesh` | `root`（用于创建 `utun` 和路由） |
| Windows | `.\veilmesh.exe` | 管理员 PowerShell（Windows MSVC 构建已内置 Wintun） |

Windows 首次使用时，请在管理员 PowerShell 中执行对应的 `init` 命令（将 `sudo ./veilmesh` 替换为 `.\veilmesh.exe`）。按 `Ctrl+C` 会清理虚拟网卡和主机路由，Unix 平台也支持 `SIGTERM`。

各项参数的含义、路由规则和身份验证方式见[配置与网络行为说明](CONFIGURATION.md)。

## 图形客户端

Windows 10 / 11 提供 `x64` 和 `arm64` 两种 MSI 安装包及便携 ZIP；Android 提供 `arm64` 和 `x64` 两种 APK。两端均支持导入/导出房间文件与查看节点详情：

- [Windows 使用说明](windows/README.md)
- [Android 使用说明](android/README.md)

## C ABI 与 Android 集成

动态库在 Linux / Android 上为 `libveilmesh.so`，macOS 上为 `libveilmesh.dylib`，Windows 上为 `veilmesh.dll`。C 接口声明与所有权规则见 [veilmesh.h](include/veilmesh.h)。

1. 调用 `veilmesh_start` 传入 UTF-8 格式的 TOML 与持久化的 `private_key`。桌面端可将网卡回调传为 `NULL`。返回非空句柄表示本地网络栈已就绪，MQTT 将在后台连接。
2. Android 宿主需先获取系统 VPN 授权并启动 `VpnService`，再通过 JNI 注册建卡回调。首次回调的路由列表为空，后续回调会传入完整的对端列表。每次应使用新的 `Builder` 创建接口并返回 `detachFd()` 结果；旧文件描述符会在接口切换时由库关闭。回调在工作线程触发，JNI 桥接层需将该线程附加到 JVM。
3. 宿主收到默认网络变更通知后，可调用 `veilmesh_network_changed`。核心会重新检查底层地址并连接信令服务器，已建立的 TCP 连接有机会在新路径上继续传输。
4. 使用 `veilmesh_running` 查询后台工作线程状态。停止时调用一次 `veilmesh_stop`，其返回值与错误缓冲区会报告后台错误。宿主需保证回调与上下文在 `veilmesh_stop` 返回前始终有效。

以下 Kotlin 方法可放入 Android 的 `VpnService` 子类中供 JNI 回调调用。其中 `local` 为不带前缀的本地虚拟 IP，`peers` 为 C 回调传入的换行分隔对端地址列表：

```kotlin
fun establishMesh(local: String, mtu: Int, peers: String): Int {
    val builder = Builder().setSession("veilmesh").setMtu(mtu)
    builder.addAddress(local, if (':' in local) 128 else 32)
    builder.allowFamily(android.system.OsConstants.AF_INET)
    builder.allowFamily(android.system.OsConstants.AF_INET6)
    peers.lineSequence().filter { it.isNotBlank() }.forEach { ip ->
        builder.addRoute(ip, if (':' in ip) 128 else 32)
    }
    return builder.establish()?.detachFd() ?: -1
}
```

## 构建与验证

```sh
cargo build --release --locked
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

从源码构建需要稳定版 Rust、目标平台 C 工具链和 CMake。Linux、Darwin、Windows 与 Android 核心包均支持 `x64` 和 `arm64`：

- **Linux**：包含静态 `musl` CLI 与 `glibc` 动态库。
- **Darwin**：在 Ubuntu 上借助 `clang`、`ld64.lld` 以及经过 SHA-256 校验的 macOS 15.5 SDK 交叉编译，最低支持 macOS 11。
- **Android**：提供供宿主集成的动态库。

详见[核心工作流](.github/workflows/build.yml)。

创建、重新打开或更新拉取请求（PR）时，GitHub Actions 会构建各平台的核心包、Android App 和 Windows 桌面端。要手动测试构建，可在仓库的 Actions 页面选择「Core and release」，点击「Run workflow」并选择分支。两个客户端会复用本次构建的同架构核心库。可在该次工作流的运行页面下载构建产物。

推送 `v1.2.3` 这类版本标签时，GitHub Actions 会执行相同的构建。全部通过后，发布流程会将 8 个核心包、2 个签名 APK、2 个 MSI、2 个桌面 ZIP 以及 `SHA256SUMS` 上传至同一个 GitHub Release。带预发布标识的标签（如 `v1.2.3-rc.1`）会发布为预发布版本。相关配置见[安卓 App 工作流](.github/workflows/android-app.yml)与[Windows 桌面工作流](.github/workflows/windows-app.yml)。

首次正式发布前，需在仓库 Actions Secrets 中配置以下两项：

- `ANDROID_KEYSTORE_BASE64`：现有 `signing.jks` 的 Base64 编码。
- `ANDROID_KEYSTORE_PASSWORD`：别名 `veilmesh` 的 keystore 密码与私钥密码。

发布的两个 APK 共用同一签名身份，以便覆盖安装使用相同密钥签名的旧版本。PR 构建和手动构建使用临时签名。Release 流程使用当前仓库的 `GITHUB_TOKEN`，需具备 `contents: write` 权限。

在支持网络命名空间和 TUN 的 Linux 系统上，安装 `nftables`、Mosquitto 和 Python 3.11 或更高版本后，即可运行以下端到端测试。

测试为两个节点分别设置有状态防火墙，检查它们能否双向转发完整的 IP 数据包，并确认访问未加入组网的地址时，流量仍通过原有网卡发送。测试还会核对 TCP 服务端看到的源地址和端口，验证并发连接、端口拒绝、连接重置和 UDP 回显。默认用例在传输过程中更换对端的底层 IPv6 地址，随后在原 TCP 连接上完成 8 MiB 传输并核对 SHA-256 摘要。测试结束前还会检查节点离线后的路由撤销、信令服务器重启后的恢复以及虚拟网卡的清理。设置 `VM_TEST_LOSS_PCT` 后，测试会通过独立网桥在两个方向分别引入指定比例的随机丢包，每个方向限速 250 Mbit/s 并增加 25 毫秒延迟。此用例另需安装 `ethtool`。

```sh
sudo tests/netns.sh target/release/veilmesh
sudo env VM_TEST_TRANSPORT=tls VM_TEST_A=fd10:100::2/64 VM_TEST_B=fd10:100::3/64 tests/netns.sh target/release/veilmesh
sudo env VM_TEST_TRANSPORT=wss VM_TEST_FFI=target/release/libveilmesh.so tests/netns.sh target/release/veilmesh
sudo env VM_TEST_TRANSPORT=tls VM_TEST_LOSS_PCT=5 tests/netns.sh target/release/veilmesh
```

## 许可证

本项目采用 MIT 许可证；Windows 构建同时附带 Wintun 许可证：

- [MIT](LICENSE)
- [Wintun](licenses/Wintun.txt)
