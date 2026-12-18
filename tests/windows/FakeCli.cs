using System;
using System.IO;

/// <summary>
/// Stands in for winget.exe and gh.exe in the install.ps1 offer test; it acts by its own file name.
/// Every call is appended to FAKE_CLI_LOG. winget install copies this exe to where install.ps1
/// looks for gh. gh auth login marks the sign-in done, and gh auth status reports it.
/// </summary>
public static class FakeCli
{
    public static int Main(string[] args)
    {
        string self = System.Reflection.Assembly.GetExecutingAssembly().Location;
        string name = Path.GetFileNameWithoutExtension(self).ToLowerInvariant();
        File.AppendAllText(Environment.GetEnvironmentVariable("FAKE_CLI_LOG"), name + " " + string.Join(" ", args) + Environment.NewLine);
        if (name == "winget") return InstallGitHubCli(self, args);
        return RunGh(args);
    }

    static int InstallGitHubCli(string self, string[] args)
    {
        if (args.Length == 0 || args[0] != "install") return 2;
        string folder = Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"), "Programs", "GitHub CLI");
        Directory.CreateDirectory(folder);
        File.Copy(self, Path.Combine(folder, "gh.exe"), true);
        return 0;
    }

    static int RunGh(string[] args)
    {
        string marker = Environment.GetEnvironmentVariable("FAKE_GH_SIGNED_IN");
        if (args.Length < 2 || args[0] != "auth") return 2;
        if (args[1] == "status") return File.Exists(marker) ? 0 : 1;
        if (args[1] == "login") { File.WriteAllText(marker, "yes"); return 0; }
        return 2;
    }
}
