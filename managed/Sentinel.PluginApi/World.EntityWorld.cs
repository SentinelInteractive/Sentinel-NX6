using System;
using System.Collections.Generic;
using Sentinel.Managed.Contract;

namespace Sentinel
{
    /// <summary>
    /// Optional entity-world companion operations. The companion
    /// <see cref="IEntityWorldServiceV1"/> is discovered from the same bound
    /// <see cref="IWorldServiceV1"/> object; there is no extra context
    /// property and no required method is added to the existing service.
    /// Missing companion returns Unsupported, a locally tombstoned reference
    /// returns StaleRequest, invalid caller input returns InvalidArgument,
    /// a malformed or unknown-status service result returns BadState, and a
    /// thrown companion call returns Fault. Failures carry no payload.
    /// Successful results are cloned (new arrays, copied snapshot values)
    /// before validation, so later mutation of the service's returned object
    /// cannot change what a caller already received. Array row caps are
    /// enforced on locally captured arrays before any clone allocation, and
    /// a successful state has every unadvertised field scrubbed to its
    /// default after validation (unadvertised fields carry no observation).
    /// </summary>
    public sealed partial class World
    {
        private const int MaximumEntityWorldRows = EntityQueryV1.MaximumEntities;

        // Bits 0..19: every named EntityFieldsV1 flag.
        private const uint AllEntityFieldsMask = 0xFFFFFu;

        private IEntityWorldServiceV1 EntityWorldService
        {
            get { return _service as IEntityWorldServiceV1; }
        }

