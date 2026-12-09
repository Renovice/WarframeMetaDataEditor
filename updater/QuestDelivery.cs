using MetadataPatchEditor.Core;

namespace OpenWFMetadataUpdater;

public sealed record QuestDelivery(string Requires, string EvidenceSha256)
{
    internal static SortedSet<string> LoadBaseline()
    {
        using var stream = typeof(QuestDelivery).Assembly.GetManifestResourceStream("quest-baseline-u44.json")!;
        using var baseline = System.Text.Json.JsonDocument.Parse(stream);
        return new(baseline.RootElement.GetProperty("quests").EnumerateArray().Select(p => p.GetString()!), StringComparer.Ordinal);
    }

    public static SortedDictionary<string, QuestDelivery> Review(PackagesBinDecoder.DecodeResult decoded,
        SortedDictionary<string, QuestDelivery>? previous, string? approval, string run, SortedSet<string> known)
    {
        const string prefix = "/Lotus/Types/Keys/";
        var eligible = new SortedDictionary<string, QuestDelivery>(StringComparer.Ordinal);
        var added = new SortedSet<string>(StringComparer.Ordinal);
        foreach (var (path, type) in decoded.Types)
        {
            if (!path.StartsWith(prefix, StringComparison.Ordinal)) continue;
            var fields = DeMetadataSyntax.Fields(type.OwnText ?? "");
            if ((fields.ContainsKey("ChainStages") || path.Contains("KeyChain", StringComparison.OrdinalIgnoreCase)) && known.Add(path))
                added.Add(path);
            var requires = DeMetadataSyntax.Scalar(fields, "PrereqQuest");
            if (requires == null || !requires.StartsWith(prefix, StringComparison.Ordinal) || path == requires ||
                !decoded.Types.ContainsKey(requires) || !fields.ContainsKey("ChainStages")) continue;
            var evidence = new List<string>();
            var visited = new HashSet<string>(StringComparer.Ordinal);
            var current = type;
            bool extraGate = false;
            while (visited.Add(current.Path))
            {
                var inherited = DeMetadataSyntax.Fields(current.OwnText ?? "");
                if (inherited.Keys.Any(k => k.StartsWith("Prereq", StringComparison.OrdinalIgnoreCase) && !k.Equals("PrereqQuest", StringComparison.OrdinalIgnoreCase)) || (inherited.TryGetValue("RequiredLevel", out var level) && level != "0"))
                    extraGate = true;
                evidence.Add(current.Path + "\n" + current.Parent + "\n" + ChallengeModule.HashText(current.OwnText ?? ""));
                if (!decoded.Types.TryGetValue(current.Parent, out var parent)) break;
                current = parent;
            }
            if (!extraGate) eligible.Add(path, new(requires, ChallengeModule.HashText(string.Join("\n", evidence))));
        }
        UpdaterFiles.WriteJson(Path.Combine(run, "quest-delivery-options.json"), eligible);
        var selected = approval == null ? new SortedDictionary<string, QuestDelivery>(previous ?? new(StringComparer.Ordinal), StringComparer.Ordinal)
            : UpdaterFiles.ReadJson<SortedDictionary<string, QuestDelivery>>(approval);
        if (approval == null)
            foreach (var path in added)
                if (eligible.TryGetValue(path, out var delivery)) selected[path] = delivery;
        UpdaterFiles.WriteJson(Path.Combine(run, "new-quest-delivery.json"), new {
            selected = added.Where(selected.ContainsKey),
            needsReview = added.Where(path => !selected.ContainsKey(path))
        });
        foreach (var (key, rule) in selected)
            if (!eligible.TryGetValue(key, out var expected) || expected != rule)
                throw new InvalidDataException($"Quest approval for {key} needs review against {run}/quest-delivery-options.json");
        return selected;
    }
}
