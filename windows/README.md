# Veilmesh Windows 桌面端

适用于 Windows 10 与 Windows 11 的 `x64` 和 `arm64` 设备。请按设备架构下载对应安装包。MSI 会将应用安装到 Program Files 目录并创建开始菜单快捷方式。安装完成后，点击「完成」即可打开应用，取消勾选「启动 Veilmesh」可稍后再打开。使用便携版时，解压完整发布包后双击 `Veilmesh.Desktop.exe` 即可。网络核心与 Wintun 驱动已随包内置。

首次启动会自动生成房间、持久化的节点身份以及默认虚拟地址 `10.100.0.3/24`。在「网络配置」中可导入 Android 或其他桌面端导出的房间文件，也可导出当前房间配置。为同房间内的各设备配置互不冲突的虚拟地址，保存后点击「连接网络」，首次连接时，Windows 会请求一次管理员授权，随后自动安装按需启动的 Veilmesh 系统服务，并允许当前账户启动服务。以后连接或登录时自动恢复连接均无需再次授权。连接后可在「网络节点」中查看底层 IPv6 端点、公钥、SNI 与主机路由状态。

Veilmesh 虚拟网卡只承载通往组网节点的流量。Windows 可能将该网卡标为「无 Internet 访问」，普通上网流量仍走原来的 Wi-Fi 或以太网。

窗口最小化后会缩入通知区域，双击托盘图标或再次运行程序可唤回窗口。处于连接状态时关闭主窗口或从托盘退出会弹出确认提示：选择「否」保留当前连接，选择「是」则断开连接、停止系统服务并退出。桌面进程意外退出时，服务也会在控制连接关闭后停止。

「网络配置」中的「开机自启动」默认关闭。启用后，登录 Windows 时程序会自动启动到通知区域：

- 若上次处于已连接状态，登录时会自动恢复连接（即便此前确认退出或重启电脑，也会记住开启状态）；
- 若上次已手动点击「断开连接」，下次登录仅启动托盘而不自动重连；
- 首次使用时，默认按断开状态处理。

安装或升级 MSI 时，安装程序会关闭桌面端并停止运行中的服务。卸载 MSI 会移除系统服务，并清理当前用户的安装版自启动快捷方式，但会保留当前用户的加密配置。

本地配置通过 Windows DPAPI 按当前用户加密，保存在 `%LOCALAPPDATA%\Veilmesh\profile.dat`。房间文件用于分享 MQTT 连接信息、房间密钥以及自定义网段和 MTU。导入房间时沿用本机节点身份，并优先保留本机虚拟 IP。如果当前 IP 位于其他网段，桌面端会建议一个新地址，请确认该地址在房间内可用后再保存。

## 从源码构建

在 x64 版 Windows 上安装 Rust 的 MSVC 工具链和 Visual Studio C++ 构建工具后，打开 PowerShell，进入项目根目录。运行以下命令即可使用系统自带的 .NET Framework C# 编译器构建 x64 客户端。生成的文件位于 `dist\windows-desktop\`。

```powershell
.\windows\build.ps1
```

构建 ARM64 客户端还需要 .NET 10 SDK、Visual Studio 的 ARM64 C++ 构建工具和 `clang-cl` 编译器。首次构建前，先为 Rust 安装 Windows ARM64 目标平台的标准库，再运行构建脚本。

```powershell
rustup target add aarch64-pc-windows-msvc
.\windows\build.ps1 -Architecture arm64
```

生成的文件位于 `dist\windows-desktop-arm64\`，其中已包含运行客户端所需的 .NET 运行时。

如需打包 MSI 安装程序，请先安装 WiX `5.0.2` 及同版本的 UI 和 Util 扩展：

```powershell
dotnet tool install --global wix --version 5.0.2
wix extension add -g WixToolset.UI.wixext/5.0.2
wix extension add -g WixToolset.Util.wixext/5.0.2
.\windows\build-msi.ps1
# 如已构建 arm64 客户端，可执行：
.\windows\build-msi.ps1 -Architecture arm64
```
