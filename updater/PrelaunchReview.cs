using System.Text;
using System.Text.Json.Nodes;
using System.Text.RegularExpressions;
using MetadataPatchEditor.Core;

namespace OpenWFMetadataUpdater;

public static class PrelaunchReview
{
    // Match whole path tokens. Keeping the directory prevents a basename match from implying route coverage.
    static readonly Regex Endpoint = new(@"(?<![A-Za-z0-9_./-])(?:[A-Za-z0-9_./-]+/)?[A-Za-z0-9_-]+\.php(?![A-Za-z0-9_.-])",
        RegexOptions.CultureInvariant);
    public static void Write(PackagesBinDecoder.DecodeResult decoded, string game, string server, string run, string hash, string? reference)
    {
        var quests = new SortedDictionary<string, object>(StringComparer.Ordinal);
        var prerequisiteScripts = new SortedDictionary<string, string?>(StringComparer.Ordinal);
        var endpoints = new SortedDictionary<string, SortedSet<string>>(StringComparer.Ordinal);
        void Observe(string text, string source)
        {
            foreach (Match m in Endpoint.Matches(text))
            {
                if (!endpoints.TryGetValue(m.Value, out var sources))
                    endpoints[m.Value] = sources = new(StringComparer.Ordinal);
                sources.Add(source);
            }
        }
        foreach (var (path, type) in decoded.Types)
        {
            string body = type.OwnText ?? "";
            if (body.Contains(".php", StringComparison.Ordinal)) Observe(body, path);
            if (!path.StartsWith("/Lotus/Types/Keys/", StringComparison.Ordinal)) continue;
            var fields = DeMetadataSyntax.Fields(body);
            if (!path.Contains("KeyChain", StringComparison.OrdinalIgnoreCase) && !fields.ContainsKey("ChainStages")) continue;
            var binding = fields.TryGetValue("PrereqScript", out var scriptBlock) ? DeMetadataSyntax.Fields(scriptBlock) : null;
            var script = binding == null ? null : DeMetadataSyntax.Scalar(binding, "Script");
            if (script != null) prerequisiteScripts[script] = null;
            quests[path] = new { type.Parent, prerequisiteQuest = DeMetadataSyntax.Scalar(fields, "PrereqQuest"),
                prerequisiteScript = binding, fields };
        }
        string exe = Path.Combine(game, "Warframe.x64.exe");
        byte[] bytes = File.ReadAllBytes(exe);
        var commands = EndpointCoverage.NativeCommands(bytes);
        var commandToken = new Regex(@"[A-Za-z_][A-Za-z0-9_]*Command(?![A-Za-z0-9_])", RegexOptions.CultureInvariant);
        int luaBodies = 0;
        foreach (var (path, body) in Cache.ReadLuaBodies(Path.Combine(game, "Cache.Windows")))
        {
            luaBodies++;
            if (prerequisiteScripts.ContainsKey(path)) prerequisiteScripts[path] = UpdaterFiles.Sha256Bytes(body);
            if (body.AsSpan().IndexOf("Command"u8) >= 0)
                foreach (Match token in commandToken.Matches(Encoding.Latin1.GetString(body)))
                    if (commands.TryGetValue(token.Value, out var scripts)) scripts.Add(path);
            if (body.AsSpan().IndexOf(".php"u8) >= 0) Observe(Encoding.Latin1.GetString(body), path);
        }
        // Inspect only the bounded path token around each suffix, including UTF-16LE at either alignment.
        for (int stride = 1; stride <= 2; stride++)
        {
            byte[] suffix = (stride == 1 ? Encoding.ASCII : Encoding.Unicode).GetBytes(".php");
            int offset = 0;
            while (offset < bytes.Length)
            {
                int found = bytes.AsSpan(offset).IndexOf(suffix);
                if (found < 0) break;
                int dot = offset + found;
                int start = dot;
                while (start >= stride && (stride == 1 || bytes[start - 1] == 0) &&
                    (char.IsAsciiLetterOrDigit((char)bytes[start - stride]) || "_./-".Contains((char)bytes[start - stride])))
                    start -= stride;
                offset = dot + suffix.Length;
                if (start < dot && offset - start <= 1024 &&
                    (offset >= bytes.Length || !char.IsAsciiLetterOrDigit((char)bytes[offset])))
                    Observe((stride == 1 ? Encoding.ASCII : Encoding.Unicode).GetString(bytes, start, offset - start), "Warframe.x64.exe");
            }
        }
        EndpointCoverage.Write(server, run, UpdaterFiles.Sha256Bytes(bytes), endpoints, commands, reference);
        var api = File.ReadAllText(Path.Combine(server,"src","routes","api.ts"));
        var registered = Regex.Matches(api, @"apiRouter\.(get|post|put|delete|patch|all)\(\s*""([^""]+\.php)""")
            .GroupBy(m => "/api" + m.Groups[2].Value, StringComparer.Ordinal)
            .ToDictionary(g => g.Key, g => g.Select(m => m.Groups[1].Value).Distinct().ToArray());
        var rows = endpoints.Select(e => new { literal = e.Key, sources = e.Value,
            exactApiRouteMethods = registered.GetValueOrDefault(e.Key),
            possibleApiPath = !e.Key.Contains('/') && registered.ContainsKey("/api/" + e.Key) ? "/api/" + e.Key : null });
        UpdaterFiles.WriteJson(Path.Combine(run,"prelaunch-review.json"), new { packagesSha256 = hash,
            executableSha256 = UpdaterFiles.Sha256Bytes(bytes),
            luaTocSha256 = UpdaterFiles.Sha256File(Path.Combine(game, "Cache.Windows", "B.Font.toc")),
            luaCacheSha256 = UpdaterFiles.Sha256File(Path.Combine(game, "Cache.Windows", "B.Font.cache")),
            luaBodies, prerequisiteScripts, quests, endpointLiterals = rows });
        EndpointCoverage.WriteNativeMap(exe, run, reference);
        if (reference != null)
        {
            var previous = JsonNode.Parse(File.ReadAllText(reference))!.AsObject();
            var current = JsonNode.Parse(File.ReadAllText(Path.Combine(run, "prelaunch-review.json")))!.AsObject();
            static JsonObject Index(JsonObject document, string key)
            {
                if (document[key] is JsonObject map) return map;
                var indexed = new JsonObject();
                foreach (var row in document[key]!.AsArray())
                    indexed.Add(row!["literal"]!.GetValue<string>(), row.DeepClone());
                return indexed;
            }
            var differences = new SortedDictionary<string, object>(StringComparer.Ordinal);
            foreach (var key in new[] { "quests", "prerequisiteScripts", "endpointLiterals" })
            {
                var oldRows = Index(previous, key);
                var newRows = Index(current, key);
                differences[key] = new {
                    added = newRows.Select(x => x.Key).Where(k => !oldRows.ContainsKey(k)),
                    changed = newRows.Where(x => oldRows.ContainsKey(x.Key) && !JsonNode.DeepEquals(x.Value, oldRows[x.Key])).Select(x => x.Key),
                    removed = oldRows.Select(x => x.Key).Where(k => !newRows.ContainsKey(k))
                };
            }
            UpdaterFiles.WriteJson(Path.Combine(run, "prelaunch-changes.json"), new {
                referenceSha256 = UpdaterFiles.Sha256File(reference), differences });
        }
        Console.WriteLine($"[scan] prelaunch review: {quests.Count} quest key candidates, {endpoints.Count} endpoint literals");
    }
}
