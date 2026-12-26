using System;
using System.Runtime.InteropServices;

namespace Sentinel.Managed.Contract
{
    public enum EntityKindV1 : uint
    {
        None = 0,
        Ped = 1,
        Vehicle = 2,
        Object = 3
    }

    /// <summary>
    /// Copied entity observation. This service result is distinct from Rage's
    /// SpawnSnapshot, which contains only the values submitted to a spawn call.
    /// Position and heading semantics are defined by the implementing service.
    /// </summary>
    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    public struct EntitySnapshotV1
    {
        public const uint ByteSize = 64;
        public const uint RecordVersion = 1;

        public uint Size;
        public uint Version;
        public ulong EntityGeneration;
        public ulong EntityIssuance;
        public NativeCallStatus Status;
        public EntityKindV1 Kind;
        public ulong ModelKey;
        public WorldPositionV1 Position;
        public float HeadingDegrees;
        public uint Reserved;

        public EntitySnapshotV1(ulong entityGeneration, ulong entityIssuance,
            NativeCallStatus status)
            : this(entityGeneration, entityIssuance, status, EntityKindV1.None,
                0, new WorldPositionV1(), 0)
        {
        }

        public EntitySnapshotV1(ulong entityGeneration, ulong entityIssuance,
            NativeCallStatus status, EntityKindV1 kind, ulong modelKey,
            WorldPositionV1 position, float headingDegrees)
        {
            Size = ByteSize;
            Version = RecordVersion;
            EntityGeneration = entityGeneration;
            EntityIssuance = entityIssuance;
            Status = status;
            Kind = kind;
            ModelKey = modelKey;
            Position = position;
            HeadingDegrees = headingDegrees;
            Reserved = 0;
        }
    }
}
