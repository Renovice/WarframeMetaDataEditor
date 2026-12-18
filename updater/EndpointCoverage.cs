using System.Text;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;

namespace OpenWFMetadataUpdater;

public static class EndpointCoverage
{
    // SWIG emits these names even when the network URL is constructed elsewhere.
    public static SortedDictionary<string, SortedSet<string>> NativeCommands(byte[] executable)
    {
        var result = new SortedDictionary<string, SortedSet<string>>(StringComparer.Ordinal);
        ReadOnlySpan<byte> suffix = "Command *"u8;
        int offset = 0;
        while (offset < executable.Length)
        {
            int found = executable.AsSpan(offset).IndexOf(suffix);
            if (found < 0) break;
            int end = offset + found;
            int start = end;
            while (start > 0 && (char.IsAsciiLetterOrDigit((char)executable[start-1]) || executable[start-1] == '_')) start--;
            if (start < end && char.IsAsciiLetter((char)executable[start]))
                result.TryAdd(Encoding.ASCII.GetString(executable, start, end-start) + "Command", new(StringComparer.Ordinal));
            offset = end + suffix.Length;
        }
        return result;
    }

    public static void WriteNativeMap(string executable, string run, string? reference)
    {
        string output = Path.Combine(run, "native-endpoint-map.json");
        string scanner = Path.Combine(AppContext.BaseDirectory, "openwf-native-endpoints.exe");
        var start = new System.Diagnostics.ProcessStartInfo(scanner) { UseShellExecute = false };
        start.ArgumentList.Add(executable);
        start.ArgumentList.Add(output);
        start.ArgumentList.Add(Path.Combine(run, "endpoint-coverage.json"));
        if (reference != null)
        {
            start.ArgumentList.Add("--previous");
            start.ArgumentList.Add(Path.Combine(Path.GetDirectoryName(Path.GetFullPath(reference))!, "native-endpoint-map.json"));
        }
        try
        {
            using var process = System.Diagnostics.Process.Start(start)!;
            process.WaitForExit();
            if (process.ExitCode == 0) return;
            UpdaterFiles.WriteJson(output, new { status = "native-analyzer-failed", exitCode = process.ExitCode });
        }
        catch (System.ComponentModel.Win32Exception e)
        {
            UpdaterFiles.WriteJson(output, new { status = "native-analyzer-unavailable", reason = e.Message });
        }
        Console.WriteLine("[scan] native endpoint analysis unavailable; see native-endpoint-map.json");
    }

    public static void Write(string server, string run, string exeHash,
        SortedDictionary<string, SortedSet<string>> literals, SortedDictionary<string, SortedSet<string>> commands,
        string? reference)
    {
        var routes = new SortedDictionary<string, string>(StringComparer.Ordinal);
        string app = Path.Combine(server, "src", "app.ts");
        string? statsMount = File.Exists(app)
            ? Regex.Match(File.ReadAllText(app), @"^\s*app\.use\(\s*""(/[^""]*)""\s*,\s*statsRouter\s*\)", RegexOptions.Multiline).Groups[1].Value
            : null;
        foreach (var (router, mount) in new[] { ("api", "/api"), ("arbiter", "/api"), ("stats", statsMount) })
        {
            var file = Path.Combine(server, "src", "routes", router + ".ts");
            if (string.IsNullOrEmpty(mount) || (!File.Exists(file) && router != "api")) continue;
            var pattern = @"^\s*" + router + @"Router\.(get|post|put|delete|patch|head|options|all)\(\s*""(/[^""]*)""";
            foreach (Match m in Regex.Matches(File.ReadAllText(file), pattern, RegexOptions.Multiline))
                routes[m.Groups[1].Value.ToUpperInvariant() + " " + mount.TrimEnd('/') + m.Groups[2].Value] = router + ".ts";
        }
        var observations = new SortedDictionary<string,int>(StringComparer.Ordinal);
        var logs = Path.Combine(server, "logs");
        var request = new Regex(@"\[(?:http|warn)\]\s+(?:unknown endpoint )?(GET|POST|PUT|DELETE|PATCH|HEAD|OPTIONS) (/(?:api|stats)/[A-Za-z0-9_./-]+)(?=[?\s]|$)");
        if (Directory.Exists(logs))
            foreach (string file in Directory.EnumerateFiles(logs, "debug.log*"))
            {
                using var fs = new FileStream(file, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
                using var sr = new StreamReader(fs);
                string? line;
                while ((line = sr.ReadLine()) != null)
                {
                    var m = request.Match(line);
                    if (!m.Success) continue;
                    string key = m.Groups[1].Value + " " + m.Groups[2].Value;
                    observations[key] = observations.GetValueOrDefault(key) + 1;
                }
            }
        var rows = routes.Select(r => {
            var path = r.Key.Split(' ')[1];
            string basename = Path.GetFileName(path);
            string stem = Path.GetFileNameWithoutExtension(path);
            return new { methodPath = r.Key, source = r.Value, historicalLogLines = observations.GetValueOrDefault(r.Key),
                literalMatches = literals.Keys.Where(k => k == path || k == basename).ToArray(),
                nativeNameCandidates = commands.Keys.Where(k => string.Equals(k, stem + "Command", StringComparison.OrdinalIgnoreCase)).ToArray() };
        }).ToArray();
        var missing = observations.Where(k => !routes.ContainsKey(k.Key) && !routes.ContainsKey("ALL " + k.Key.Split(' ')[1]));
        string output = Path.Combine(run, "endpoint-coverage.json");
        var observedHistory = new SortedSet<string>(observations.Keys, StringComparer.Ordinal);
        string[]? newlyObserved = null;
        var diff = new Dictionary<string, string[]>();
        string comparison = "no-reference";
        string? referenceHash = null;
        if (reference != null)
        {
            string previous = Path.Combine(Path.GetDirectoryName(Path.GetFullPath(reference))!, "endpoint-coverage.json");
            comparison = "reference-has-no-coverage";
            if (File.Exists(previous))
            {
                var old = JsonNode.Parse(File.ReadAllText(previous))!;
                comparison = "compared";
                referenceHash = old["executableSha256"]?.GetValue<string>();
                // Previous reports may predate the durable observation set.
                var oldObserved = old["observedHistory"] is JsonArray history
                    ? history.Select(k => k!.GetValue<string>()).ToHashSet(StringComparer.Ordinal)
                    : old["routes"]!.AsArray().Where(r => r!["historicalLogLines"]!.GetValue<int>() > 0)
                        .Select(r => r!["methodPath"]!.GetValue<string>())
                        .Concat(old["observedWithoutLiteralRoute"]!.AsObject().Select(k => k.Key)).ToHashSet(StringComparer.Ordinal);
                newlyObserved = observedHistory.Except(oldObserved).ToArray();
                observedHistory.UnionWith(oldObserved);
                var oldNames = old["nativeCommands"]!.AsObject().Select(x => x.Key).ToArray();
                diff["addedNativeCommands"] = commands.Keys.Except(oldNames).ToArray();
                diff["removedNativeCommands"] = oldNames.Except(commands.Keys).ToArray();
            }
        }
        UpdaterFiles.WriteJson(output, new { executableSha256 = exeHash, routes = rows, nativeCommands = commands,
            observedWithoutLiteralRoute = missing.ToDictionary(), observedHistory, newlyObserved, nativeComparison = comparison, referenceExecutableSha256 = referenceHash, nativeChanges = diff });
    }
}
