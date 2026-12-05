using System;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using Microsoft.Win32.SafeHandles;

namespace Veilmesh.Desktop
{
    // Only the networking worker elevates. The desktop owns the pipe and the saved profile.
    internal sealed class Session : IDisposable
    {
        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool GetNamedPipeClientProcessId(SafePipeHandle pipe, out uint id);
        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool GetNamedPipeServerProcessId(SafePipeHandle pipe, out uint id);

        private readonly NamedPipeServerStream pipe;
        private BinaryReader reader;
        private BinaryWriter writer;

        private Session(string name)
        {
            var access = new PipeSecurity();
            access.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.NetworkSid, null),
                PipeAccessRights.FullControl, AccessControlType.Deny));
            access.AddAccessRule(new PipeAccessRule(WindowsIdentity.GetCurrent().User,
                PipeAccessRights.FullControl, AccessControlType.Allow));
            access.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null),
                PipeAccessRights.ReadWrite, AccessControlType.Allow));
#if NET
            pipe = NamedPipeServerStreamAcl.Create(name, PipeDirection.InOut, 1, PipeTransmissionMode.Byte,
#else
            pipe = new NamedPipeServerStream(name, PipeDirection.InOut, 1, PipeTransmissionMode.Byte,
#endif
                PipeOptions.Asynchronous, 4096, 4096, access);
        }

        internal static Session Open(string config)
        {
            string name = "Veilmesh-" + Guid.NewGuid().ToString("N");
            var session = new Session(name);
            try {
                var start = new ProcessStartInfo {
                    FileName = Program.ExePath, UseShellExecute = true, Verb = "runas",
                    Arguments = "--worker " + name + " " + Process.GetCurrentProcess().Id
                };
                using (var worker = Process.Start(start)) {
                    var wait = session.pipe.BeginWaitForConnection(null, null);
                    using (var ready = wait.AsyncWaitHandle) {
                        var elapsed = Stopwatch.StartNew();
                        while (!ready.WaitOne(200)) {
                            if (worker.HasExited || elapsed.Elapsed.TotalSeconds > 25)
                                throw new IOException("无法联系网络进程，请重试。");
                        }
                        session.pipe.EndWaitForConnection(wait);
                    }
                    uint pid;
                    if (!GetNamedPipeClientProcessId(session.pipe.SafePipeHandle, out pid) || pid != worker.Id)
                        throw new IOException("网络进程身份验证失败。");
                }
                session.reader = new BinaryReader(session.pipe);
                session.writer = new BinaryWriter(session.pipe);
                session.Request<bool>(config);
                return session;
            } catch { session.Dispose(); throw; }
        }

        private T Request<T>(string command)
        {
            writer.Write(command);
            writer.Flush();
            var reply = Json.Deserialize<Reply<T>>(reader.ReadString());
            if (reply.error != null) throw new IOException(reply.error);
            return reply.value;
        }

        internal Snapshot Status() { return Request<Snapshot>("status"); }
        internal void Stop() { try { Request<bool>("stop"); } finally { Dispose(); } }
        public void Dispose() { pipe.Dispose(); }

        private static void Send(BinaryWriter writer, object value)
        {
            writer.Write(Json.Serialize(value));
            writer.Flush();
        }

        internal static int Worker(string name, int parent)
        {
            Guid nonce;
            if (!name.StartsWith("Veilmesh-", StringComparison.Ordinal) ||
                !Guid.TryParseExact(name.Substring(9), "N", out nonce)) return 2;
            IntPtr handle = IntPtr.Zero;
            using (var pipe = new NamedPipeClientStream(".", name, PipeDirection.InOut, PipeOptions.None,
                                                       TokenImpersonationLevel.Identification)) {
                try {
                    pipe.Connect(10000);
                    uint pid;
                    if (!GetNamedPipeServerProcessId(pipe.SafePipeHandle, out pid) || pid != parent) return 2;
                    var reader = new BinaryReader(pipe);
                    var writer = new BinaryWriter(pipe);
                    try {
                        handle = Native.Start(reader.ReadString());
                        Send(writer, new { value = true });
                        while (true) {
                            string command = reader.ReadString();
                            if (command == "stop" || Native.veilmesh_running(handle) == 0) {
                                var owned = handle;
                                handle = IntPtr.Zero;
                                Native.Stop(owned);
                                if (command != "stop") throw new IOException("组网进程已结束。");
                                Send(writer, new { value = true });
                                break;
                            }
                            if (command != "status") throw new InvalidDataException("未知操作。");
                            Send(writer, new { value = Native.Status(handle) });
                        }
                    } catch (Exception e) {
                        if (pipe.IsConnected) Send(writer, new { error = e.Message });
                        return 1;
                    }
                } catch (IOException) { return 1; }
                catch (TimeoutException) { return 1; }
                finally { if (handle != IntPtr.Zero) Native.Stop(handle); }
            }
            return 0;
        }
    }
}