        /// <summary>
        /// Returns a validated, cloned entity state for a host-issued
        /// reference. On failure the result is an empty state whose Snapshot
        /// carries the failure status (InvalidArgument for an invalid
        /// reference, StaleRequest for a locally deleted entity, Unsupported
        /// without the companion, Fault when the companion throws, BadState
        /// for a malformed result, or the service's own empty-failure status).
        /// </summary>
        public EntityStateV1 GetEntityState(EntityRef entity)
        {
            ulong entityGeneration;
            ulong entityIssuance;
            if (!entity.TryGetIdentity(out entityGeneration, out entityIssuance))
            {
                return StateFailure(0, 0, NativeCallStatus.InvalidArgument);
            }
            if (IsTombstoned(entityGeneration, entityIssuance))
            {
                return StateFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.StaleRequest);
            }
            IEntityWorldServiceV1 service = EntityWorldService;
            if (service == null)
            {
                return StateFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.Unsupported);
            }
            EntityStateV1 returned;
            try
            {
                returned = service.GetEntityState(entityGeneration, entityIssuance);
            }
            catch (Exception)
            {
                return StateFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.Fault);
            }
            if (returned == null)
            {
                return StateFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.BadState);
            }
            // Capture both arrays locally and enforce the row cap before
            // allocating any clone, so the check and the clone use the same
            // array references even if the service object is mutated later.
            // An over-cap array is BadState here, never a null clone that a
            // later failure path could accidentally accept.
            EntitySnapshotV1[] capturedRelatedVehicles = returned.RelatedVehicles;
            EntitySnapshotV1[] capturedOccupants = returned.Occupants;
            if ((capturedRelatedVehicles != null
                    && capturedRelatedVehicles.Length > MaximumEntityWorldRows)
                || (capturedOccupants != null
                    && capturedOccupants.Length > MaximumEntityWorldRows))
            {
                return StateFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.BadState);
            }
            // Clone first: the caller owns this copy, including both arrays.
            EntityStateV1 state = CloneState(returned, capturedRelatedVehicles,
                capturedOccupants);
            if (state.Version != EntityStateV1.RecordVersion
                || ((uint)state.Fields & ~AllEntityFieldsMask) != 0)
            {
                return StateFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.BadState);
            }
            EntitySnapshotV1 validated = ValidateEntitySnapshot(state.Snapshot,
                entityGeneration, entityIssuance);
            if (validated.Status != NativeCallStatus.Ok)
            {
                // Only a clean empty service failure preserves its status:
                // no advertised fields, non-null empty arrays, and every
                // scalar/rotation at its default. A payload-bearing failure
                // (or a malformed snapshot ValidateEntitySnapshot reduced
                // to BadState) is BadState. No state payload is reported.
                return StateFailure(entityGeneration, entityIssuance,
                    IsCleanEmptyStateFailure(state) ? validated.Status
                        : NativeCallStatus.BadState);
            }
            if (!IsValidStateFields(state))
            {
                return StateFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.BadState);
            }
            ScrubUnadvertisedFields(state);
            return state;
        }

        /// <summary>
        /// Returns validated, cloned snapshots, at most 4096 rows. Kind None
        /// (0) means all kinds; any other kind filters to that exact kind.
        /// An unknown kind is InvalidArgument before any service contact.
        /// Failures return the failure status with an empty Entities array.
        /// </summary>
        public EntityQueryV1 GetEntities(EntityKindV1 kind)
        {
            if (!IsKnownEntityKind(kind))
            {
                return QueryFailure(NativeCallStatus.InvalidArgument);
            }
            return QueryEntities(kind, false);
        }

        /// <summary>
        /// Returns the player snapshots: 0..2 rows with unique identities, at
        /// most one ped and at most one vehicle, no object rows, and no
        /// vehicle without its ped. An empty Ok result means there is no
        /// player. Failures return the failure status with an empty
        /// Entities array.
        /// </summary>
        public EntityQueryV1 GetPlayerEntities()
        {
            return QueryEntities(EntityKindV1.None, true);
        }

        /// <summary>
        /// Applies one synchronous entity mutation through the companion and
        /// returns its final status. Ok means the (synthetic) service
        /// confirmed the mutation; Fault and TimedOut are uncertain - the
        /// mutation may have started - and are never retried automatically.
        /// The mutation must be bound to <paramref name="entity"/> (Version 1
        /// and the same identity pair), otherwise InvalidArgument is returned
        /// before any service contact. Fields the selected operation does not
        /// use are normalized to zero in the copy sent to the service.
        /// </summary>
        public NativeCallStatus MutateEntity(EntityRef entity, EntityMutationV1 mutation)
        {
            ulong entityGeneration;
            ulong entityIssuance;
            if (!entity.TryGetIdentity(out entityGeneration, out entityIssuance))
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (mutation.Version != EntityMutationV1.RecordVersion
                || mutation.EntityGeneration != entityGeneration
                || mutation.EntityIssuance != entityIssuance)
            {
                return NativeCallStatus.InvalidArgument;
            }
            EntityMutationV1 normalized;
            if (!TryNormalizeMutation(mutation, entityGeneration, entityIssuance,
                out normalized))
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (IsTombstoned(entityGeneration, entityIssuance))
            {
                return NativeCallStatus.StaleRequest;
            }
            IEntityWorldServiceV1 service = EntityWorldService;
            if (service == null)
            {
                return NativeCallStatus.Unsupported;
            }
            NativeCallStatus status;
            try
            {
                status = service.MutateEntity(normalized);
            }
            catch (Exception)
            {
                return NativeCallStatus.Fault;
            }
            return NativeCallStatusInfo.IsKnown(status) ? status : NativeCallStatus.BadState;
        }

        /// <summary>
        /// Converts a validated snapshot back to its opaque reference for
        /// friend assemblies (Sentinel.Rage). Returns EntityRef.Empty for any
        /// snapshot that ValidateEntitySnapshot does not accept as an Ok
        /// observation of its own nonzero identity pair, including Object
        /// snapshots, which the validator now supports. This conversion is
        /// local shape checking only; it proves neither ownership nor life.
        /// </summary>
        internal EntityRef FromSnapshot(EntitySnapshotV1 snapshot)
        {
            EntitySnapshotV1 validated = ValidateEntitySnapshot(snapshot,
                snapshot.EntityGeneration, snapshot.EntityIssuance);
            if (validated.Status != NativeCallStatus.Ok
                || validated.EntityGeneration == 0 || validated.EntityIssuance == 0)
            {
                return EntityRef.Empty;
            }
            return new EntityRef(validated.EntityGeneration, validated.EntityIssuance);
        }

        private EntityQueryV1 QueryEntities(EntityKindV1 kind, bool playerOnly)
        {
            IEntityWorldServiceV1 service = EntityWorldService;
            if (service == null)
            {
                return QueryFailure(NativeCallStatus.Unsupported);
            }
            EntityQueryV1 returned;
            try
            {
                returned = playerOnly ? service.GetPlayerEntities() : service.GetEntities(kind);
            }
            catch (Exception)
            {
                return QueryFailure(NativeCallStatus.Fault);
            }
            if (returned == null)
            {
                return QueryFailure(NativeCallStatus.BadState);
            }
            // Capture the array locally and enforce the row cap before
            // allocating any clone (check and clone use the same reference).
            // Over-cap is BadState here, never a null clone on a failure path.
            EntitySnapshotV1[] capturedEntities = returned.Entities;
            if (capturedEntities != null
                && capturedEntities.Length > MaximumEntityWorldRows)
            {
                return QueryFailure(NativeCallStatus.BadState);
            }
            // Clone first: the caller owns this copy and its Entities array.
            EntityQueryV1 query = CloneQuery(returned, capturedEntities);
            if (query.Version != EntityQueryV1.RecordVersion
                || !NativeCallStatusInfo.IsKnown(query.Status))
            {
                return QueryFailure(NativeCallStatus.BadState);
            }
            if (query.Status != NativeCallStatus.Ok)
            {
                // Failures must be empty; a payload-bearing failure is malformed.
                if (query.Entities == null || query.Entities.Length != 0)
                {
                    return QueryFailure(NativeCallStatus.BadState);
                }
                return QueryFailure(query.Status);
            }
            if (query.Entities == null || query.Entities.Length > MaximumEntityWorldRows)
            {
                return QueryFailure(NativeCallStatus.BadState);
            }
            HashSet<EntityRef> seen = new HashSet<EntityRef>();
            int pedCount = 0;
            int vehicleCount = 0;
            for (int i = 0; i < query.Entities.Length; i++)
            {
                EntitySnapshotV1 row = query.Entities[i];
                if (row.EntityGeneration == 0 || row.EntityIssuance == 0
                    || ValidateEntitySnapshot(row, row.EntityGeneration,
                        row.EntityIssuance).Status != NativeCallStatus.Ok)
                {
                    return QueryFailure(NativeCallStatus.BadState);
                }
                if (playerOnly)
                {
                    if (row.Kind == EntityKindV1.Ped)
                    {
                        pedCount++;
                    }
                    else if (row.Kind == EntityKindV1.Vehicle)
                    {
                        vehicleCount++;
                    }
                    else
                    {
                        return QueryFailure(NativeCallStatus.BadState);
                    }
                }
                else if (kind != EntityKindV1.None && row.Kind != kind)
                {
                    return QueryFailure(NativeCallStatus.BadState);
                }
                if (!seen.Add(new EntityRef(row.EntityGeneration, row.EntityIssuance))
                    || IsTombstoned(row.EntityGeneration, row.EntityIssuance))
                {
                    return QueryFailure(NativeCallStatus.BadState);
                }
            }
            if (playerOnly && (pedCount > 1 || vehicleCount > 1
                || (vehicleCount == 1 && pedCount == 0)))
            {
                // At most one ped and one vehicle, no duplicates, and a
                // player vehicle is only meaningful with its player ped.
                return QueryFailure(NativeCallStatus.BadState);
            }
            return query;
        }

        private bool IsValidStateFields(EntityStateV1 state)
        {
            EntityKindV1 kind = state.Snapshot.Kind;
            EntityFieldsV1 fields = state.Fields;

            // Arrays are never null in a successful state, whichever fields
            // are advertised, and never exceed the query row cap. A ped may
            // relate to at most one vehicle.
            if (state.RelatedVehicles == null || state.Occupants == null
                || state.RelatedVehicles.Length > MaximumEntityWorldRows
                || state.Occupants.Length > MaximumEntityWorldRows
                || state.RelatedVehicles.Length > 1)
            {
                return false;
            }

            EntityFieldsV1 pedOnly = EntityFieldsV1.IsInVehicle
                | EntityFieldsV1.CurrentVehicle | EntityFieldsV1.Gender
                | EntityFieldsV1.IsHuman | EntityFieldsV1.WeaponHash
                | EntityFieldsV1.Armor;
            if ((fields & pedOnly) != EntityFieldsV1.None && kind != EntityKindV1.Ped)
            {
                return false;
            }
            EntityFieldsV1 vehicleOnly = EntityFieldsV1.IsEngineRunning
                | EntityFieldsV1.VehicleClass | EntityFieldsV1.Occupants
                | EntityFieldsV1.Colors;
            if ((fields & vehicleOnly) != EntityFieldsV1.None && kind != EntityKindV1.Vehicle)
            {
                return false;
            }
            if ((fields & EntityFieldsV1.Speed) != EntityFieldsV1.None && kind != EntityKindV1.Vehicle
                && !HasViseStateFields(fields))
            {
                return false;
            }
            if ((fields & EntityFieldsV1.IsFragment) != EntityFieldsV1.None
                && kind != EntityKindV1.Object)
            {
                return false;
            }

            HashSet<EntityRef> seen = new HashSet<EntityRef>();
            if (!RelatedRowsValid(state.RelatedVehicles, EntityKindV1.Vehicle,
                    state.Snapshot.EntityGeneration, state.Snapshot.EntityIssuance, seen)
                || !RelatedRowsValid(state.Occupants, EntityKindV1.Ped,
                    state.Snapshot.EntityGeneration, state.Snapshot.EntityIssuance, seen))
            {
                return false;
            }

            if ((fields & EntityFieldsV1.Rotation) != EntityFieldsV1.None
                && (!WorldPosition.Finite(state.RotationDegrees.X)
                    || !WorldPosition.Finite(state.RotationDegrees.Y)
                    || !WorldPosition.Finite(state.RotationDegrees.Z)))
            {
                return false;
            }
            if ((fields & EntityFieldsV1.Health) != EntityFieldsV1.None && state.Health < 0)
            {
                return false;
            }
            if ((fields & EntityFieldsV1.MaxHealth) != EntityFieldsV1.None && state.MaxHealth < 0)
            {
                return false;
            }
            if ((fields & EntityFieldsV1.Handle) != EntityFieldsV1.None && state.Handle <= 0)
            {
                return false;
            }
            if ((fields & EntityFieldsV1.FullHandle) != EntityFieldsV1.None
                && !TryNormalizeFullHandle(state))
            {
                return false;
            }
            // Gender is validated only when advertised; an unadvertised
            // value carries no observation and is scrubbed after validation.
            if ((fields & EntityFieldsV1.Gender) != EntityFieldsV1.None
                && state.Gender != PedGenderV1.Unknown && state.Gender != PedGenderV1.Male
                && state.Gender != PedGenderV1.Female)
            {
                return false;
            }
            if ((fields & EntityFieldsV1.Armor) != EntityFieldsV1.None && state.Armor < 0)
            {
                return false;
            }
            if ((fields & EntityFieldsV1.Speed) != EntityFieldsV1.None
                && (!WorldPosition.Finite(state.Speed) || state.Speed < 0))
            {
                return false;
            }
            // When both relation halves are advertised they must agree:
            // IsInVehicle is true exactly when a current vehicle is present.
            if ((fields & EntityFieldsV1.CurrentVehicle) != EntityFieldsV1.None
                && (fields & EntityFieldsV1.IsInVehicle) != EntityFieldsV1.None
                && state.IsInVehicle != (state.RelatedVehicles.Length > 0))
            {
                return false;
            }
            return true;
        }

        private static bool TryNormalizeFullHandle(EntityStateV1 state)
        {
            bool hasFullHandle = state.HandleLow != 0 || state.HandleHigh != 0;
            bool hasNativeHandle = state.NativeHandleLow != 0 || state.NativeHandleHigh != 0;
            if (hasFullHandle && hasNativeHandle
                && (state.HandleLow != state.NativeHandleLow || state.HandleHigh != state.NativeHandleHigh))
            {
                return false;
            }

            ulong low = hasFullHandle ? state.HandleLow : state.NativeHandleLow;
            ulong high = hasFullHandle ? state.HandleHigh : state.NativeHandleHigh;
            if ((low == 0 && high == 0) || ((state.Fields & EntityFieldsV1.Handle) != EntityFieldsV1.None
                && (high != 0 || low != (ulong)state.Handle)))
            {
                return false;
            }

            state.HandleLow = state.NativeHandleLow = low;
            state.HandleHigh = state.NativeHandleHigh = high;
            return true;
        }

        private bool HasViseStateFields(EntityFieldsV1 fields)
        {
            if ((fields & ~EntityFieldsV1.FullHandle) != (EntityFieldsV1.Rotation | EntityFieldsV1.Exists
                | EntityFieldsV1.Health | EntityFieldsV1.Speed)) return false;

            IViseWorldServiceV1 vise = _service as IViseWorldServiceV1;
            try { return vise != null && vise.IsViseMode; }
            catch (Exception) { return false; }
        }

        // A service state failure is "empty" only when it carries literally
        // no payload beyond the failure snapshot: no advertised fields,
        // non-null empty relation arrays, zero rotation, and every scalar
        // at its default (including Gender Unknown and Speed 0).
        private static bool IsCleanEmptyStateFailure(EntityStateV1 state)
        {
            return state.Fields == EntityFieldsV1.None
                && state.RelatedVehicles != null && state.RelatedVehicles.Length == 0
                && state.Occupants != null && state.Occupants.Length == 0
                && state.RotationDegrees.X == 0 && state.RotationDegrees.Y == 0
                && state.RotationDegrees.Z == 0
                && state.Health == 0 && state.MaxHealth == 0 && state.Handle == 0
                && state.HandleLow == 0 && state.HandleHigh == 0
                && state.NativeHandleLow == 0 && state.NativeHandleHigh == 0
                && !state.Exists && !state.IsDead && !state.IsInVehicle
                && !state.IsPositionFrozen
                && state.Gender == PedGenderV1.Unknown && !state.IsHuman
                && state.WeaponHash == 0 && state.Armor == 0
                && !state.IsEngineRunning && !state.IsPlane && !state.IsHelicopter
                && !state.IsBike
                && state.PrimaryColor == 0 && state.SecondaryColor == 0
                && state.Speed == 0 && !state.IsFragment;
        }

        // Runs only after the unscrubbed clone has passed IsValidStateFields,
        // so malformed unadvertised relation shapes (wrong kind, duplicates,
        // tombstoned/self rows, over-cap, related-vehicle count) are still
        // BadState rather than masked by scrubbing. A populated but
        // well-shaped unadvertised relation array is replaced with an empty
        // owned array so no unadvertised reference escapes; every other
        // unadvertised scalar is reset to its default, because an
        // unadvertised field is precisely "no observation" (Unsupported if
        // a caller asks for it), never a usable value. Null arrays never
        // reach here: they are rejected during validation.
        private static void ScrubUnadvertisedFields(EntityStateV1 state)
        {
            EntityFieldsV1 fields = state.Fields;
            if ((fields & EntityFieldsV1.Rotation) == EntityFieldsV1.None)
            {
                state.RotationDegrees = new WorldPositionV1();
            }
            if ((fields & EntityFieldsV1.Health) == EntityFieldsV1.None) state.Health = 0;
            if ((fields & EntityFieldsV1.MaxHealth) == EntityFieldsV1.None) state.MaxHealth = 0;
            if ((fields & EntityFieldsV1.Handle) == EntityFieldsV1.None) state.Handle = 0;
            if ((fields & EntityFieldsV1.FullHandle) == EntityFieldsV1.None)
            {
                state.HandleLow = state.NativeHandleLow = 0;
                state.HandleHigh = state.NativeHandleHigh = 0;
            }
            if ((fields & EntityFieldsV1.Exists) == EntityFieldsV1.None) state.Exists = false;
            if ((fields & EntityFieldsV1.IsDead) == EntityFieldsV1.None) state.IsDead = false;
            if ((fields & EntityFieldsV1.IsInVehicle) == EntityFieldsV1.None) state.IsInVehicle = false;
            if ((fields & EntityFieldsV1.CurrentVehicle) == EntityFieldsV1.None)
            {
                state.RelatedVehicles = new EntitySnapshotV1[0];
            }
            if ((fields & EntityFieldsV1.IsPositionFrozen) == EntityFieldsV1.None) state.IsPositionFrozen = false;
            if ((fields & EntityFieldsV1.Gender) == EntityFieldsV1.None) state.Gender = PedGenderV1.Unknown;
            if ((fields & EntityFieldsV1.IsHuman) == EntityFieldsV1.None) state.IsHuman = false;
            if ((fields & EntityFieldsV1.WeaponHash) == EntityFieldsV1.None) state.WeaponHash = 0;
            if ((fields & EntityFieldsV1.Armor) == EntityFieldsV1.None) state.Armor = 0;
            if ((fields & EntityFieldsV1.IsEngineRunning) == EntityFieldsV1.None) state.IsEngineRunning = false;
            if ((fields & EntityFieldsV1.VehicleClass) == EntityFieldsV1.None)
            {
                state.IsPlane = false;
                state.IsHelicopter = false;
                state.IsBike = false;
            }
            if ((fields & EntityFieldsV1.Occupants) == EntityFieldsV1.None)
            {
                state.Occupants = new EntitySnapshotV1[0];
            }
            if ((fields & EntityFieldsV1.Colors) == EntityFieldsV1.None)
            {
                state.PrimaryColor = 0;
                state.SecondaryColor = 0;
            }
            if ((fields & EntityFieldsV1.Speed) == EntityFieldsV1.None) state.Speed = 0;
            if ((fields & EntityFieldsV1.IsFragment) == EntityFieldsV1.None) state.IsFragment = false;
        }

        private bool RelatedRowsValid(EntitySnapshotV1[] rows, EntityKindV1 expectedKind,
            ulong entityGeneration, ulong entityIssuance, HashSet<EntityRef> seen)
        {
            if (rows == null || rows.Length > MaximumEntityWorldRows)
            {
                return false;
            }
            for (int i = 0; i < rows.Length; i++)
            {
                EntitySnapshotV1 row = rows[i];
                if (row.EntityGeneration == 0 || row.EntityIssuance == 0
                    || row.Kind != expectedKind
                    || (row.EntityGeneration == entityGeneration
                        && row.EntityIssuance == entityIssuance)
                    || ValidateEntitySnapshot(row, row.EntityGeneration,
                        row.EntityIssuance).Status != NativeCallStatus.Ok
                    || !seen.Add(new EntityRef(row.EntityGeneration, row.EntityIssuance))
                    || IsTombstoned(row.EntityGeneration, row.EntityIssuance))
                {
                    return false;
                }
            }
            return true;
        }

        private static bool TryNormalizeMutation(EntityMutationV1 mutation,
            ulong entityGeneration, ulong entityIssuance, out EntityMutationV1 normalized)
        {
            normalized = new EntityMutationV1(entityGeneration, entityIssuance, mutation.Kind);
            switch (mutation.Kind)
            {
                case EntityMutationKindV1.SetPosition:
                case EntityMutationKindV1.SetRotation:
                    if (!WorldPosition.Finite(mutation.Vector.X)
                        || !WorldPosition.Finite(mutation.Vector.Y)
                        || !WorldPosition.Finite(mutation.Vector.Z))
                    {
                        return false;
                    }
                    normalized.Vector = mutation.Vector;
                    return true;
                case EntityMutationKindV1.SetHealth:
                    if (mutation.Integer < 0)
                    {
                        return false;
                    }
                    normalized.Integer = mutation.Integer;
                    return true;
                case EntityMutationKindV1.SetModel:
                    if (mutation.ModelKey == 0)
                    {
                        return false;
                    }
                    normalized.ModelKey = mutation.ModelKey;
                    return true;
                case EntityMutationKindV1.TaskWander:
                    // No payload and no duration: Vector, Integer, ModelKey
                    // and Boolean all stay at their normalized zero values.
                    return true;
                case EntityMutationKindV1.TaskStandStill:
                    if (mutation.Integer < 0)
                    {
                        return false;
                    }
                    normalized.Integer = mutation.Integer;
                    return true;
                case EntityMutationKindV1.Kill:
                    return true;
                case EntityMutationKindV1.SetEngineRunning:
                case EntityMutationKindV1.SetPhysicsActive:
                    normalized.Boolean = mutation.Boolean;
                    return true;
                default:
                    return false;
            }
        }

        private bool IsTombstoned(ulong entityGeneration, ulong entityIssuance)
        {
            lock (_deletedEntities)
            {
                return _deletedEntities.Contains(new EntityRef(entityGeneration, entityIssuance));
            }
        }

        private static bool IsKnownEntityKind(EntityKindV1 kind)
        {
            return kind == EntityKindV1.None || kind == EntityKindV1.Ped
                || kind == EntityKindV1.Vehicle || kind == EntityKindV1.Object;
        }

        private static EntityStateV1 StateFailure(ulong entityGeneration,
            ulong entityIssuance, NativeCallStatus status)
        {
            EntityStateV1 state = new EntityStateV1();
            state.Version = EntityStateV1.RecordVersion;
            state.Snapshot = SnapshotFailure(entityGeneration, entityIssuance, status);
            state.Fields = EntityFieldsV1.None;
            state.RelatedVehicles = new EntitySnapshotV1[0];
            state.Occupants = new EntitySnapshotV1[0];
            return state;
        }

        private static EntityQueryV1 QueryFailure(NativeCallStatus status)
        {
            return new EntityQueryV1(status, new EntitySnapshotV1[0]);
        }

        // Callers capture the source array locally and reject over-cap
        // arrays with BadState before calling this; the length is checked
        // again here before allocating so this helper can never allocate an
        // over-cap clone. The null return is therefore only a defensive
        // marker for already-rejected input, never an accepted result:
        // every caller path treats a null cloned array as BadState.
        private static EntitySnapshotV1[] CloneSnapshots(EntitySnapshotV1[] rows)
        {
            if (rows == null || rows.Length > MaximumEntityWorldRows)
            {
                return null;
            }
            EntitySnapshotV1[] copy = new EntitySnapshotV1[rows.Length];
            Array.Copy(rows, copy, rows.Length);
            return copy;
        }

        private static EntityStateV1 CloneState(EntityStateV1 source,
            EntitySnapshotV1[] relatedVehicles, EntitySnapshotV1[] occupants)
        {
            EntityStateV1 copy = new EntityStateV1();
            copy.Version = source.Version;
            copy.Snapshot = source.Snapshot;
            copy.Fields = source.Fields;
            copy.RotationDegrees = source.RotationDegrees;
            copy.Health = source.Health;
            copy.MaxHealth = source.MaxHealth;
            copy.Handle = source.Handle;
            copy.HandleLow = source.HandleLow;
            copy.HandleHigh = source.HandleHigh;
            copy.NativeHandleLow = source.NativeHandleLow;
            copy.NativeHandleHigh = source.NativeHandleHigh;
            copy.Exists = source.Exists;
            copy.IsDead = source.IsDead;
            copy.IsInVehicle = source.IsInVehicle;
            copy.IsPositionFrozen = source.IsPositionFrozen;
            copy.RelatedVehicles = CloneSnapshots(relatedVehicles);
            copy.Gender = source.Gender;
            copy.IsHuman = source.IsHuman;
            copy.WeaponHash = source.WeaponHash;
            copy.Armor = source.Armor;
            copy.IsEngineRunning = source.IsEngineRunning;
            copy.IsPlane = source.IsPlane;
            copy.IsHelicopter = source.IsHelicopter;
            copy.IsBike = source.IsBike;
            copy.Occupants = CloneSnapshots(occupants);
            copy.PrimaryColor = source.PrimaryColor;
            copy.SecondaryColor = source.SecondaryColor;
            copy.Speed = source.Speed;
            copy.IsFragment = source.IsFragment;
            return copy;
        }

        private static EntityQueryV1 CloneQuery(EntityQueryV1 source,
            EntitySnapshotV1[] entities)
        {
            EntityQueryV1 copy = new EntityQueryV1(source.Status, CloneSnapshots(entities));
            copy.Version = source.Version;
            return copy;
        }
    }
}
