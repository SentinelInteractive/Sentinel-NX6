using System;

namespace Rage.Native
{
    public enum NativeCandidateReturnKind
    {
        Unknown,
        SignedInt32Extended,
        SingleBits,
        Boolean
    }

    /// <summary>
    /// An exact-build offset record. Name and Hash are populated only when a
    /// local source proves the mapping from this offset to that identifier.
    /// These records are metadata, never NativeCallV1 routes.
    /// </summary>
    public sealed class NativeCallSignature
    {
        internal NativeCallSignature(ulong offset, ulong coldPathImmediate,
            string name, ulong? hash, uint argumentCount, uint returnCount,
            NativeCandidateReturnKind returnKind, string source, string locator,
            string qualification)
        {
            Offset = offset;
            ColdPathImmediate = coldPathImmediate;
            Name = name;
            Hash = hash;
            ArgumentCount = argumentCount;
            ReturnCount = returnCount;
            ReturnKind = returnKind;
            Source = source;
            Locator = locator;
            Qualification = qualification;
        }

        public ulong Offset { get; private set; }
        public ulong ColdPathImmediate { get; private set; }
        public string Name { get; private set; }
        public ulong? Hash { get; private set; }
        public uint ArgumentCount { get; private set; }
        public uint ReturnCount { get; private set; }
        public NativeCandidateReturnKind ReturnKind { get; private set; }
        public bool ProductionEnabled { get { return false; } }
        public bool RouteAvailable { get { return false; } }
        public string Source { get; private set; }
        public string Locator { get; private set; }
        public string Qualification { get; private set; }
    }

    /// <summary>
    /// Seven locally recorded exact-build offsets. Cold-path immediates are
    /// kept as evidence, not presented as handler hashes. No row has a proven
    /// offset-to-name or offset-to-handler-hash mapping, and none has a
    /// Sentinel NativeId route.
    /// </summary>
    public static class NativeCatalog
    {
        private static readonly NativeCallSignature[] Entries =
        {
            new NativeCallSignature(0x03182920UL, 0x73E518F7444ED924UL,
                null, null, 1, 1, NativeCandidateReturnKind.Boolean,
                "rph-integration/rph-track-audit-2026-12-12.md",
                "table row 0x03182920; native-system-2026-12-11.md:88",
                "Historical boolean return; argument is pointer-shaped and unqualified. No call route."),
            new NativeCallSignature(0x03E85810UL, 0x582C0998B0981713UL,
                null, null, 0, 1, NativeCandidateReturnKind.SignedInt32Extended,
                "rph-integration/gta6-native-allowlist.md",
                "rank 2 and evidence block; rph-track-audit-2026-12-12.md:146,154",
                "Static scalar shape. The cold-path immediate is not proven to be this wrapper's handler hash."),
            new NativeCallSignature(0x03E857D0UL, 0xDEFC528DB7C473ABUL,
                null, null, 0, 1, NativeCandidateReturnKind.SignedInt32Extended,
                "rph-integration/gta6-native-allowlist.md",
                "rank 4 and evidence block; rph-track-audit-2026-12-12.md:147,154",
                "Static scalar shape. The cold-path immediate is not proven to be this wrapper's handler hash."),
            new NativeCallSignature(0x03E85700UL, 0x030EFF3E882056A7UL,
                null, null, 0, 1, NativeCandidateReturnKind.SignedInt32Extended,
                "rph-integration/gta6-native-allowlist.md",
                "rank 5; rph-track-audit-2026-12-12.md:148,154; native-system-2026-12-11.md:91,540-546",
                "The immediate equals the public GET_FRAME_COUNT hash, but an exact offset-to-identifier map is not established."),
            new NativeCallSignature(0x03E85740UL, 0xEB31C3C7A18DFDD6UL,
                null, null, 0, 1, NativeCandidateReturnKind.SingleBits,
                "rph-integration/gta6-native-allowlist.md",
                "rank 10 and evidence block; rph-track-audit-2026-12-12.md:149,154",
                "Static f32 result shape. The cold-path immediate is not proven to be this wrapper's handler hash."),
            new NativeCallSignature(0x03E87E10UL, 0xE81CA5834180DDABUL,
                null, null, 0, 1, NativeCandidateReturnKind.SignedInt32Extended,
                "rph-integration/gta6-native-allowlist-expansion.md",
                "rank 51; rph-track-audit-2026-12-12.md:150,154",
                "Static scalar shape. The cold-path immediate is not proven to be this wrapper's handler hash."),
            new NativeCallSignature(0x03E87DD0UL, 0x51C501E3C0CE8D01UL,
                null, null, 0, 1, NativeCandidateReturnKind.SingleBits,
                "rph-integration/gta6-native-allowlist-expansion.md",
                "rank 54; rph-track-audit-2026-12-12.md:151,154",
                "Static f32 result shape. The cold-path immediate is not proven to be this wrapper's handler hash.")
        };

