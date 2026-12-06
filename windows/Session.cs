using System;
using System.IO;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Threading.Tasks;
using Microsoft.Win32.SafeHandles;

namespace Veilmesh.Desktop
{
    internal sealed class Session : IDisposable
    {
        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern bool GetNamedPipeServerProcessId(SafePipeHandle pipe, out uint id);

        private readonly NamedPipeClientStream pipe;
        private Session(string name) {
            pipe = new NamedPipeClientStream(".", name, PipeAccessRights.ReadWrite, PipeOptions.Asynchronous,
                                             TokenImpersonationLevel.Identification, HandleInheritability.None);
        }

        internal static Session Open(string config)
        {
            var profile = Native.Parse(config);
            if (!String.IsNullOrEmpty(profile.signal.ca_file)) {
                // Open the user's CA with desktop privileges before passing it to the service.
                using (var file = File.OpenRead(profile.signal.ca_file)) {
                    if (file.Length > 256 * 1024) throw new InvalidDataException("CA 文件超过 256 KiB。");
                    using (var reader = new StreamReader(file, Profiles.Utf8))
                        profile.signal.ca_pem = reader.ReadToEnd();
                }
                profile.signal.ca_file = null;
                config = Native.Toml(profile);
            }
            string name = Guid.NewGuid().ToString("N");
            var session = new Session("Veilmesh-" + name);
            try {
                ServiceSetup.Start(name);
                session.pipe.Connect(15000);
                uint pid;
                if (!GetNamedPipeServerProcessId(session.pipe.SafePipeHandle, out pid) ||
                    pid == 0 || pid != ServiceSetup.ProcessId())
                    throw new IOException("网络服务身份验证失败。");
                session.Request<bool>(config);
                return session;
            } catch { session.Dispose(); throw; }
        }

        private T Request<T>(string command)
        {
            var task = Exchange<T>(command);
            if (Task.WhenAny(task, Task.Delay(TimeSpan.FromSeconds(30))).GetAwaiter().GetResult() != task) {
                Dispose();
                throw new IOException("网络服务响应超时。");
            }
            return task.GetAwaiter().GetResult();
        }

        private async Task<T> Exchange<T>(string command)
        {
            await Write(pipe, command).ConfigureAwait(false);
            var reply = Json.Deserialize<Reply<T>>(await Read(pipe).ConfigureAwait(false));
            if (reply.error != null) throw new IOException(reply.error);
            return reply.value;
        }

        internal Snapshot Status() { return Request<Snapshot>("status"); }
        internal void Stop() { try { Request<bool>("stop"); } finally { Dispose(); } }
        public void Dispose() { pipe.Dispose(); }

        private const int FrameLimit = 2 * 1024 * 1024;
        internal static async Task Write(Stream stream, string text) {
            byte[] bytes = Profiles.Utf8.GetBytes(text);
            if (bytes.Length > FrameLimit) throw new InvalidDataException("消息过长。");
            byte[] size = BitConverter.GetBytes(bytes.Length);
            await stream.WriteAsync(size, 0, size.Length).ConfigureAwait(false);
            await stream.WriteAsync(bytes, 0, bytes.Length).ConfigureAwait(false);
        }

        private static async Task Fill(Stream stream, byte[] bytes) {
            for (int offset = 0; offset < bytes.Length;) {
                int n = await stream.ReadAsync(bytes, offset, bytes.Length - offset).ConfigureAwait(false);
                if (n == 0) throw new EndOfStreamException();
                offset += n;
            }
        }

        internal static async Task<string> Read(Stream stream) {
            byte[] size = new byte[4];
            await Fill(stream, size).ConfigureAwait(false);
            int n = BitConverter.ToInt32(size, 0);
            if (n < 0 || n > FrameLimit) throw new InvalidDataException("消息长度无效。");
            byte[] bytes = new byte[n];
            await Fill(stream, bytes).ConfigureAwait(false);
            return Profiles.Utf8.GetString(bytes);
        }
    }
}
