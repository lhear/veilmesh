using System;
using System.IO;
using System.Runtime.InteropServices;

namespace Veilmesh.Desktop
{
    internal static class LoginStartup
    {
        private static readonly string Exe = Program.ExePath;
        private static readonly string Folder = Environment.GetFolderPath(Environment.SpecialFolder.Startup);
        private static readonly string ConnectionFlag = Path.Combine(Profiles.DirectoryPath, "connection-on");

        internal static bool ConnectionWasOn {
            get { return File.Exists(ConnectionFlag); }
            set {
                if (value) File.WriteAllBytes(ConnectionFlag, new byte[0]);
                else File.Delete(ConnectionFlag);
            }
        }

        // Keep the installed and portable shortcuts distinct so MSI uninstall only removes its own.
        private static readonly string InstalledExe = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            @"Programs\Veilmesh\Veilmesh.Desktop.exe");
        private static readonly bool Installed = String.Equals(Exe, InstalledExe, StringComparison.OrdinalIgnoreCase);
        private static string Link(bool installed) {
            return Path.Combine(Folder, installed ? "Veilmesh Desktop.lnk" : "Veilmesh Portable.lnk");
        }

        internal static bool Enabled() {
            if (!File.Exists(Link(Installed))) return false;
            return Shortcut(false);
        }

        internal static void Set(bool enabled) {
            if (enabled) {
                Directory.CreateDirectory(Folder);
                Shortcut(true);
                File.Delete(Link(!Installed));
            } else if (Enabled()) {
                File.Delete(Link(Installed));
            }
        }

        private static bool Shortcut(bool write)
        {
            var shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell", true));
            try {
                dynamic link = ((dynamic)shell).CreateShortcut(Link(Installed));
                try {
                    if (write) {
                        link.TargetPath = Exe;
                        link.WorkingDirectory = Path.GetDirectoryName(Exe);
                        link.Arguments = "--startup";
                        link.Description = "Veilmesh";
                        link.Save();
                    }
                    return String.Equals((string)link.TargetPath, Exe, StringComparison.OrdinalIgnoreCase)
                        && (string)link.Arguments == "--startup";
                } finally { Marshal.FinalReleaseComObject((object)link); }
            } finally { Marshal.FinalReleaseComObject(shell); }
        }
    }
}
