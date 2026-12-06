using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Markup;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Threading;
using Forms = System.Windows.Forms;

#if NET
[assembly: System.Runtime.Versioning.SupportedOSPlatform("windows10.0")]
#endif
[assembly: AssemblyTitle("Veilmesh")]
[assembly: AssemblyProduct("Veilmesh Desktop")]
[assembly: AssemblyVersion("0.1.3.0")]
[assembly: AssemblyInformationalVersion("0.1.3")]
[assembly: DefaultDllImportSearchPaths(DllImportSearchPath.AssemblyDirectory | DllImportSearchPath.System32)]

namespace Veilmesh.Desktop
{
    internal static class Program
    {
#if NET
        internal static readonly string ExePath = Environment.ProcessPath;
#else
        internal static readonly string ExePath = typeof(Program).Assembly.Location;
#endif

        [STAThread]
        static int Main(string[] args)
        {
            bool background = args.Length == 1 && args[0] == "--startup";
            try {
                if (!background && args.Length != 0) {
                    if (args.Length == 1 && args[0] == "--service") {
                        using (var service = new MeshService()) System.ServiceProcess.ServiceBase.Run(service);
                        return 0;
                    }
                    if (args.Length == 2 && args[0] == "--install-service") {
                        ServiceSetup.Install(new System.Security.Principal.SecurityIdentifier(args[1]));
                        return 0;
                    }
                    return 2;
                }
                bool first;
                using (var instance = new Mutex(true, @"Local\Veilmesh.Desktop", out first))
                using (var activate = new EventWaitHandle(false, EventResetMode.AutoReset, @"Local\Veilmesh.Show")) {
                    if (!first) { if (!background) activate.Set(); return 0; }
                    var app = new Application();
                    Window window;
                    using (var xaml = Assembly.GetExecutingAssembly().GetManifestResourceStream("MainWindow.xaml"))
                        window = (Window)XamlReader.Load(xaml);
                    using (var desktop = new DesktopWindow(window, Profiles.Load())) {
                        var wake = ThreadPool.RegisterWaitForSingleObject(activate, delegate {
                            window.Dispatcher.BeginInvoke(new Action(desktop.Restore));
                        }, null, Timeout.Infinite, false);
                        try {
                            if (!background) return app.Run(window);
                            app.MainWindow = window;
                            desktop.ShowTray();
                            if (LoginStartup.ConnectionWasOn)
                                app.Startup += async delegate { await desktop.SetConnected(true, remember: false); };
                            return app.Run();
                        }
                        finally { wake.Unregister(null); }
                    }
                }
            } catch (Exception e) {
                if (args.Length == 0)
                    MessageBox.Show(e.GetBaseException().Message, "Veilmesh 启动失败", MessageBoxButton.OK, MessageBoxImage.Error);
                var native = e as Win32Exception;
                return native == null ? 1 : native.NativeErrorCode;
            }
        }
    }

    internal sealed partial class DesktopWindow : IDisposable
    {
        private readonly Window window;
        private Profile profile;
        private Session session;
        private Snapshot snapshot;
        private string busy, peerSignature;
        private bool polling, exiting;
        private readonly DispatcherTimer pollTimer = new DispatcherTimer();
        private readonly DispatcherTimer noticeTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(3) };
        private readonly Forms.NotifyIcon tray;
        private string page = "Home";
        private readonly string[] pages = { "Home", "Peers", "Settings" };

        internal DesktopWindow(Window window, Profile saved)
        {
            this.window = window;
            profile = saved;
            var version = typeof(Program).Assembly.GetCustomAttribute<AssemblyInformationalVersionAttribute>();
            Text("AppVersion", "版本 " + version.InformationalVersion);
            noticeTimer.Tick += delegate { Notice(""); };
            BuildEditor();
            LoadFields(profile);
            foreach (var name in pages) {
                string dest = name;
                Click("Nav" + name, () => Navigate(dest));
            }
            Click("SeePeers", () => Navigate("Peers"));
            Click("Connect", async () => await SetConnected(session == null, remember: true));
            Click("CopyLocal", () => Copy(LocalInfo()));
            Click("Save", Save);
            Click("Import", Import);
            Click("Export", Export);
            var startup = Find<CheckBox>("LoginStartupOption");
            try { startup.IsChecked = LoginStartup.Enabled(); }
            catch (Exception e) { startup.ToolTip = e.Message; }
            bool settingLogin = false;
            RoutedEventHandler loginChanged = delegate {
                if (settingLogin) return;
                settingLogin = true;
                bool requested = startup.IsChecked == true;
                try {
                    LoginStartup.Set(requested);
                    startup.IsChecked = LoginStartup.Enabled();
                    Notice(requested ? "已设置登录后启动到通知区域。" : "已关闭开机自启动。", transient: true);
                } catch (Exception e) {
                    startup.IsChecked = !requested;
                    Notice("自启动设置失败 · " + e.Message);
                } finally { settingLogin = false; }
            };
            startup.Checked += loginChanged;
            startup.Unchecked += loginChanged;
            window.Closing += Closing;
            tray = new Forms.NotifyIcon { Icon = System.Drawing.Icon.ExtractAssociatedIcon(Program.ExePath),
                Text = "Veilmesh", Visible = false, ContextMenuStrip = new Forms.ContextMenuStrip() };
            tray.DoubleClick += delegate { Restore(); };
            tray.ContextMenuStrip.Items.Add("打开 Veilmesh", null, delegate { Restore(); });
            tray.ContextMenuStrip.Items.Add("退出", null, delegate { Restore(); window.Close(); });
            window.StateChanged += delegate {
                if (window.WindowState == WindowState.Minimized) {
                    tray.Visible = true;
                    window.Hide();
                }
                SetInterval();
            };
            pollTimer.Tick += async delegate { await Poll(); };
            SetInterval();
            Navigate("Home");
        }

