using System;
using System.Runtime.InteropServices;

namespace Sentinel.Managed.Contract
{
    /// <summary>Well-known bounds for the checkpoint contract.</summary>
    public static class CheckpointContractV1
    {
        public const int MaximumRecords = 128;
        public const int MaximumNameLength = 128;
        public const float MaximumRadius = 10000f;
    }

    /// <summary>
    /// One bounded checkpoint record in world coordinates supplied by the
    /// caller. Id is host-assigned: creation records carry Id 0 and the
    /// host returns the assigned id separately. Argb is a raw 32-bit
    /// ARGB colour word. Direction is the caller-supplied direction
    /// vector (not a heading and not a projection). Records are copied
    /// by value across the boundary; the name string is immutable and
    /// length-bounded by the host service.
    /// </summary>
    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    public struct CheckpointRecordV1
    {
        public ulong Id;
        public float PositionX;
        public float PositionY;
        public float PositionZ;
        public float Radius;
        public int Argb;
        public float DirectionX;
        public float DirectionY;
        public float DirectionZ;
        public string Name;

        public CheckpointRecordV1(ulong id,
            float positionX, float positionY, float positionZ,
            float radius, int argb,
            float directionX, float directionY, float directionZ,
            string name)
        {
            Id = id;
            PositionX = positionX;
            PositionY = positionY;
            PositionZ = positionZ;
            Radius = radius;
            Argb = argb;
            DirectionX = directionX;
            DirectionY = directionY;
            DirectionZ = directionZ;
            Name = name;
        }

        public CheckpointRecordV1(
            float positionX, float positionY, float positionZ,
            float radius, int argb,
            float directionX, float directionY, float directionZ,
            string name)
            : this(0UL, positionX, positionY, positionZ, radius, argb,
                directionX, directionY, directionZ, name)
        {
        }
    }

    /// <summary>
    /// Optional bounded host record store for checkpoints (at most 128
    /// accepted registrations). Create/update/delete mutate only the
    /// host desired-state record store, immediately; acceptance means
    /// the store accepted the record, not that a visual effect has
    /// been applied or drawn and not that any title checkpoint
    /// exists. Any visual effect is drawn or destroyed solely by the
    /// host's own flush pass over these records, never by these
    /// calls, and Exists/Get report accepted registrations only. A
    /// host without a
    /// real projector source must refuse creation with Unsupported
    /// rather than fabricate a world projection, unless it explicitly
    /// supplies a resident desired-state store: that mode accepts
    /// registrations as desired state only, still emits no marker and
    /// no visual effect without a proven projector/camera source, and
    /// never claims a title checkpoint exists. Every operation
    /// returns a status plus an out reason (null on Ok); on a non-Ok
    /// status out values are zeroed and carry no meaning. Host
    /// implementations must derive from MarshalByRefObject.
    /// </summary>
    public interface ICheckpointServiceV1
    {
        NativeCallStatus CreateCheckpoint(CheckpointRecordV1 record,
            out ulong checkpointId, out string reason);

        NativeCallStatus UpdateCheckpoint(CheckpointRecordV1 record, out string reason);

        NativeCallStatus DeleteCheckpoint(ulong checkpointId, out string reason);

        NativeCallStatus GetCheckpoint(ulong checkpointId,
            out CheckpointRecordV1 record, out string reason);

        NativeCallStatus Exists(ulong checkpointId, out bool exists, out string reason);
    }
}
