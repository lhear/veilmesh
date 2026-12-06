using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;

namespace Veilmesh.Desktop
{
    internal sealed class Signal
    {
        public string url { get; set; }
        public string room { get; set; }
        public string room_key { get; set; }
        public int keep_alive_secs { get; set; }
        public string ca_file { get; set; }
        public string ca_pem { get; set; }
    }

    internal sealed class Interface
    {
        public string address { get; set; }
        public int mtu { get; set; }
        public int keepalive_secs { get; set; }
        public int linger_secs { get; set; }
        public string private_key { get; set; }
        public string sni { get; set; }
        public int listen_port { get; set; }
        public string advertise_ipv6 { get; set; }
    }

    internal sealed class Profile
    {
        public Signal signal { get; set; }
        public Interface @interface { get; set; }

        internal static string NewKey(int size)
        {
            var bytes = new byte[size];
            using (var rng = RandomNumberGenerator.Create()) rng.GetBytes(bytes);
            return Convert.ToBase64String(bytes).TrimEnd('=').Replace('+', '-').Replace('/', '_');
        }

        internal static Profile Fresh()
        {
            return new Profile {
                signal = new Signal { url = "tls://broker.emqx.io:8883", room = "mesh-" + NewKey(6),
                    room_key = NewKey(32), keep_alive_secs = 45 },
                @interface = new Interface { address = "10.100.0.3/24", mtu = 1280, keepalive_secs = 15,
                    linger_secs = 120, private_key = Native.Identity(), sni = "" }
            };
        }
    }

    internal static class Profiles
    {
        internal static readonly string DirectoryPath = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Veilmesh");
        private static readonly string FilePath = Path.Combine(DirectoryPath, "profile.dat");
        internal static readonly UTF8Encoding Utf8 = new UTF8Encoding(false, true);

        internal static Profile Load()
        {
            if (!File.Exists(FilePath)) {
                var first = Profile.Fresh();
                Save(first);
                return first;
            }
            byte[] data = ProtectedData.Unprotect(File.ReadAllBytes(FilePath), null, DataProtectionScope.CurrentUser);
            return Native.Parse(Utf8.GetString(data));
        }

        internal static void Save(Profile profile)
        {
            byte[] data = ProtectedData.Protect(Utf8.GetBytes(Native.Toml(profile)), null, DataProtectionScope.CurrentUser);
            Directory.CreateDirectory(DirectoryPath);
            WriteAtomic(FilePath, data);
        }

        internal static void WriteAtomic(string path, byte[] data)
        {
            string temp = Path.Combine(Path.GetDirectoryName(path), Guid.NewGuid().ToString("N") + ".tmp");
            try {
                using (var file = new FileStream(temp, FileMode.CreateNew, FileAccess.Write, FileShare.None)) {
                    file.Write(data, 0, data.Length);
                    file.Flush(true);
                }
                if (File.Exists(path)) File.Replace(temp, path, null);
                else File.Move(temp, path);
            } finally { if (File.Exists(temp)) File.Delete(temp); }
        }

        internal static Profile Import(string path, Profile local)
        {
            using (var file = File.OpenRead(path)) {
                if (file.Length > 65536) throw new InvalidDataException("配置文件超过 64 KiB。");
                using (var reader = new StreamReader(file, Utf8, true)) {
                    var profile = Native.Parse(reader.ReadToEnd());
                    if (String.IsNullOrEmpty(profile.@interface.private_key)) {
                        profile.@interface.private_key = local.@interface.private_key;
                        string[] shared = profile.@interface.address.Split('/');
                        string localIp = local.@interface.address.Split('/')[0];
                        var remoteBytes = System.Net.IPAddress.Parse(shared[0]).GetAddressBytes();
                        var localBytes = System.Net.IPAddress.Parse(localIp).GetAddressBytes();
                        int prefix = Int32.Parse(shared[1]);
                        bool sameSubnet = localBytes.Length == remoteBytes.Length;
                        for (int bit = 0; sameSubnet && bit < prefix; bit++)
                            sameSubnet = ((remoteBytes[bit / 8] ^ localBytes[bit / 8]) & (128 >> (bit % 8))) == 0;
                        if (sameSubnet) {
                            string sourceAddress = profile.@interface.address;
                            profile.@interface.address = localIp + "/" + prefix;
                            try { Native.Toml(profile); }
                            catch (InvalidDataException) { profile.@interface.address = sourceAddress; }
                        }
                    }
                    if (!String.IsNullOrEmpty(profile.signal.ca_file) && !Path.IsPathRooted(profile.signal.ca_file))
                        profile.signal.ca_file = Path.GetFullPath(Path.Combine(Path.GetDirectoryName(path), profile.signal.ca_file));
                    return profile;
                }
            }
        }