        private T Find<T>(string name) where T : FrameworkElement { return (T)window.FindName(name); }
        private Brush Brush(string name) { return (Brush)window.Resources[name]; }
        private void Text(string name, string value) { Find<TextBlock>(name).Text = value; }
        private void Click(string name, Action action) { Find<Button>(name).Click += delegate { action(); }; }
        private static Visibility Visible(bool yes) { return yes ? Visibility.Visible : Visibility.Collapsed; }
        private void Notice(string message, bool transient = false)
        {
            noticeTimer.Stop();
            Text("NoticeText", message);
            Find<Border>("Notice").Visibility = Visible(!String.IsNullOrEmpty(message));
            if (transient) noticeTimer.Start();
        }
        private void Copy(string value)
        {
            try { Clipboard.SetText(value); Notice("已复制到剪贴板。"); }
            catch (COMException) { Notice("剪贴板正被占用，请重试。"); }
        }
        internal void ShowTray() { tray.Visible = true; }
        internal void Restore()
        {
            window.Show();
            if (window.WindowState == WindowState.Minimized) window.WindowState = WindowState.Normal;
            tray.Visible = false;
            window.Activate();
        }

        private bool ConfirmDiscard()
        {
            return !Changed() || MessageBox.Show(window, "放弃尚未保存的配置修改？", "Veilmesh",
                MessageBoxButton.YesNo, MessageBoxImage.Question, MessageBoxResult.No) == MessageBoxResult.Yes;
        }

        private void Navigate(string dest)
        {
            if (dest != page && page == "Settings") {
                if (!ConfirmDiscard()) return;
                LoadFields(profile);
            }
            page = dest;
            Notice("");
            foreach (string name in pages) {
                bool selected = name == page;
                var view = Find<FrameworkElement>(name + "Page");
                view.Visibility = Visible(selected);
                var nav = Find<Button>("Nav" + name);
                nav.Background = selected ? Brush("Mint") : Brushes.Transparent;
                if (selected && window.IsLoaded && SystemParameters.ClientAreaAnimation)
                    view.BeginAnimation(UIElement.OpacityProperty, new DoubleAnimation(.85, 1, TimeSpan.FromMilliseconds(130)) { FillBehavior = FillBehavior.Stop });
            }
            Text("PageTitle", page == "Home" ? "网络概览" : page == "Peers" ? "网络节点" : "网络配置");
            Refresh();
        }

        private void SetInterval() { pollTimer.Interval = TimeSpan.FromSeconds(window.WindowState == WindowState.Minimized ? 8 : 2); }
        internal async Task SetConnected(bool start, bool remember)
        {
            if (busy != null || exiting || start == (session != null)) return;
            Notice("");
            busy = start ? "正在启动" : "正在断开";
            Refresh();
            try {
                if (start) {
                    string toml = Native.Toml(profile);
                    session = await Task.Run(() => Session.Open(toml));
                    pollTimer.Start();
                }
                // Remember a successful start or an explicit disconnect, even if teardown fails.
                if (remember) {
                    try { LoginStartup.ConnectionWasOn = start; }
                    catch (Exception e) { Notice("无法保存连接开关状态 · " + e.Message); }
                }
                if (!start) await Stop();
            } catch (Win32Exception e) {
                Notice(e.NativeErrorCode == 1223 ? "已取消管理员授权，可以再次连接。" : e.Message);
            } catch (Exception e) { Notice("连接操作失败 · " + e.Message); }
            finally { busy = null; Refresh(); }
            if (session != null) await Poll();
        }

        private async Task Stop()
        {
            pollTimer.Stop();
            // All pipe operations are serial, including a stop during a pending status reply.
            while (polling) await Task.Delay(30);
            var owned = session;
            session = null;
            snapshot = null;
            if (owned != null) await Task.Run(() => owned.Stop());
        }

        private async Task Poll()
        {
            if (session == null || polling || busy != null || exiting) return;
            polling = true;
            try { snapshot = await Task.Run(() => session.Status()); }
            catch (Exception e) {
                pollTimer.Stop();
                session.Dispose();
                session = null;
                snapshot = null;
                Notice("连接已结束 · " + e.Message);
            } finally { polling = false; Refresh(); }
        }

