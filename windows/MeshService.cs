using System;
using System.IO;
using System.IO.Pipes;
using System.Security.AccessControl;
using System.Security.Principal;
using System.ServiceProcess;
using System.Threading;
using System.Threading.Tasks;

namespace Veilmesh.Desktop
{
    internal sealed class MeshService : ServiceBase
    {
        private readonly TaskCompletionSource<bool> stopping = new TaskCompletionSource<bool>();
        private Task worker;
        internal MeshService() { ServiceName = ServiceSetup.Name; AutoLog = false; }

        protected override void OnStart(string[] args) {
            Guid nonce;
            if (args.Length != 2 || !Guid.TryParseExact(args[0], "N", out nonce))
                throw new ArgumentException("缺少桌面会话。");
            var access = new PipeSecurity();
            access.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.NetworkSid, null),
                PipeAccessRights.FullControl, AccessControlType.Deny));
            access.AddAccessRule(new PipeAccessRule(WindowsIdentity.GetCurrent().User,
                PipeAccessRights.FullControl, AccessControlType.Allow));
            access.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(args[1]),
                PipeAccessRights.ReadWrite, AccessControlType.Allow));
            string name = "Veilmesh-" + nonce.ToString("N");
#if NET
            var pipe = NamedPipeServerStreamAcl.Create(name, PipeDirection.InOut, 1, PipeTransmissionMode.Byte,
#else
            var pipe = new NamedPipeServerStream(name, PipeDirection.InOut, 1, PipeTransmissionMode.Byte,
#endif
                PipeOptions.Asynchronous, 4096, 4096, access);
            worker = Task.Run(() => Serve(pipe));
            worker.ContinueWith(t => { if (!stopping.Task.IsCompleted) Stop(); }, TaskScheduler.Default);
        }

        private async Task Serve(NamedPipeServerStream pipe)
        {
            using (pipe) {
                IntPtr handle = IntPtr.Zero;
                string error = null;
                try {
                    var connected = pipe.WaitForConnectionAsync();
                    if (await Task.WhenAny(connected, stopping.Task, Task.Delay(15000)) != connected) return;
                    await connected;
                    for (;;) {
                        var read = Session.Read(pipe);
                        if (await Task.WhenAny(read, stopping.Task) != read) return;
                        string command = await read;
                        object value;
                        if (handle == IntPtr.Zero) {
                            // Local clients can request networking but cannot make SYSTEM read a file.
                            var profile = Native.Parse(command);
                            if (profile.signal.ca_file != null) throw new InvalidDataException("服务只接受 CA 证书内容。");
                            handle = Native.Start(Native.Toml(profile));
                            value = true;
                        } else if (command == "stop") {
                            var owned = handle;
                            handle = IntPtr.Zero;
                            Native.Stop(owned);
                            value = true;
                        } else {
                            if (command != "status") throw new InvalidDataException("未知操作。");
                            if (Native.veilmesh_running(handle) == 0) throw new IOException("组网服务已结束。");
                            value = Native.Status(handle);
                        }
                        var write = Session.Write(pipe, Json.Serialize(new { value = value }));
                        if (await Task.WhenAny(write, stopping.Task) != write) return;
                        await write;
                        if (handle == IntPtr.Zero) return;
                    }
                } catch (Exception e) { error = e.Message; }
                finally { if (handle != IntPtr.Zero) Native.Stop(handle); }
                if (pipe.IsConnected && !stopping.Task.IsCompleted) {
                    try {
                        var reply = Session.Write(pipe, Json.Serialize(new { error = error }));
                        if (await Task.WhenAny(reply, stopping.Task, Task.Delay(2000)) == reply) await reply;
                    } catch (IOException) { }
                }
            }
        }

        protected override void OnStop() {
            stopping.TrySetResult(true);
            if (worker != null) worker.GetAwaiter().GetResult();
        }
    }
}
