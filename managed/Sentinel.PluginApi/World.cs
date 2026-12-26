using System;
using System.Collections.Generic;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel
{
    public struct ModelReadiness
    {
        private readonly ModelKey _model;
        private readonly bool _isReady;
        private readonly NativeCallStatus _status;

        internal ModelReadiness(ModelKey model, bool isReady, NativeCallStatus status)
        {
            _model = model;
            _isReady = isReady;
            _status = status;
        }

        public ModelKey Model { get { return _model; } }
        public bool IsReady { get { return _isReady; } }
        public NativeCallStatus Status { get { return _status; } }
    }

    /// <summary>
    /// Typed asynchronous world operations. An absent backend returns Failed /
    /// Unsupported. Model/task resources and cleanup remain host-owned.
    /// Issuances whose deletion this facade confirms with Ok are tombstoned
    /// for the lifetime of this World instance: a repeat DeleteEntity for
    /// the same reference returns StaleRequest without contacting the
    /// backend. Uncertain statuses are not tombstoned, because they do not
    /// prove that deletion happened (or did not happen).
    /// </summary>
    [Serializable]
    public sealed partial class World
    {
        public const uint DefaultTimeoutMilliseconds = 5000;
        public const uint MaximumTimeoutMilliseconds = WorldRequestV1.MaximumTimeoutMilliseconds;
        private readonly IWorldServiceV1 _service;
        private readonly IEntityLifecycleServiceV1 _lifecycle;
        private readonly IEntitySnapshotServiceV1 _snapshotService;
        private readonly HashSet<EntityRef> _deletedEntities = new HashSet<EntityRef>();
        private World _liveWorld;

        internal World(IWorldServiceV1 service) : this(service, false)
        {
        }

        private World(IWorldServiceV1 service, bool useEntityState)
        {
            _service = service;
            _lifecycle = service as IEntityLifecycleServiceV1;
            _snapshotService = useEntityState ? null : service as IEntitySnapshotServiceV1;
        }

        internal NativeCallStatus GetLiveWorld(out World world)
        {
            world = Volatile.Read(ref _liveWorld);
            if (world != null) return NativeCallStatus.Ok;
            ILiveWorldProviderV1 provider = _service as ILiveWorldProviderV1;
            if (provider == null) return NativeCallStatus.Unsupported;

            IWorldServiceV1 live;
            NativeCallStatus status;
            try { status = provider.GetLiveWorld(out live); }
            catch (Exception) { return NativeCallStatus.Fault; }

            if (status != NativeCallStatus.Ok)
                return live == null && NativeCallStatusInfo.IsKnown(status) ? status : NativeCallStatus.BadState;
            if (object.ReferenceEquals(live, _service) || !(live is MarshalByRefObject)
                || !(live is IEntityWorldServiceV1) || !(live is IEntityLifecycleServiceV1))
                return NativeCallStatus.BadState;

            World candidate = new World(live, true);
            World existing = Interlocked.CompareExchange(ref _liveWorld, candidate, null);
            if (existing != null && !object.ReferenceEquals(existing._service, live))
                return NativeCallStatus.BadState;
            world = existing ?? candidate;
            return NativeCallStatus.Ok;
        }

        internal bool Owns(World world)
        {
            return world != null && (object.ReferenceEquals(this, world)
                || object.ReferenceEquals(Volatile.Read(ref _liveWorld), world));
        }

        public ModelRequest RequestModel(ModelKey model,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            NativeCallStatus status = Check(model, timeoutMilliseconds);
            WorldRequestV1 snapshot = status == NativeCallStatus.Ok
                ? _service.RequestModel(model.Value, timeoutMilliseconds) : Failure(model, status);
            return new ModelRequest(_service, model, snapshot);
        }

        public ModelReadiness GetModelReadiness(ModelKey model)
        {
            NativeCallStatus status = !model.IsValid ? NativeCallStatus.InvalidArgument
                : (_service == null ? NativeCallStatus.Unsupported : NativeCallStatus.Ok);
            if (status != NativeCallStatus.Ok)
            {
                return new ModelReadiness(model, false, status);
            }
            ModelReadinessV1 snapshot = _service.GetModelReadiness(model.Value);
            bool valid = snapshot.Size == ModelReadinessV1.ByteSize
                && snapshot.Version == ModelReadinessV1.RecordVersion
                && snapshot.ModelKey == model.Value && snapshot.Ready <= 1
                && NativeCallStatusInfo.IsKnown(snapshot.Status)
                && (snapshot.Status == NativeCallStatus.Ok || snapshot.Ready == 0);
            return new ModelReadiness(model, valid && snapshot.Ready == 1,
                valid ? snapshot.Status : NativeCallStatus.BadState);
        }

        public SpawnRequest SpawnPed(ModelKey model, WorldPosition position,
            float headingDegrees, uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            NativeCallStatus status = CheckSpawn(model, position, headingDegrees, timeoutMilliseconds);
            WorldRequestV1 snapshot = status == NativeCallStatus.Ok
                ? _service.SpawnPed(model.Value, position.ToContract(), headingDegrees, timeoutMilliseconds)
                : Failure(model, status);
            return new SpawnRequest(_service, model, snapshot);
        }

        public SpawnRequest SpawnVehicle(ModelKey model, WorldPosition position,
            float headingDegrees, uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            NativeCallStatus status = CheckSpawn(model, position, headingDegrees, timeoutMilliseconds);
            WorldRequestV1 snapshot = status == NativeCallStatus.Ok
                ? _service.SpawnVehicle(model.Value, position.ToContract(), headingDegrees, timeoutMilliseconds)
                : Failure(model, status);
            return new SpawnRequest(_service, model, snapshot);
        }

        public NativeCallStatus DeleteEntity(EntityRef entity,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            ulong entityGeneration;
            ulong entityIssuance;
            // Argument validation precedes the tombstone check and any
            // service contact, so an invalid replay still fails locally
            // with InvalidArgument rather than StaleRequest.
            if (!entity.TryGetIdentity(out entityGeneration, out entityIssuance)
                || !IsValidTimeout(timeoutMilliseconds))
            {
                return NativeCallStatus.InvalidArgument;
            }
            lock (_deletedEntities)
            {
                if (_deletedEntities.Contains(entity))
                {
                    return NativeCallStatus.StaleRequest;
                }
            }
            if (_lifecycle == null)
            {
                return NativeCallStatus.Unsupported;
            }
            // Host admission serializes deletion. Never hold the facade's
            // tombstone monitor while a host callback can reenter this World.
            NativeCallStatus status = _lifecycle.DeleteEntity(entityGeneration,
                entityIssuance, timeoutMilliseconds);
            if (!NativeCallStatusInfo.IsKnown(status))
            {
                status = NativeCallStatus.BadState;
            }
            if (status == NativeCallStatus.Ok)
            {
                lock (_deletedEntities)
                {
                    _deletedEntities.Add(entity);
                }
            }
            return status;
        }

        /// <summary>Returns a copied observation for a host-issued entity reference.</summary>
        public EntitySnapshotV1 GetEntity(EntityRef entity)
        {
            ulong entityGeneration;
            ulong entityIssuance;
            if (!entity.TryGetIdentity(out entityGeneration, out entityIssuance))
            {
                return SnapshotFailure(0, 0, NativeCallStatus.InvalidArgument);
            }
            lock (_deletedEntities)
            {
                if (_deletedEntities.Contains(entity))
                {
                    return SnapshotFailure(entityGeneration, entityIssuance,
                        NativeCallStatus.StaleRequest);
                }
            }
            if (_snapshotService == null)
            {
                // Fall back to the entity-world companion alone: its validated
                // cloned Snapshot (GetEntityState validates the snapshot
                // directly and never recurses into GetEntity) is enough for
                // Position/Model readers. Its failures arrive scrubbed.
                if (EntityWorldService == null)
                {
                    return SnapshotFailure(entityGeneration, entityIssuance,
                        NativeCallStatus.Unsupported);
                }
                EntityStateV1 state = GetEntityState(entity);
                return ValidateEntitySnapshot(state.Snapshot, entityGeneration,
                    entityIssuance);
            }
            EntitySnapshotV1 snapshot = _snapshotService.GetEntitySnapshot(
                entityGeneration, entityIssuance);
            return ValidateEntitySnapshot(snapshot, entityGeneration, entityIssuance);
        }

        public bool TryGetEntitySnapshot(EntityRef entity, out EntitySnapshotV1 snapshot)
        {
            snapshot = GetEntity(entity);
            return snapshot.Status == NativeCallStatus.Ok;
        }

        private NativeCallStatus Check(ModelKey model, uint timeoutMilliseconds)
        {
            if (!model.IsValid || !IsValidTimeout(timeoutMilliseconds))
            {
                return NativeCallStatus.InvalidArgument;
            }
            return _service == null ? NativeCallStatus.Unsupported : NativeCallStatus.Ok;
        }

        private NativeCallStatus CheckSpawn(ModelKey model, WorldPosition position,
            float headingDegrees, uint timeoutMilliseconds)
        {
            if (!IsValidSpawn(model, position, headingDegrees, timeoutMilliseconds))
                return NativeCallStatus.InvalidArgument;
            return _service == null ? NativeCallStatus.Unsupported : NativeCallStatus.Ok;
        }

        internal static bool IsValidSpawn(ModelKey model, WorldPosition position,
            float headingDegrees, uint timeoutMilliseconds)
        {
            return model.IsValid && position.IsFinite && WorldPosition.Finite(headingDegrees)
                && IsValidTimeout(timeoutMilliseconds);
        }

        private static bool IsValidTimeout(uint timeoutMilliseconds)
        {
            return timeoutMilliseconds > 0 && timeoutMilliseconds <= MaximumTimeoutMilliseconds;
        }

        internal static WorldRequestV1 Failure(ModelKey model, NativeCallStatus status)
        {
            return new WorldRequestV1(0, 0, RequestStateV1.Failed, status, model.Value, 0, 0);
        }

        private static EntitySnapshotV1 ValidateEntitySnapshot(EntitySnapshotV1 snapshot,
            ulong entityGeneration, ulong entityIssuance)
        {
            bool headerValid = snapshot.Size == EntitySnapshotV1.ByteSize
                && snapshot.Version == EntitySnapshotV1.RecordVersion
                && snapshot.EntityGeneration == entityGeneration
                && snapshot.EntityIssuance == entityIssuance
                && snapshot.Reserved == 0
                && NativeCallStatusInfo.IsKnown(snapshot.Status);
            if (!headerValid)
            {
                return SnapshotFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.BadState);
            }

            if (snapshot.Status != NativeCallStatus.Ok)
            {
                bool emptyPayload = snapshot.Kind == EntityKindV1.None
                    && snapshot.ModelKey == 0
                    && snapshot.Position.X == 0 && snapshot.Position.Y == 0
                    && snapshot.Position.Z == 0 && snapshot.HeadingDegrees == 0;
                return emptyPayload ? snapshot : SnapshotFailure(entityGeneration,
                    entityIssuance, NativeCallStatus.BadState);
            }

            bool validKind = snapshot.Kind == EntityKindV1.Ped
                || snapshot.Kind == EntityKindV1.Vehicle
                || snapshot.Kind == EntityKindV1.Object;
            bool validPayload = validKind && snapshot.ModelKey != 0
                && WorldPosition.Finite(snapshot.Position.X)
                && WorldPosition.Finite(snapshot.Position.Y)
                && WorldPosition.Finite(snapshot.Position.Z)
                && WorldPosition.Finite(snapshot.HeadingDegrees);
            return validPayload ? snapshot : SnapshotFailure(entityGeneration,
                entityIssuance, NativeCallStatus.BadState);
        }

        private static EntitySnapshotV1 SnapshotFailure(ulong entityGeneration,
            ulong entityIssuance, NativeCallStatus status)
        {
            return new EntitySnapshotV1(entityGeneration, entityIssuance, status);
        }
    }
}
