using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Threading;
using Microsoft.Win32;
using Microsoft.Win32.SafeHandles;

namespace Veilmesh.Desktop
{
    internal static class ServiceSetup
    {
        internal const string Name = "Veilmesh";
        internal static readonly string InstallDir = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "Veilmesh");
        private static readonly string HostDir = Path.Combine(InstallDir, "Service");
        private static readonly string Host = Path.Combine(HostDir, "Veilmesh.Service.exe");
        private const int StartAndQuery = 0x10 | 0x04;
        private sealed class Handle : SafeHandleZeroOrMinusOneIsInvalid {
            private Handle() : base(true) { }
            protected override bool ReleaseHandle() { return CloseServiceHandle(handle); }
        }
        [DllImport("advapi32.dll")] private static extern bool CloseServiceHandle(IntPtr handle);
        [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern Handle OpenSCManager(string machine, string database, int access);
        [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern Handle OpenService(Handle scm, string name, int access);
        [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern Handle CreateService(Handle scm, string name, string display, int access,
            int type, int start, int error, string path, string group, IntPtr tag, string dependencies,
            string account, string password);
        [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool StartService(Handle service, int count,
            [MarshalAs(UnmanagedType.LPArray, ArraySubType = UnmanagedType.LPWStr)] string[] args);
        [StructLayout(LayoutKind.Sequential)]
        private struct Status {
            public uint type, state, controls, win32Exit, serviceExit, checkpoint, wait, pid, flags;
        }
        [DllImport("advapi32.dll", SetLastError = true)]
        private static extern bool QueryServiceStatusEx(Handle service, int level, out Status status, int size, out int needed);
        [DllImport("advapi32.dll", SetLastError = true)]
        private static extern bool QueryServiceObjectSecurity(Handle service, int info, byte[] buffer, int length, out int needed);
        [DllImport("advapi32.dll", SetLastError = true)]
        private static extern bool SetServiceObjectSecurity(Handle service, int info, byte[] buffer);

        private static Handle Checked(Handle handle) {
            if (handle.IsInvalid) throw new Win32Exception(Marshal.GetLastWin32Error());
            return handle;
        }
        internal static uint ProcessId() {
            using (var scm = Checked(OpenSCManager(null, null, 1)))
            using (var service = Checked(OpenService(scm, Name, 4))) {
                Status status;
                int needed;
                if (!QueryServiceStatusEx(service, 0, out status, Marshal.SizeOf(typeof(Status)), out needed))
                    throw new Win32Exception();
                return status.pid;
            }
        }

        internal static void Start(string nonce) {
            string sid = WindowsIdentity.GetCurrent().User.Value;
            bool installed = false;
            bool current = PayloadCurrent();
            var elapsed = Stopwatch.StartNew();
            for (;;) {
                try {
                    if (!current)
                        throw new Win32Exception(1060);
                    using (var scm = Checked(OpenSCManager(null, null, 1)))
                    using (var service = Checked(OpenService(scm, Name, StartAndQuery))) {
                        if (!StartService(service, 2, new[] { nonce, sid })) throw new Win32Exception();
                        return;
                    }
                } catch (Win32Exception e) {
                    if (e.NativeErrorCode == 1056 || e.NativeErrorCode == 1061) {
                        // SCM may still be completing the preceding desktop session.
                        if (elapsed.ElapsedMilliseconds < 4000) { Thread.Sleep(150); continue; }
                        throw new IOException("网络服务正在处理另一个连接。");
                    }
                    if (installed || (e.NativeErrorCode != 1060 && e.NativeErrorCode != 5)) throw;
                    using (var setup = Process.Start(new ProcessStartInfo {
                        FileName = Program.ExePath, Arguments = "--install-service " + sid,
                        UseShellExecute = true, Verb = "runas"
                    })) {
                        setup.WaitForExit();
                        if (setup.ExitCode != 0) throw new Win32Exception(setup.ExitCode, "安装网络服务失败，错误代码 " + setup.ExitCode);
                    }
                    current = true;
                    installed = true;
                    elapsed.Restart();
                }
            }
        }

        private static bool Matches(string source, string destination) {
            if (!File.Exists(destination)) return false;
            using (var hash = SHA256.Create())
            using (var a = File.OpenRead(source))
            using (var b = File.OpenRead(destination))
                return a.Length == b.Length && hash.ComputeHash(a).SequenceEqual(hash.ComputeHash(b));
        }

        private static readonly string Core = Path.Combine(Path.GetDirectoryName(Program.ExePath), "veilmesh.dll");
        private static readonly string HostCore = Path.Combine(HostDir, "veilmesh.dll");
        private static bool PayloadCurrent() {
            return Matches(Program.ExePath, Host) && Matches(Core, HostCore);
        }

        internal static void Install(SecurityIdentifier user) {
            Directory.CreateDirectory(HostDir);
            // An MSI deploys both files here. A portable build stages its service in the same protected directory.
            if (!PayloadCurrent()) {
                CopyPayload(Program.ExePath, Host);
                CopyPayload(Core, HostCore);
            }
            const int aclRights = 0x20000 | 0x40000;
            using (var scm = Checked(OpenSCManager(null, null, 3))) {
                var service = CreateService(scm, Name, "Veilmesh", aclRights, 0x10, 3, 1,
                    "\"" + Host + "\" --service", null, IntPtr.Zero, null, null, null);
                if (service.IsInvalid) {
                    int error = Marshal.GetLastWin32Error();
                    service.Dispose();
                    if (error != 1073) throw new Win32Exception(error);
                    service = Checked(OpenService(scm, Name, aclRights));
                }
                using (service) {
                    // The self-contained ARM64 runtime extracts native libraries before managed Main.
                    // LocalSystem's private profile keeps this cache separate from the shared temp folder.
                    using (var key = Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Services\" + Name, true)) {
                        string cache = Path.Combine(Environment.SystemDirectory, @"config\systemprofile\AppData\Local\Veilmesh");
                        key.SetValue("Environment", new[] { "DOTNET_BUNDLE_EXTRACT_BASE_DIR=" + cache }, RegistryValueKind.MultiString);
                    }
                    int size;
                    QueryServiceObjectSecurity(service, 4, null, 0, out size);
                    if (size == 0) throw new Win32Exception();
                    byte[] buffer = new byte[size];
                    if (!QueryServiceObjectSecurity(service, 4, buffer, buffer.Length, out size)) throw new Win32Exception();
                    var descriptor = new CommonSecurityDescriptor(false, false, buffer, 0);
                    descriptor.DiscretionaryAcl.AddAccess(AccessControlType.Allow, user, StartAndQuery,
                        InheritanceFlags.None, PropagationFlags.None);
                    buffer = new byte[descriptor.BinaryLength];
                    descriptor.GetBinaryForm(buffer, 0);
                    if (!SetServiceObjectSecurity(service, 4, buffer)) throw new Win32Exception();
                }
            }
        }

        private static void CopyPayload(string source, string destination) {
            // Create the file in Program Files so it inherits that directory's ACL.
            string temp = Path.Combine(HostDir, Guid.NewGuid().ToString("N") + ".tmp");
            try {
                using (var input = File.OpenRead(source))
                using (var output = new FileStream(temp, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                    input.CopyTo(output);
                if (File.Exists(destination)) File.Replace(temp, destination, null);
                else File.Move(temp, destination);
            } finally { if (File.Exists(temp)) File.Delete(temp); }
        }
    }
}
