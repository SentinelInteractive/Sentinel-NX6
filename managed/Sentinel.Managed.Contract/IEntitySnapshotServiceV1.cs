namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Optional companion implemented beside IWorldServiceV1. It resolves the
    /// complete host-issued identity pair and returns owned copied values. An
    /// absent companion means entity snapshots are Unsupported.
    /// </summary>
    public interface IEntitySnapshotServiceV1
    {
        EntitySnapshotV1 GetEntitySnapshot(ulong entityGeneration, ulong entityIssuance);
    }
}