        internal static void Export(string path, Profile saved)
        {
            var room = Native.Parse(Native.Toml(saved));
            room.@interface.private_key = "";
            room.@interface.sni = "";
            room.@interface.advertise_ipv6 = null;
            room.signal.ca_file = null;
            room.signal.ca_pem = null;
            WriteAtomic(path, Utf8.GetBytes(Native.Toml(room)));
        }
    }

    internal sealed class Peer
    {
        public string address { get; set; }
        public string endpoint { get; set; }
        public string key { get; set; }
        public string sni { get; set; }
        public string route { get; set; }
    }

    internal sealed class Snapshot
    {
        public bool signal { get; set; }
        public string endpoint { get; set; }
        public string key { get; set; }
        public string sni { get; set; }
        public Peer[] peers { get; set; }
    }

    internal sealed class Reply<T>
    {
        public string error { get; set; }
        public T value { get; set; }
    }

    internal static class Native
    {
        const string Lib = "veilmesh.dll";
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        private static extern IntPtr veilmesh_windows_config(byte[] text, [MarshalAs(UnmanagedType.I1)]bool json);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        private static extern IntPtr veilmesh_windows_status(IntPtr handle);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        private static extern void veilmesh_windows_free(IntPtr text);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        private static extern IntPtr veilmesh_start(byte[] text, IntPtr factory, UIntPtr context, byte[] error, UIntPtr size);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        internal static extern int veilmesh_running(IntPtr handle);
        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        private static extern int veilmesh_stop(IntPtr handle, byte[] error, UIntPtr size);

        [DllImport("msvcrt.dll", CallingConvention = CallingConvention.Cdecl)]
        private static extern UIntPtr strlen(IntPtr text);

        private static byte[] Input(string text)
        {
            if (text.IndexOf('\0') >= 0) throw new InvalidDataException("配置含有无效字符。");
            return Profiles.Utf8.GetBytes(text + "\0");
        }

        private static T Unpack<T>(IntPtr ptr)
        {
            if (ptr == IntPtr.Zero) throw new IOException("网络核心未返回结果。");
            try {
                int n = checked((int)strlen(ptr).ToUInt64());
                var bytes = new byte[n];
                Marshal.Copy(ptr, bytes, 0, n);
                var reply = Json.Deserialize<Reply<T>>(Profiles.Utf8.GetString(bytes));
                if (reply.error != null) throw new InvalidDataException(reply.error);
                return reply.value;
            } finally { veilmesh_windows_free(ptr); }
        }

        [DllImport(Lib, CallingConvention = CallingConvention.Cdecl)]
        private static extern IntPtr veilmesh_windows_identity();
        internal static string Identity() { return Unpack<string>(veilmesh_windows_identity()); }

        internal static Profile Parse(string toml) { return Unpack<Profile>(veilmesh_windows_config(Input(toml), false)); }
        internal static string Toml(Profile profile) {
            return Unpack<string>(veilmesh_windows_config(Input(Json.Serialize(profile)), true));
        }
        internal static Snapshot Status(IntPtr handle) { return Unpack<Snapshot>(veilmesh_windows_status(handle)); }
        private static IOException Failure(byte[] error) {
            return new IOException(Profiles.Utf8.GetString(error, 0, Array.IndexOf(error, (byte)0)));
        }
        internal static IntPtr Start(string config) {
            var error = new byte[4096];
            var handle = veilmesh_start(Input(config), IntPtr.Zero, UIntPtr.Zero, error, (UIntPtr)error.Length);
            if (handle == IntPtr.Zero) throw Failure(error);
            return handle;
        }
        internal static void Stop(IntPtr handle) {
            var error = new byte[4096];
            if (veilmesh_stop(handle, error, (UIntPtr)error.Length) != 0) throw Failure(error);
        }
    }
}
