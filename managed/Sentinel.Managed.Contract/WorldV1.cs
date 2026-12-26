using System;
using System.Runtime.InteropServices;

namespace Sentinel.Managed.Contract
{
    public enum RequestStateV1 : uint
    {
        Requested = 0,
        Pending = 1,
        Ready = 2,
        Failed = 3,
        TimedOut = 4,
        Cancelled = 5
    }

    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    public struct WorldPositionV1
    {
        public float X;
        public float Y;
        public float Z;

        public WorldPositionV1(float x, float y, float z)
        {
            X = x;
            Y = y;
            Z = z;
        }
    }

    /// <summary>
    /// Copied 64-byte snapshot. RequestId/OwnerGeneration and entity words are
    /// host registry identities, never title references or address encodings.
    /// The host validates owner, session and generation on every operation.
    /// Accepted request IDs are unique across model/ped/vehicle operations.
    /// A Ready spawn requires both entity identities to be nonzero.
    /// </summary>
    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    public struct WorldRequestV1
    {
        public const uint ByteSize = 64;
        public const uint RecordVersion = 1;
        public const uint MaximumTimeoutMilliseconds = NativeCallV1.MaximumTimeoutMilliseconds;
        public const uint MayHaveStartedFlag = 1;

        public uint Size;
        public uint Version;
        public ulong RequestId;
        public ulong OwnerGeneration;
        public RequestStateV1 State;
        public NativeCallStatus Status;
        public ulong ModelKey;
        public ulong EntityGeneration;
        public ulong EntityIssuance;
        public uint Flags;
        public uint Reserved;

        public WorldRequestV1(ulong requestId, ulong ownerGeneration,
            RequestStateV1 state, NativeCallStatus status, ulong modelKey,
            ulong entityGeneration, ulong entityIssuance, bool mayHaveStarted = false)
        {
            Size = ByteSize;
            Version = RecordVersion;
            RequestId = requestId;
            OwnerGeneration = ownerGeneration;
            State = state;
            Status = status;
            ModelKey = modelKey;
            EntityGeneration = entityGeneration;
            EntityIssuance = entityIssuance;
            Flags = mayHaveStarted ? MayHaveStartedFlag : 0;
            Reserved = 0;
        }
    }

    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    public struct ModelReadinessV1
    {
        public const uint ByteSize = 24;
        public const uint RecordVersion = 1;

        public uint Size;
        public uint Version;
        public ulong ModelKey;
        public uint Ready;
        public NativeCallStatus Status;

        public ModelReadinessV1(ulong modelKey, bool ready, NativeCallStatus status)
        {
            Size = ByteSize;
            Version = RecordVersion;
            ModelKey = modelKey;
            Ready = ready ? 1u : 0u;
            Status = status;
        }
    }

    /// <summary>
    /// Optional generation-bound service. Implementations marshal by reference;
    /// all arguments and returned records marshal by value. Tokens are issued
    /// only by the host and cannot select a script context, task or address.
    /// Submission, Poll and Cancel return promptly without waiting for title
    /// completion. Deadlines run from acceptance; polling cannot extend them.
    /// </summary>
    public interface IWorldServiceV1
    {
        WorldRequestV1 RequestModel(ulong modelKey, uint timeoutMilliseconds);
        ModelReadinessV1 GetModelReadiness(ulong modelKey);
        WorldRequestV1 SpawnPed(ulong modelKey, WorldPositionV1 position,
            float headingDegrees, uint timeoutMilliseconds);
        WorldRequestV1 SpawnVehicle(ulong modelKey, WorldPositionV1 position,
            float headingDegrees, uint timeoutMilliseconds);
        WorldRequestV1 Poll(ulong ownerGeneration, ulong requestId);
        WorldRequestV1 Cancel(ulong ownerGeneration, ulong requestId);
    }
}