        public static NativeCallSignature[] GetEntries()
        {
            return (NativeCallSignature[])Entries.Clone();
        }

        public static bool TryGetByOffset(ulong offset, out NativeCallSignature entry)
        {
            for (int index = 0; index < Entries.Length; index++)
            {
                if (Entries[index].Offset == offset)
                {
                    entry = Entries[index];
                    return true;
                }
            }
            entry = null;
            return false;
        }

        public static bool TryGetByHash(ulong hash, out NativeCallSignature entry)
        {
            for (int index = 0; index < Entries.Length; index++)
            {
                if (Entries[index].Hash.HasValue && Entries[index].Hash.Value == hash)
                {
                    entry = Entries[index];
                    return true;
                }
            }
            entry = null;
            return false;
        }

        public static bool TryGetByName(string name, out NativeCallSignature entry)
        {
            for (int index = 0; index < Entries.Length; index++)
            {
                if (Entries[index].Name != null
                    && string.Equals(Entries[index].Name, name, StringComparison.Ordinal))
                {
                    entry = Entries[index];
                    return true;
                }
            }
            entry = null;
            return false;
        }
    }

    /// <summary>
    /// Explicit aliases for isolated synthetic tests. These carry no title
    /// offsets or hashes; their fixture IDs are understood only by a fixture
    /// service while LocalCompatibility.EnterFixture is active.
    /// </summary>
    public sealed class FixtureNativeSignature
    {
        private readonly NativeArgumentKind[] _arguments;

        internal FixtureNativeSignature(string name, ulong fixtureId,
            NativeArgumentKind[] arguments, Type returnType)
        {
            Name = name;
            FixtureId = fixtureId;
            _arguments = (NativeArgumentKind[])arguments.Clone();
            ReturnType = returnType;
        }

        public string Name { get; private set; }
        public ulong FixtureId { get; private set; }
        public uint ArgumentCount { get { return (uint)_arguments.Length; } }
        public Type ReturnType { get; private set; }
        public bool FixtureOnly { get { return true; } }
        public bool ProductionEnabled { get { return false; } }

        public NativeArgumentKind GetArgumentKind(uint index)
        {
            return index < (uint)_arguments.Length
                ? _arguments[(int)index] : NativeArgumentKind.Unknown;
        }
    }

    public static class FixtureNativeCatalog
    {
        private const ulong FixtureIdBase = 0x534E540000000000UL;
        private static readonly FixtureNativeSignature[] Entries = CreateEntries();

        public static FixtureNativeSignature[] GetEntries()
        {
            return (FixtureNativeSignature[])Entries.Clone();
        }

        public static bool TryGetByName(string name, out FixtureNativeSignature entry)
        {
            for (int index = 0; index < Entries.Length; index++)
            {
                if (string.Equals(Entries[index].Name, name, StringComparison.Ordinal))
                {
                    entry = Entries[index];
                    return true;
                }
            }
            entry = null;
            return false;
        }

        private static FixtureNativeSignature[] CreateEntries()
        {
            return new[]
            {
                new FixtureNativeSignature("SentinelFixtureInt32", FixtureIdBase + 1,
                    new[] { NativeArgumentKind.Int32 }, typeof(int)),
                new FixtureNativeSignature("SentinelFixtureUInt32", FixtureIdBase + 2,
                    new[] { NativeArgumentKind.UInt32 }, typeof(uint)),
                new FixtureNativeSignature("SentinelFixtureSingle", FixtureIdBase + 3,
                    new[] { NativeArgumentKind.Single }, typeof(float)),
                new FixtureNativeSignature("SentinelFixtureBoolean", FixtureIdBase + 4,
                    new[] { NativeArgumentKind.Boolean }, typeof(bool)),
                new FixtureNativeSignature("SentinelFixtureVector3", FixtureIdBase + 5,
                    new[] { NativeArgumentKind.Vector3 }, typeof(Vector3)),
                new FixtureNativeSignature("SentinelFixtureString", FixtureIdBase + 6,
                    new[] { NativeArgumentKind.String }, typeof(string))
            };
        }
    }
}
