# Veilmesh Android

中文 Android 客户端复用与核心相同的 Rust 实现（MQTT、ECDSA P-384、QUIC 双向流、QUIC DATAGRAM 与 `tun-rs`）。提供 `veilmesh-android-arm64.apk`（`arm64-v8a`）和 `veilmesh-android-x64.apk`（`x86_64`），最低支持 Android 7.0（API 24）。

## 使用

首次打开会自动创建房间、房间密钥与本机节点身份，默认通过 TLS 连接公共 MQTT broker。点击「连接网络」并在系统弹窗中授权建立 VPN；显示「已加入网络」表示已订阅房间，在「节点」页可查看已发现对端、SNI 与主机路由状态。点击本机或任一对端可查看虚拟地址、底层 IPv6 端点、SNI 与 ECDSA P-384 公钥，详情页支持一键复制虚拟地址以及长按选择字段内容。

在「配置」中选择「导出房间」，可生成兼容桌面 CLI 的 TOML 文件。导出文件包含 MQTT 连接信息与共享房间密钥，本机私钥字段为空。其他设备导入后需分配不同的虚拟地址，保存后再连接。桌面端也可直接使用该文件加入房间：

```sh
sudo ./veilmesh init --join veilmesh-room.toml --address 10.100.0.3/24 --run
```

手机端可通过系统文件选择器导入桌面端 TOML，并在表单中确认后保存：

- 若导入的 TOML 包含显式私钥，将使用该私钥作为节点身份；
- 若私钥为空，则保留并复用手机自身的节点身份。

本地配置在应用私有存储中通过 Android Keystore 的 AES-GCM 密钥加密保存。请注意，导出文件中包含房间密钥与 URL 凭据，任何拿到该文件的人均可读取这些信息。

连接期间退回桌面后，前台服务会在后台维持运行。VPN 会跟随系统默认网络，系统和应用可以直接通过指定的 Wi-Fi 或蜂窝网络发起连接。应用会监听默认网络及地址变化，合并短时间内重复的通知后，用新网络重新连接对端，并尝试恢复正在传输的 TCP 流；如需手动断开，可在概览页或前台服务通知栏操作。虚拟网卡仅接收已发现对端的 `/32` 或 `/128` 主机路由，其余 IPv4 与 IPv6 流量仍由原有网络处理。手机与目标节点之间需要具备可达的 IPv6 UDP 路径。

## 构建与签名

在 Linux `x86_64` 环境下准备 JDK 17、稳定版 Rust、Android SDK Platform 35、Build Tools 35.0.0、NDK（已验证 `r27d`）、Python 3 与 OpenSSL。配置好 `ANDROID_HOME` 和 `ANDROID_NDK_HOME` 后，在项目根目录执行：

```sh
rustup target add aarch64-linux-android x86_64-linux-android
./android/build.sh
VEILMESH_ARCH=x64 ./android/build.sh
adb install -r dist/veilmesh-android-arm64.apk
```

构建脚本会编译 Rust、JNI C 与原生 Java 代码并校验签名，生成的安装包兼容 16 KiB 内存页。首次构建会在本地生成 APK 签名密钥（默认路径为 `~/.local/share/veilmesh-android/`）；后续覆盖安装需沿用同一签名密钥。可通过 `VEILMESH_SIGNING_DIR` 指定存放 `signing.jks` 与 `password` 的目录（密钥别名为 `veilmesh`）；若 SDK 目录结构非默认，可使用 `ANDROID_BUILD_TOOLS` 与 `ANDROID_PLATFORM_JAR` 显式指定。
