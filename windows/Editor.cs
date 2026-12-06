using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Reflection;
using System.Windows;
using System.Windows.Automation;
using System.Windows.Controls;
using System.Windows.Media;
using Microsoft.Win32;

namespace Veilmesh.Desktop
{
    internal sealed partial class DesktopWindow
    {
        private sealed class Field
        {
            internal bool Signal, Optional, Advanced;
            internal string Label;
            internal PropertyInfo Property;
            internal TextBox Input;
            internal PasswordBox Secret;
            internal Button Reveal;

            internal object Section(Profile model) { return Signal ? (object)model.signal : model.@interface; }
            internal string Saved(Profile model) { return Convert.ToString(Property.GetValue(Section(model), null), CultureInfo.InvariantCulture); }
            internal string Raw { get { return Secret != null && Input.Visibility == Visibility.Collapsed ? Secret.Password : Input.Text; } }
            internal string Normal(string raw) {
                int n;
                if (Property.PropertyType == typeof(int) && Int32.TryParse(raw, NumberStyles.None, CultureInfo.InvariantCulture, out n))
                    return n.ToString(CultureInfo.InvariantCulture);
                return raw;
            }
        }

        private readonly List<Field> fields = new List<Field>();
        private bool loading;
        private string editorCaPem;
        private void BuildEditor()
        {
            FieldRow("房间名称", true, "room");
            FieldRow("房间密钥", true, "room_key", secret: true);
            FieldRow("MQTT 地址", true, "url", secret: true);
            FieldRow("虚拟地址 / 前缀", false, "address");
            FieldRow("SNI", false, "sni");
            FieldRow("MTU", false, "mtu", advanced: true);
            FieldRow("MQTT 保活（秒）", true, "keep_alive_secs", advanced: true);
            FieldRow("QUIC 保活（秒）", false, "keepalive_secs", advanced: true);
            FieldRow("空闲释放（秒）", false, "linger_secs", advanced: true);
            FieldRow("UDP 端口（0 自动）", false, "listen_port", advanced: true);
            FieldRow("通告 IPv6", false, "advertise_ipv6", optional: true, advanced: true);
            FieldRow("信令 CA 文件", true, "ca_file", optional: true, advanced: true);
            FieldRow("ECDSA P-384 私钥", false, "private_key", secret: true, advanced: true);
        }
        private void FieldRow(string label, bool signal, string key, bool secret = false, bool optional = false, bool advanced = false)
        {
            var group = Find<StackPanel>(advanced ? "AdvancedFields" : "BasicFields");
            var row = new Grid { Margin = new Thickness(0,12,0,0) };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(136) });
            row.ColumnDefinitions.Add(new ColumnDefinition());
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            var caption = new TextBlock { Text = label, VerticalAlignment = VerticalAlignment.Center };
            row.Children.Add(caption);
            var input = new TextBox();
            Grid.SetColumn(input, 1);
            row.Children.Add(input);
            var field = new Field { Label = label, Signal = signal, Optional = optional, Advanced = advanced,
                Property = (signal ? typeof(Signal) : typeof(Interface)).GetProperty(key), Input = input };
            AutomationProperties.SetName(input, label);
            input.TextChanged += delegate { if (!loading) RefreshEditor(); };
            if (secret) {
                var masked = new PasswordBox();
                AutomationProperties.SetName(masked, label);
                Grid.SetColumn(masked, 1);
                row.Children.Add(masked);
                field.Secret = masked;
                input.Visibility = Visibility.Collapsed;
                masked.PasswordChanged += delegate { if (!loading) RefreshEditor(); };
                field.Reveal = new Button { Content = "显示", Margin = new Thickness(6,0,0,0) };
                AutomationProperties.SetName(field.Reveal, "显示" + label);
                Grid.SetColumn(field.Reveal, 2);
                row.Children.Add(field.Reveal);
                field.Reveal.Click += delegate {
                    bool reveal = input.Visibility == Visibility.Collapsed;
                    loading = true;
                    try {
                        if (reveal) input.Text = masked.Password;
                        else masked.Password = input.Text;
                        input.Visibility = Visible(reveal);
                        masked.Visibility = Visible(!reveal);
                        field.Reveal.Content = reveal ? "隐藏" : "显示";
                        AutomationProperties.SetName(field.Reveal, field.Reveal.Content.ToString() + label);
                        if (!reveal) input.Clear();
                    } finally { loading = false; }
                    RefreshEditor();
                };
            } else if (key == "ca_file") {
                var browse = new Button { Content = "浏览", Margin = new Thickness(6,0,0,0) };
                Grid.SetColumn(browse, 2);
                row.Children.Add(browse);
                browse.Click += delegate {
                    var dialog = new OpenFileDialog { Filter = "证书文件|*.pem;*.crt;*.cer|所有文件|*.*" };
                    if (dialog.ShowDialog(window) == true) input.Text = dialog.FileName;
                };
            }
            fields.Add(field);
            group.Children.Add(row);
        }

        private void LoadFields(Profile source)
        {
            loading = true;
            try {
                editorCaPem = source.signal.ca_pem;
                foreach (var field in fields) {
                    string text = field.Saved(source);
                    if (field.Secret == null) field.Input.Text = text;
                    else {
                        field.Input.Clear();
                        field.Secret.Password = text;
                        field.Secret.Visibility = Visibility.Visible;
                        field.Input.Visibility = Visibility.Collapsed;
                        field.Reveal.Content = "显示";
                        AutomationProperties.SetName(field.Reveal, "显示" + field.Label);
                    }
                }
            } finally { loading = false; }
            RefreshEditor();
        }

        private bool Changed()
        {
            if (editorCaPem != profile.signal.ca_pem) return true;
            foreach (var field in fields)
                if (field.Normal(field.Raw) != field.Saved(profile)) return true;
            return false;
        }

        private void RefreshEditor()
        {
            bool editable = session == null && busy == null;
            bool dirty = Changed();
            Find<StackPanel>("BasicFields").IsEnabled = editable;
            Find<StackPanel>("AdvancedFields").IsEnabled = editable;
            Find<Button>("Import").IsEnabled = editable;
            Find<Button>("Save").IsEnabled = editable && dirty;
            Find<Button>("Export").IsEnabled = !dirty;
            Find<DockPanel>("EditorFooter").Visibility = Visible(dirty || !editable);
            Text("EditState", !editable ? "断开连接后可修改配置" : dirty ? "有未保存的修改" : "");
        }

        private void Save()
        {
            if (busy != null || session != null || !Changed()) return;
            try {
                var next = new Profile { signal = new Signal { ca_pem = editorCaPem }, @interface = new Interface() };
                foreach (var field in fields) {
                    string value = field.Raw;
                    object typed = value;
                    if (field.Property.PropertyType == typeof(int)) {
                        ushort number;
                        if (!UInt16.TryParse(value, NumberStyles.None, CultureInfo.InvariantCulture, out number)) {
                            if (field.Advanced) Find<Expander>("Advanced").IsExpanded = true;
                            field.Input.Focus();
                            field.Input.BringIntoView();
                            throw new InvalidDataException(field.Label + "需要填写 0 到 65535 的整数。");
                        }
                        typed = (int)number;
                    } else if (field.Optional && value.Length == 0) typed = null;
                    field.Property.SetValue(field.Section(next), typed, null);
                }
                if (String.IsNullOrEmpty(next.@interface.private_key)) throw new InvalidDataException("请填写本机 ECDSA P-384 私钥。");
                if (!String.IsNullOrEmpty(next.signal.ca_file)) {
                    if (!Path.IsPathRooted(next.signal.ca_file)) throw new InvalidDataException("请选择信令 CA 文件的完整路径。");
                    if (!File.Exists(next.signal.ca_file)) throw new FileNotFoundException("所选信令 CA 文件不存在。");
                }
                var valid = Native.Parse(Native.Toml(next));
                Profiles.Save(valid);
                profile = valid;
                LoadFields(valid);
                Refresh();
                Notice("配置已保存。", transient: true);
            } catch (Exception e) { Notice("配置未保存 · " + e.Message); }
        }

        private void Import()
        {
            var dialog = new OpenFileDialog { Title = "导入房间文件", Filter = "Veilmesh 房间文件|*.toml|所有文件|*.*" };
            if (dialog.ShowDialog(window) != true) return;
            try {
                var imported = Profiles.Import(dialog.FileName, profile);
                if (!ConfirmDiscard()) return;
                LoadFields(imported);
                Find<ScrollViewer>("SettingsScroll").ScrollToTop();
                Notice(Changed() ? "配置已导入。请确认本机虚拟地址在房间内唯一，再保存。" : "导入内容与已保存配置相同。");
            } catch (Exception e) { Notice("导入失败 · " + e.Message); }
        }

        private void Export()
        {
            if (Changed()) return;
            var dialog = new SaveFileDialog { Title = "导出房间文件", FileName = "veilmesh-room.toml",
                Filter = "Veilmesh 房间文件|*.toml", DefaultExt = ".toml", AddExtension = true };
            if (dialog.ShowDialog(window) != true) return;
            try {
                Profiles.Export(dialog.FileName, profile);
                Notice("房间文件已导出，包含加入该房间所需的密钥。");
            } catch (Exception e) { Notice("导出失败 · " + e.Message); }
        }
    }
}