        private async void Closing(object sender, CancelEventArgs e)
        {
            if (exiting) { if (session != null || busy != null) e.Cancel = true; return; }
            if (busy != null) { e.Cancel = true; Restore(); Notice("正在处理连接，请稍候。"); return; }
            if (!ConfirmDiscard()) { e.Cancel = true; return; }
            if (session == null) return;
            e.Cancel = true;
            var answer = MessageBox.Show(window, "退出 Veilmesh 会断开当前连接。确定退出？", "断开并退出",
                MessageBoxButton.YesNo, MessageBoxImage.Question, MessageBoxResult.No);
            if (answer != MessageBoxResult.Yes) return;
            exiting = true;
            busy = "正在断开";
            Refresh();
            await Task.Yield();
            try { await Stop(); }
            catch (Exception ex) { MessageBox.Show(window, ex.Message, "断开连接"); }
            finally { busy = null; window.Close(); }
        }

        private string LocalInfo()
        {
            string ip = profile.@interface.address;
            if (snapshot == null) return "虚拟地址   " + ip;
            return "虚拟地址   " + ip + "\nIPv6 端点   " + (snapshot.endpoint ?? "等待可用 IPv6")
                + "\nSNI   " + snapshot.sni + "\nECDSA P-384 公钥   " + snapshot.key;
        }

        private void Refresh()
        {
            bool running = session != null;
            string state = busy ?? (!running ? "已断开" : snapshot == null || !snapshot.signal ?
                "连接信令中" : snapshot.endpoint == null ? "等待 IPv6" : "已连接");
            Text("RailStatus", state);
            Find<System.Windows.Shapes.Ellipse>("RailDot").Fill = !running ? Brushes.Gray :
                state == "已连接" ? Brush("Accent") : Brushes.DarkGoldenrod;
            string ip = profile.@interface.address.Split('/')[0];
            var hero = Find<TextBlock>("HeroIp");
            hero.FontSize = ip.Length > 20 ? 23 : 37;
            hero.Text = ip;
            Text("Room", profile.signal.room);
            Uri broker;
            Text("Broker", Uri.TryCreate(profile.signal.url, UriKind.Absolute, out broker) ? broker.Host : "MQTT");
            var connect = Find<Button>("Connect");
            connect.Content = busy ?? (running ? "断开连接" : "连接网络");
            connect.IsEnabled = busy == null && !exiting;
            var peers = snapshot == null || snapshot.peers == null ? new Peer[0] : snapshot.peers;
            Text("PeerTotal", peers.Length + " 个对端");
            string hint = "连接后可查看同一房间的节点。";
            if (running) {
                if (snapshot == null || !snapshot.signal) hint = "正在连接信令服务器。";
                else if (snapshot.endpoint == null) hint = "正在等待本机可用的 IPv6 地址。";
                else hint = "访问对端虚拟地址时会按需建立 QUIC 连接。";
            }
            Text("PeerHint", hint);
            Text("LocalDetail", LocalInfo());
            Text("PeersHeading", "房间对端 · " + peers.Length);
            if (page == "Peers") {
                string signature = state + Json.Serialize(peers);
                if (peerSignature != signature) {
                    peerSignature = signature;
                    RenderPeers(peers, running);
                }
            }
            RefreshEditor();
        }

        private void RenderPeers(Peer[] peers, bool running)
        {
            var rows = Find<StackPanel>("PeerRows");
            rows.Children.Clear();
            if (peers.Length == 0) {
                var empty = new TextBlock { Text = running ? "尚未发现对端。请确认两台设备已加入同一房间，并使用各自的虚拟地址。" : "网络已断开。连接后，房间里的对端会出现在这里。", TextWrapping = TextWrapping.Wrap };
                rows.Children.Add(new Border { Style = (Style)window.Resources["Card"], Child = empty });
            }
            foreach (var peer in peers) {
                var stack = new StackPanel();
                string route = peer.route == "ready" ? "主机路由已建立" : peer.route == "conflict" ? "虚拟地址冲突" : "等待安装路由";
                stack.Children.Add(new TextBlock { Text = peer.address + "   ·   " + route, FontSize = 16, FontWeight = FontWeights.SemiBold });
                string details = "IPv6 端点   " + peer.endpoint + "\nSNI   " + peer.sni + "\nECDSA P-384 公钥   " + peer.key;
                stack.Children.Add(new TextBlock { Text = details, TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0,6,0,8) });
                var copy = new Button { Content = "复制地址", HorizontalAlignment = HorizontalAlignment.Left };
                string address = peer.address;
                copy.Click += delegate { Copy(address); };
                stack.Children.Add(copy);
                rows.Children.Add(new Border { Style = (Style)window.Resources["Card"], Margin = new Thickness(0,0,0,8), Child = stack });
            }
        }

        public void Dispose()
        {
            noticeTimer.Stop();
            pollTimer.Stop();
            if (session != null) session.Dispose();
            tray.Visible = false;
            tray.ContextMenuStrip.Dispose();
            if (tray.Icon != null) tray.Icon.Dispose();
            tray.Dispose();
        }
    }
}
