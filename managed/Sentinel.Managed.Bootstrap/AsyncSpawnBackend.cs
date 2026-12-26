using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    internal enum AsyncSpawnOperation
    {
        Model = 1,
        Ped = 2,
        Vehicle = 3
    }

    internal struct AsyncSpawnSubmission
    {
        internal AsyncSpawnOperation Operation;
        internal ulong ModelKey;
        internal WorldPositionV1 Position;
        internal float HeadingDegrees;
        internal uint TimeoutMilliseconds;
    }

    internal struct AsyncSpawnObservation
    {
        internal WorldRequestV1 Snapshot;
        internal bool Quiescent;

        internal AsyncSpawnObservation(WorldRequestV1 snapshot, bool quiescent)
        {
            Snapshot = snapshot;
            Quiescent = quiescent;
        }
    }

    // Implementations retain their own work storage after a caller terminal
    // result. Quiescent means that storage and any resulting entity have been
    // accounted for; a cancellation/timeout status alone is not that proof.
    internal interface IAsyncSpawnBackend
    {
        bool IsAvailable { get; }
        AsyncSpawnObservation Submit(AsyncSpawnSubmission submission);
        ModelReadinessV1 GetModelReadiness(ulong modelKey);
        AsyncSpawnObservation Poll(ulong requestId);
        AsyncSpawnObservation Cancel(ulong requestId);
        NativeCallStatus ReleaseModel(ulong modelKey);
        NativeCallStatus PlaceEntity(ulong entityGeneration, ulong entityIssuance,
            WorldPositionV1 position, float headingDegrees);
        NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance,
            uint timeoutMilliseconds);
        NativeCallStatus Close();
    }

    internal interface ILiveAsyncSpawnBackend : IAsyncSpawnBackend
    {
        EntityStateV1 GetEntityState(ulong entityGeneration, ulong entityIssuance);
    }

    internal static class LiveSpawnIdentity
    {
        internal const ulong IssuanceBit = 1UL << 63;
    }

    internal sealed class UnsupportedAsyncSpawnBackend : IAsyncSpawnBackend
    {
        public bool IsAvailable { get { return false; } }

        public AsyncSpawnObservation Submit(AsyncSpawnSubmission submission)
        {
            return new AsyncSpawnObservation(new WorldRequestV1(0, 0,
                RequestStateV1.Failed, NativeCallStatus.Unsupported,
                submission.ModelKey, 0, 0), true);
        }

        public ModelReadinessV1 GetModelReadiness(ulong modelKey)
        {
            return new ModelReadinessV1(modelKey, false, NativeCallStatus.Unsupported);
        }

        public AsyncSpawnObservation Poll(ulong requestId)
        {
            return new AsyncSpawnObservation(new WorldRequestV1(0, 0,
                RequestStateV1.Failed, NativeCallStatus.StaleRequest, 0, 0, 0), true);
        }

        public AsyncSpawnObservation Cancel(ulong requestId)
        {
            return Poll(requestId);
        }

        public NativeCallStatus ReleaseModel(ulong modelKey)
        {
            return NativeCallStatus.Unsupported;
        }

        public NativeCallStatus PlaceEntity(ulong entityGeneration, ulong entityIssuance,
            WorldPositionV1 position, float headingDegrees)
        {
            return NativeCallStatus.Unsupported;
        }

        public NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance,
            uint timeoutMilliseconds)
        {
            return NativeCallStatus.Unsupported;
        }

        public NativeCallStatus Close()
        {
            return NativeCallStatus.Ok;
        }
    }
}
