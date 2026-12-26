using System;
using System.Collections.Generic;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Generation-bound adapter from the HostApiV4 world callbacks
    // (HostWorldCallbacks) to the managed entity-world companions.
    // One adapter instance owns exactly one host world owner, opened
    // in the constructor. It is a MarshalByRefObject like the other
    // generation-bound services in this assembly, so the callbacks
    // and the identity mapping stay in the domain that owns the
    // rooted host function pointers while companions are reached
    // by reference.
    //
    // Identity mapping: externally every entity pair is
    // (managedGeneration, wireIssuance). The managed generation is
    // the generation supplied to the constructor, never the wire
    // owner generation. The wire owner generation, wire entity id,
    // and full wire issuance triple are kept only here, in a
    // dictionary keyed by issuance. No mapping is minted for a
    // single-entity snapshot/mutation/delete: those resolve the
    // exact dictionary entry or return StaleRequest without a host
    // call. GetEntities enumeration stamps mappings for every
    // returned entity, and a ped's resolved current vehicle is
    // stamped when its host snapshot is taken for GetEntityState.
    // The wire entity id is never exposed as a managed Handle:
    // Handle is never advertised.
    //
    // Admission order is consistent across operations: local
    // argument validation first (zero identity or an invalid
    // payload/kind is InvalidArgument, a foreign managed
    // generation is StaleRequest), then the sealed check (closing
    // or closed is BadState, checked before waiting on the gate
    // and again inside it), then the creation status if opening
    // the host owner failed, then exact mapping resolution
    // (unknown issuance is StaleRequest without a host call).
    //
    // Every host call is made while holding _gate, so at most one
    // host world call is in flight for this owner and TryClose can
    // observe that instead of closing underneath an active call.
    // Ordinary exceptions from host calls or mapping/conversion
    // are Fault. Host statuses map numerically (see MapWireStatus);
    // an unknown raw status is BadState. There are no retries here:
    // a Fault from a mutation is final for this call and the caller
    // must not assume the mutation did not start. VISE callers poll
    // the host's heading transaction only after NotReady.
    internal sealed class HostWorldServiceAdapter : MarshalByRefObject,
        IEntityWorldServiceV1, IEntitySnapshotServiceV1,
        IEntityLifecycleServiceV1, IEntityColorsServiceV1, IViseWorldServiceV1, IDisposable
    {
        private const uint KindAll = 0;
        private const uint KindPed = 1;
        private const uint KindVehicle = 2;
        private const uint KindObject = 3;

        private const uint WireSetPosition = 1;
        private const uint WireSetRotation = 2;
        private const uint WireSetHealth = 3;
        private const uint WireSetModel = 4;
        private const uint WireSetEngineRunning = 5;
        private const uint WireSetColors = 6;
        private const uint WireSetPhysicsActive = 7;
        private const uint WireDelete = 8;
        private const uint WireVerifyPlayerPedHeading = 9;

        private readonly object _gate = new object();
        private readonly ulong _managedGeneration;
        private readonly HostWorldCallbacks _callbacks;
        private readonly NativeCallStatus _creationStatus;
        private readonly bool _viseMode;
        private readonly Dictionary<ulong, WorldEntityRefNative> _refByIssuance =
            new Dictionary<ulong, WorldEntityRefNative>();
        private readonly HashSet<ulong> _visePedIssuances = new HashSet<ulong>();

        private WorldOwnerNative _owner;
        private bool _hostOwnerOpen;
        // True only after TryClose has confirmed the host owner
        // closed (Ok or StaleReference) or after TryClose found no
        // host owner to close. A failed host close leaves this
        // false and _hostOwnerOpen true so a later TryClose retry
        // still owns the obligation.
        private bool _closed;
        private int _closing;

        // Opens the host owner without throwing for an ordinary
        // failure: a zero managed generation, a null callback set,
        // a host refusal, a host exception, or a malformed owner
        // record are reported through CreationStatus and make no
        // mapping usable. If the host reported success (or a call
        // threw after the host may have registered an owner) but
        // the returned record is unusable, a best-effort close of
        // the returned id/generation pair is attempted so a
        // discarded adapter does not knowingly leak a live owner.
        internal HostWorldServiceAdapter(ulong managedGeneration, HostWorldCallbacks callbacks,
            bool viseMode = false)
        {
            _managedGeneration = managedGeneration;
            _callbacks = callbacks;
            _viseMode = viseMode;
            _owner = WorldOwnerNative.Initialized();
            _hostOwnerOpen = false;
            _closed = false;
            _closing = 0;

            if (managedGeneration == 0)
            {
                _creationStatus = NativeCallStatus.InvalidArgument;
                return;
            }
            if (callbacks == null)
            {
                _creationStatus = NativeCallStatus.Unsupported;
                return;
            }

            WorldOwnerNative opened = WorldOwnerNative.Initialized();
            int raw;
            try
            {
                raw = callbacks.Open(out opened);
            }
            catch (Exception)
            {
                _creationStatus = NativeCallStatus.Fault;
                TryCleanupOpenedOwner(opened);
                return;
            }
            NativeCallStatus mapped = MapWireStatus(raw);
            if (mapped != NativeCallStatus.Ok)
            {
                _creationStatus = mapped;
                return;
            }
            if (!IsValidOwner(opened))
            {
                _creationStatus = NativeCallStatus.BadState;
                TryCleanupOpenedOwner(opened);
                return;
            }
            _owner = opened;
            _hostOwnerOpen = true;
            _creationStatus = NativeCallStatus.Ok;
        }

        // Ok only when a usable host owner was opened. Callers that
        // install the adapter anyway get CreationStatus from every
        // operation until TryClose seals the adapter.
        public NativeCallStatus CreationStatus
        {
            get { return _creationStatus; }
        }

        public bool IsViseMode { get { return _viseMode; } }

        private uint EntityRecordVersion
        {
            get { return _viseMode ? WorldEntityNative.ViseRecordVersion : WorldEntityNative.RecordVersion; }
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        // Seals local admission only. This never blocks and never
        // touches the host: it is safe to call under a session gate
        // while a host call is stalled on another thread. Getters
        // and mutations observe the flag before waiting on _gate
        // and again inside it, so no new host call starts after
        // this point even if TryClose has not run yet.
        public void BeginClose()
        {
            Interlocked.Exchange(ref _closing, 1);
        }

        // Attempts the host-owner close without ever blocking on an
        // active host call. If another thread holds the gate (or
        // this thread reentered from inside an operation), returns
        // NotReady and the caller retries later. The host owner is
        // closed and this adapter marked closed only on a host Ok
        // or StaleReference (already gone, including a globally
        // sealed host service); any other host status or exception
        // returns that mapped status/Fault, leaves the obligation
        // intact, and a later TryClose calls Close again. With no
        // host owner open (creation failed) there is nothing to
        // close, so this marks the adapter closed and returns Ok.
        internal NativeCallStatus TryClose()
        {
            BeginClose();
            if (Monitor.IsEntered(_gate))
            {
                return NativeCallStatus.NotReady;
            }
            if (!Monitor.TryEnter(_gate))
            {
                return NativeCallStatus.NotReady;
            }
            try
            {
                if (_closed)
                {
                    return NativeCallStatus.Ok;
                }
                if (!_hostOwnerOpen)
                {
                    _closed = true;
                    return NativeCallStatus.Ok;
                }
                int raw;
                try
                {
                    raw = _callbacks.Close(_owner);
                }
                catch (Exception)
                {
                    return NativeCallStatus.Fault;
                }
                NativeCallStatus mapped = MapWireStatus(raw);
                if (mapped == NativeCallStatus.Ok
                    || mapped == NativeCallStatus.StaleRequest)
                {
                    _closed = true;
                    _hostOwnerOpen = false;
                    _refByIssuance.Clear();
                    _visePedIssuances.Clear();
                    return NativeCallStatus.Ok;
                }
                return mapped;
            }
            finally
            {
                Monitor.Exit(_gate);
            }
        }

        // Nonblocking best-effort close: identical to TryClose, so
        // a busy gate leaves the close obligation for the owning
        // session's retry loop rather than waiting here.
        public void Dispose()
        {
            TryClose();
        }

        public EntitySnapshotV1 GetEntitySnapshot(ulong entityGeneration, ulong entityIssuance)
        {
            if (entityGeneration == 0 || entityIssuance == 0)
            {
                return SnapshotFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.InvalidArgument);
            }
            if (entityGeneration != _managedGeneration)
            {
                return SnapshotFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.StaleRequest);
            }
            if (IsClosingFast())
            {
                return SnapshotFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.BadState);
            }
            lock (_gate)
            {
                try
                {
                    NativeCallStatus admission = AdmissionLocked();
                    if (admission != NativeCallStatus.Ok)
                    {
                        return SnapshotFailure(entityGeneration, entityIssuance, admission);
                    }
                    WorldEntityRefNative wireRef;
                    if (!TryResolveLocked(entityIssuance, out wireRef))
                    {
                        return SnapshotFailure(entityGeneration, entityIssuance,
                            NativeCallStatus.StaleRequest);
                    }
                    WorldEntityNative wire;
                    int raw = _callbacks.Snapshot(_owner, wireRef, out wire, EntityRecordVersion);
                    NativeCallStatus mapped = MapWireStatus(raw);
                    if (mapped != NativeCallStatus.Ok)
                    {
                        return SnapshotFailure(entityGeneration, entityIssuance, mapped);
                    }
                    if (!IsValidEntityRecord(wire) || !WireMatchesRef(wire, wireRef))
                    {
                        return SnapshotFailure(entityGeneration, entityIssuance,
                            NativeCallStatus.BadState);
                    }
                    return ToManagedSnapshot(wire);
                }
                catch (Exception)
                {
                    return SnapshotFailure(entityGeneration, entityIssuance,
                        NativeCallStatus.Fault);
                }
            }
        }

        public EntityStateV1 GetEntityState(ulong entityGeneration, ulong entityIssuance)
        {
            if (entityGeneration == 0 || entityIssuance == 0)
            {
                return StateFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.InvalidArgument);
            }
            if (entityGeneration != _managedGeneration)
            {
                return StateFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.StaleRequest);
            }
            if (IsClosingFast())
            {
                return StateFailure(entityGeneration, entityIssuance,
                    NativeCallStatus.BadState);
            }
            lock (_gate)
            {
                try
                {
                    NativeCallStatus admission = AdmissionLocked();
                    if (admission != NativeCallStatus.Ok)
                    {
                        return StateFailure(entityGeneration, entityIssuance, admission);
                    }
                    WorldEntityRefNative wireRef;
                    if (!TryResolveLocked(entityIssuance, out wireRef))
                    {
                        return StateFailure(entityGeneration, entityIssuance,
                            NativeCallStatus.StaleRequest);
                    }
                    WorldEntityNative wire;
                    int raw = _callbacks.Snapshot(_owner, wireRef, out wire, EntityRecordVersion);
                    NativeCallStatus mapped = MapWireStatus(raw);
                    if (mapped != NativeCallStatus.Ok)
                    {
                        return StateFailure(entityGeneration, entityIssuance, mapped);
                    }
                    if (!IsValidEntityRecord(wire) || !WireMatchesRef(wire, wireRef))
                    {
                        return StateFailure(entityGeneration, entityIssuance,
                            NativeCallStatus.BadState);
                    }

                    EntitySnapshotV1[] relatedVehicles = new EntitySnapshotV1[0];
                    if (!_viseMode && wire.Kind == KindPed && wire.InVehicle == 1)
                    {
                        // IsValidEntityRecord has already proven the
                        // relation exact: nonzero vehicle id other
                        // than the ped itself, owner generation, and
                        // nonzero issuance. Resolve it through its
                        // own host snapshot and stamp its mapping.
                        WorldEntityRefNative vehicleRef = WorldEntityRefNative.Create(
                            wire.VehicleId, wire.VehicleGeneration, wire.VehicleIssuance);
                        WorldEntityNative vehicleWire;
                        int vehicleRaw = _callbacks.Snapshot(_owner, vehicleRef,
                            out vehicleWire);
                        NativeCallStatus vehicleMapped = MapWireStatus(vehicleRaw);
                        if (vehicleMapped != NativeCallStatus.Ok)
                        {
                            return StateFailure(entityGeneration, entityIssuance,
                                vehicleMapped);
                        }
                        if (!IsValidEntityRecord(vehicleWire)
                            || vehicleWire.Kind != KindVehicle
                            || !WireMatchesRef(vehicleWire, vehicleRef))
                        {
                            return StateFailure(entityGeneration, entityIssuance,
                                NativeCallStatus.BadState);
                        }
                        WorldEntityRefNative existing;
                        if (_refByIssuance.TryGetValue(vehicleWire.Issuance, out existing))
                        {
                            if (!RefsEqual(existing, vehicleRef))
                            {
                                return StateFailure(entityGeneration, entityIssuance,
                                    NativeCallStatus.BadState);
                            }
                        }
                        else
                        {
                            _refByIssuance.Add(vehicleWire.Issuance, vehicleRef);
                        }
                        relatedVehicles = new EntitySnapshotV1[]
                        {
                            ToManagedSnapshot(vehicleWire)
                        };
                    }
                    return BuildState(wire, relatedVehicles);
                }
                catch (Exception)
                {
                    return StateFailure(entityGeneration, entityIssuance,
                        NativeCallStatus.Fault);
                }
            }
        }

        public EntityQueryV1 GetEntities(EntityKindV1 kind)
        {
            return GetEntities(kind, false);
        }

        private EntityQueryV1 GetEntities(EntityKindV1 kind, bool playerOnly)
        {
            if (kind != EntityKindV1.None && kind != EntityKindV1.Ped
                && kind != EntityKindV1.Vehicle && kind != EntityKindV1.Object)
            {
                return QueryFailure(NativeCallStatus.InvalidArgument);
            }
            if (IsClosingFast())
            {
                return QueryFailure(NativeCallStatus.BadState);
            }
            lock (_gate)
            {
                try
                {
                    NativeCallStatus admission = AdmissionLocked();
                    if (admission != NativeCallStatus.Ok)
                    {
                        return QueryFailure(admission);
                    }

                    uint wireKind = (uint)kind;
                    List<WorldEntityNative> collected = new List<WorldEntityNative>();
                    HashSet<ulong> seenIssuances = new HashSet<ulong>();
                    WorldEntityNative[] buffer =
                        new WorldEntityNative[HostWorldCallbacks.QueryPageCapacity];

                    uint expectedTotal = 0;
                    bool totalKnown = false;
                    uint offset = 0;
                    ulong previousId = 0;
                    bool hasPrevious = false;

                    while (true)
                    {
                        WorldQueryNative query = WorldQueryNative.Initialized(wireKind,
                            offset, HostWorldCallbacks.QueryPageCapacity);
                        if (_viseMode) query.Version = WorldQueryNative.ViseRecordVersion;
                        uint total;
                        uint written;
                        int raw = _callbacks.Entities(_owner, query, buffer,
                            out total, out written);
                        NativeCallStatus mapped = MapWireStatus(raw);
                        if (mapped != NativeCallStatus.Ok)
                        {
                            return QueryFailure(mapped);
                        }
                        if (total > HostWorldCallbacks.MaximumEntities)
                        {
                            return QueryFailure(NativeCallStatus.BadState);
                        }
                        if (!totalKnown)
                        {
                            expectedTotal = total;
                            totalKnown = true;
                        }
                        else if (total != expectedTotal)
                        {
                            return QueryFailure(NativeCallStatus.BadState);
                        }
                        if (written > HostWorldCallbacks.QueryPageCapacity
                            || written > (uint)buffer.Length)
                        {
                            return QueryFailure(NativeCallStatus.BadState);
                        }
                        if (offset + written > expectedTotal)
                        {
                            return QueryFailure(NativeCallStatus.BadState);
                        }
                        if (playerOnly && expectedTotal > 1)
                        {
                            return QueryFailure(NativeCallStatus.BadState);
                        }
                        if (written == 0)
                        {
                            if (offset != expectedTotal)
                            {
                                return QueryFailure(NativeCallStatus.BadState);
                            }
                            break;
                        }
                        for (uint i = 0; i < written; i++)
                        {
                            WorldEntityNative wire = buffer[i];
                            if (!IsValidEntityRecord(wire))
                            {
                                return QueryFailure(NativeCallStatus.BadState);
                            }
                            if (wireKind != KindAll && wire.Kind != wireKind)
                            {
                                return QueryFailure(NativeCallStatus.BadState);
                            }
                            if (hasPrevious && wire.Id <= previousId)
                            {
                                return QueryFailure(NativeCallStatus.BadState);
                            }
                            previousId = wire.Id;
                            hasPrevious = true;
                            if (!seenIssuances.Add(wire.Issuance))
                            {
                                return QueryFailure(NativeCallStatus.BadState);
                            }
                            collected.Add(wire);
                        }
                        offset += written;
                        if (offset >= expectedTotal)
                        {
                            break;
                        }
                    }

                    if (collected.Count != (int)expectedTotal)
                    {
                        return QueryFailure(NativeCallStatus.BadState);
                    }

                    // Stamp the whole validated batch only after
                    // every page agreed: a conflicting pre-existing
                    // issuance mapping rejects the query and stamps
                    // nothing new.
                    for (int i = 0; i < collected.Count; i++)
                    {
                        WorldEntityRefNative stamped = WireRefFromEntity(collected[i]);
                        WorldEntityRefNative existing;
                        if (_refByIssuance.TryGetValue(stamped.Issuance, out existing)
                            && !RefsEqual(existing, stamped))
                        {
                            return QueryFailure(NativeCallStatus.BadState);
                        }
                    }
                    for (int i = 0; i < collected.Count; i++)
                    {
                        WorldEntityRefNative stamped = WireRefFromEntity(collected[i]);
                        if (!_refByIssuance.ContainsKey(stamped.Issuance))
                        {
                            _refByIssuance.Add(stamped.Issuance, stamped);
                        }
                        if (_viseMode && collected[i].Kind == KindPed)
                        {
                            _visePedIssuances.Add(stamped.Issuance);
                        }
                    }

                    EntitySnapshotV1[] result = new EntitySnapshotV1[collected.Count];
                    for (int i = 0; i < collected.Count; i++)
                    {
                        result[i] = ToManagedSnapshot(collected[i]);
                    }
                    return new EntityQueryV1(NativeCallStatus.Ok, result);
                }
                catch (Exception)
                {
                    return QueryFailure(NativeCallStatus.Fault);
                }
            }
        }

        public EntityQueryV1 GetPlayerEntities()
        {
            if (_viseMode)
            {
                // VISE returns only the ped captured by PlayerPedId, or an empty result for observed absence.
                // No nearby vehicle is represented as the player's current vehicle.
                return GetEntities(EntityKindV1.Ped, true);
            }
            if (IsClosingFast())
            {
                return QueryFailure(NativeCallStatus.BadState);
            }
            lock (_gate)
            {
                try
                {
                    NativeCallStatus admission = AdmissionLocked();
                    if (admission != NativeCallStatus.Ok)
                    {
                        return QueryFailure(admission);
                    }
                    return QueryFailure(NativeCallStatus.Unsupported);
                }
                catch (Exception)
                {
                    return QueryFailure(NativeCallStatus.Fault);
                }
            }
        }

        public NativeCallStatus MutateEntity(EntityMutationV1 mutation)
        {
            if (mutation.Version != EntityMutationV1.RecordVersion
                || !Enum.IsDefined(typeof(EntityMutationKindV1), mutation.Kind))
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (mutation.EntityGeneration == 0 || mutation.EntityIssuance == 0)
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (mutation.EntityGeneration != _managedGeneration)
            {
                return NativeCallStatus.StaleRequest;
            }
            // Payload validation mirrors the wire shape rules and
            // runs before mapping resolution. TaskWander/Kill carry
            // no payload; TaskStandStill carries a nonnegative
            // duration (validated here, then reported Unsupported
            // below like the other task operations).
            switch (mutation.Kind)
            {
                case EntityMutationKindV1.SetPosition:
                case EntityMutationKindV1.SetRotation:
                    if (!Finite(mutation.Vector.X) || !Finite(mutation.Vector.Y)
                        || !Finite(mutation.Vector.Z))
                    {
                        return NativeCallStatus.InvalidArgument;
                    }
                    break;
                case EntityMutationKindV1.SetHealth:
                    if (!ExactWireHealth(mutation.Integer))
                    {
                        return NativeCallStatus.InvalidArgument;
                    }
                    break;
                case EntityMutationKindV1.SetModel:
                    if (mutation.ModelKey == 0)
                    {
                        return NativeCallStatus.InvalidArgument;
                    }
                    break;
                case EntityMutationKindV1.TaskStandStill:
                    if (mutation.Integer < 0)
                    {
                        return NativeCallStatus.InvalidArgument;
                    }
                    break;
                case EntityMutationKindV1.TaskWander:
                case EntityMutationKindV1.Kill:
                case EntityMutationKindV1.SetEngineRunning:
                case EntityMutationKindV1.SetPhysicsActive:
                    break;
                default:
                    return NativeCallStatus.InvalidArgument;
            }
            if (IsClosingFast())
            {
                return NativeCallStatus.BadState;
            }
            lock (_gate)
            {
                try
                {
                    NativeCallStatus admission = AdmissionLocked();
                    if (admission != NativeCallStatus.Ok)
                    {
                        return admission;
                    }
                    WorldEntityRefNative wireRef;
                    if (!TryResolveLocked(mutation.EntityIssuance, out wireRef))
                    {
                        return NativeCallStatus.StaleRequest;
                    }

                    uint wireOperation;
                    WorldMutationNative wireMutation = WorldMutationNative.Initialized(
                        wireRef, 0);
                    switch (mutation.Kind)
                    {
                        case EntityMutationKindV1.SetPosition:
                            wireOperation = WireSetPosition;
                            wireMutation.Value0 = FloatToBits(mutation.Vector.X);
                            wireMutation.Value1 = FloatToBits(mutation.Vector.Y);
                            wireMutation.Value2 = FloatToBits(mutation.Vector.Z);
                            break;
                        case EntityMutationKindV1.SetRotation:
                            wireOperation = WireSetRotation;
                            wireMutation.Value0 = FloatToBits(mutation.Vector.X);
                            wireMutation.Value1 = FloatToBits(mutation.Vector.Y);
                            wireMutation.Value2 = FloatToBits(mutation.Vector.Z);
                            break;
                        case EntityMutationKindV1.SetHealth:
                            wireOperation = WireSetHealth;
                            wireMutation.Value0 = FloatToBits((float)mutation.Integer);
                            break;
                        case EntityMutationKindV1.SetModel:
                            wireOperation = WireSetModel;
                            wireMutation.Value0 = unchecked((uint)mutation.ModelKey);
                            wireMutation.Value1 = unchecked((uint)(mutation.ModelKey >> 32));
                            break;
                        case EntityMutationKindV1.SetEngineRunning:
                            wireOperation = WireSetEngineRunning;
                            wireMutation.Value0 = mutation.Boolean ? 1u : 0u;
                            break;
                        case EntityMutationKindV1.SetPhysicsActive:
                            wireOperation = WireSetPhysicsActive;
                            wireMutation.Value0 = mutation.Boolean ? 1u : 0u;
                            break;
                        case EntityMutationKindV1.TaskWander:
                        case EntityMutationKindV1.TaskStandStill:
                        case EntityMutationKindV1.Kill:
                            return NativeCallStatus.Unsupported;
                        default:
                            return NativeCallStatus.InvalidArgument;
                    }
                    wireMutation.Operation = wireOperation;
                    int raw = _callbacks.Mutate(_owner, wireMutation);
                    return MapWireStatus(raw);
                }
                catch (Exception)
                {
                    return NativeCallStatus.Fault;
                }
            }
        }

        public NativeCallStatus VerifyPlayerPedHeading(ulong entityGeneration, ulong entityIssuance)
        {
            if (entityGeneration == 0 || entityIssuance == 0)
                return NativeCallStatus.InvalidArgument;
            if (entityGeneration != _managedGeneration)
                return NativeCallStatus.StaleRequest;
            if (IsClosingFast()) return NativeCallStatus.BadState;

            lock (_gate)
            {
                try
                {
                    NativeCallStatus admission = AdmissionLocked();
                    if (admission != NativeCallStatus.Ok) return admission;
                    if (!_viseMode) return NativeCallStatus.Unsupported;

                    WorldEntityRefNative wireRef;
                    if (!TryResolveLocked(entityIssuance, out wireRef))
                        return NativeCallStatus.StaleRequest;
                    if (!_visePedIssuances.Contains(entityIssuance))
                        return NativeCallStatus.Unsupported;

                    WorldMutationNative mutation = WorldMutationNative.Initialized(
                        wireRef, WireVerifyPlayerPedHeading);
                    mutation.Version = WorldMutationNative.ViseRecordVersion;
                    return MapWireStatus(_callbacks.Mutate(_owner, mutation));
                }
                catch (Exception)
                {
                    return NativeCallStatus.Fault;
                }
            }
        }

        public NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance,
            uint timeoutMilliseconds)
        {
            if (entityGeneration == 0 || entityIssuance == 0 || timeoutMilliseconds == 0
                || timeoutMilliseconds > WorldRequestV1.MaximumTimeoutMilliseconds)
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (entityGeneration != _managedGeneration)
            {
                return NativeCallStatus.StaleRequest;
            }
            if (IsClosingFast())
            {
                return NativeCallStatus.BadState;
            }
            lock (_gate)
            {
                try
                {
                    NativeCallStatus admission = AdmissionLocked();
                    if (admission != NativeCallStatus.Ok)
                    {
                        return admission;
                    }
                    WorldEntityRefNative wireRef;
                    if (!TryResolveLocked(entityIssuance, out wireRef))
                    {
                        return NativeCallStatus.StaleRequest;
                    }
                    // The wire Delete operation is synchronous and
                    // carries no timeout: the argument is validated
                    // above for the managed contract and then not
                    // sent. No retry is attempted on any status.
                    WorldMutationNative wireMutation = WorldMutationNative.Initialized(
                        wireRef, WireDelete);
                    int raw = _callbacks.Mutate(_owner, wireMutation);
                    NativeCallStatus mapped = MapWireStatus(raw);
                    if (mapped == NativeCallStatus.Ok)
                    {
                        _refByIssuance.Remove(entityIssuance);
                        _visePedIssuances.Remove(entityIssuance);
                    }
                    return mapped;
                }
                catch (Exception)
                {
                    return NativeCallStatus.Fault;
                }
            }
        }

        public NativeCallStatus SetColors(ulong entityGeneration, ulong entityIssuance,
            uint primaryColor, uint secondaryColor)
        {
            if (entityGeneration == 0 || entityIssuance == 0)
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (entityGeneration != _managedGeneration)
            {
                return NativeCallStatus.StaleRequest;
            }
            if (IsClosingFast())
            {
                return NativeCallStatus.BadState;
            }
            lock (_gate)
            {
                try
                {
                    NativeCallStatus admission = AdmissionLocked();
                    if (admission != NativeCallStatus.Ok)
                    {
                        return admission;
                    }
                    WorldEntityRefNative wireRef;
                    if (!TryResolveLocked(entityIssuance, out wireRef))
                    {
                        return NativeCallStatus.StaleRequest;
                    }
                    WorldMutationNative wireMutation = WorldMutationNative.Initialized(
                        wireRef, WireSetColors);
                    wireMutation.Value0 = primaryColor;
                    wireMutation.Value1 = secondaryColor;
                    int raw = _callbacks.Mutate(_owner, wireMutation);
                    return MapWireStatus(raw);
                }
                catch (Exception)
                {
                    return NativeCallStatus.Fault;
                }
            }
        }

        private bool IsClosingFast()
        {
            return Volatile.Read(ref _closing) != 0;
        }

        // Caller must hold _gate.
        private NativeCallStatus AdmissionLocked()
        {
            if (_closed || Volatile.Read(ref _closing) != 0)
            {
                return NativeCallStatus.BadState;
            }
            if (_creationStatus != NativeCallStatus.Ok)
            {
                return _creationStatus;
            }
            if (!_hostOwnerOpen)
            {
                return NativeCallStatus.BadState;
            }
            return NativeCallStatus.Ok;
        }

        // Caller must hold _gate. Resolves only an exact previously
        // stamped mapping; never mints one.
        private bool TryResolveLocked(ulong issuance, out WorldEntityRefNative wireRef)
        {
            wireRef = WorldEntityRefNative.Initialized();
            WorldEntityRefNative found;
            if (!_refByIssuance.TryGetValue(issuance, out found))
            {
                return false;
            }
            if (found.Size != WorldEntityRefNative.ByteSize
                || found.Version != WorldEntityRefNative.RecordVersion
                || found.Id == 0
                || found.Generation != _owner.Generation
                || found.Issuance == 0
                || found.Issuance != issuance)
            {
                return false;
            }
            wireRef = found;
            return true;
        }

        private void TryCleanupOpenedOwner(WorldOwnerNative opened)
        {
            if (_callbacks == null || opened.Id == 0 || opened.Generation == 0)
            {
                return;
            }
            WorldOwnerNative corrected = opened;
            corrected.Size = WorldOwnerNative.ByteSize;
            corrected.Version = WorldOwnerNative.RecordVersion;
            // Preserve a known returned owner even if immediate cleanup fails.
            // The session retains this adapter until TryClose acknowledges it.
            _owner = corrected;
            _hostOwnerOpen = true;
            try
            {
                NativeCallStatus status = MapWireStatus(_callbacks.Close(corrected));
                if (status == NativeCallStatus.Ok || status == NativeCallStatus.StaleRequest)
                    _hostOwnerOpen = false;
            }
            catch (Exception)
            {
            }
        }

        private EntityStateV1 BuildState(WorldEntityNative wire,
            EntitySnapshotV1[] relatedVehicles)
        {
            EntityStateV1 state = new EntityStateV1();
            state.Version = EntityStateV1.RecordVersion;
            state.Snapshot = ToManagedSnapshot(wire);
            state.RelatedVehicles = relatedVehicles;
            state.Occupants = new EntitySnapshotV1[0];

            EntityFieldsV1 fields = EntityFieldsV1.Rotation | EntityFieldsV1.Exists;
            state.RotationDegrees = new WorldPositionV1(wire.RotationX,
                wire.RotationY, wire.RotationZ);
            state.Exists = true;
            if (_viseMode)
            {
                // Validation established that health fits the managed int and
                // speed is finite and nonnegative for every kind.
                state.Health = (int)wire.Health;
                state.Speed = wire.VehicleSpeed;
                state.Fields = fields | EntityFieldsV1.Health | EntityFieldsV1.Speed;
                return state;
            }

            fields |= EntityFieldsV1.IsDead | EntityFieldsV1.IsPositionFrozen;
            state.IsDead = wire.IsDead == 1;
            state.IsPositionFrozen = wire.Frozen == 1;

            int exact;
            if (TryExactNonnegativeInt(wire.Health, out exact))
            {
                state.Health = exact;
                fields |= EntityFieldsV1.Health;
            }
            if (TryExactNonnegativeInt(wire.MaxHealth, out exact))
            {
                state.MaxHealth = exact;
                fields |= EntityFieldsV1.MaxHealth;
            }

            if (wire.Kind == KindPed)
            {
                fields |= EntityFieldsV1.IsInVehicle | EntityFieldsV1.CurrentVehicle
                    | EntityFieldsV1.Gender | EntityFieldsV1.IsHuman
                    | EntityFieldsV1.WeaponHash;
                state.IsInVehicle = wire.InVehicle == 1;
                state.Gender = (PedGenderV1)wire.PedGender;
                state.IsHuman = wire.PedIsHuman == 1;
                state.WeaponHash = wire.PedWeaponHash;
                if (TryExactNonnegativeInt(wire.PedArmor, out exact))
                {
                    state.Armor = exact;
                    fields |= EntityFieldsV1.Armor;
                }
            }
            else if (wire.Kind == KindVehicle)
            {
                // Occupants is deliberately not advertised: the
                // wire count has no managed identity (or count)
                // field to map to, so no occupant identity is ever
                // fabricated from it.
                fields |= EntityFieldsV1.IsEngineRunning | EntityFieldsV1.VehicleClass
                    | EntityFieldsV1.Colors;
                state.IsEngineRunning = wire.VehicleEngineRunning == 1;
                state.IsPlane = wire.VehicleIsPlane == 1;
                state.IsHelicopter = wire.VehicleIsHelicopter == 1;
                state.IsBike = wire.VehicleIsBike == 1;
                state.PrimaryColor = wire.VehiclePrimaryColor;
                state.SecondaryColor = wire.VehicleSecondaryColor;
                if (wire.VehicleSpeed >= 0f)
                {
                    state.Speed = wire.VehicleSpeed;
                    fields |= EntityFieldsV1.Speed;
                }
            }
            else if (wire.Kind == KindObject)
            {
                fields |= EntityFieldsV1.IsFragment;
                state.IsFragment = wire.ObjectIsFragment == 1;
            }

            state.Fields = fields;
            return state;
        }

        private EntitySnapshotV1 ToManagedSnapshot(WorldEntityNative wire)
        {
            EntityKindV1 kind;
            switch (wire.Kind)
            {
                case KindPed:
                    kind = EntityKindV1.Ped;
                    break;
                case KindVehicle:
                    kind = EntityKindV1.Vehicle;
                    break;
                case KindObject:
                    kind = EntityKindV1.Object;
                    break;
                default:
                    kind = EntityKindV1.None;
                    break;
            }
            return new EntitySnapshotV1(_managedGeneration, wire.Issuance,
                NativeCallStatus.Ok, kind, wire.ModelHash,
                new WorldPositionV1(wire.PositionX, wire.PositionY, wire.PositionZ),
                wire.Heading);
        }

        // Hard validation of one copied wire record before any
        // mapping. The managed owner generation and identity
        // equality with the requested/existing reference are
        // checked by the caller-specific paths around this helper.
        private bool IsValidEntityRecord(WorldEntityNative wire)
        {
            uint reserved = _viseMode ? WorldEntityNative.ViseBaseFields : 0u;
            if (wire.Size != WorldEntityNative.ByteSize || wire.Version != EntityRecordVersion)
            {
                return false;
            }
            if (wire.Id == 0 || wire.Issuance == 0 || wire.ModelHash == 0)
            {
                return false;
            }
            if (_viseMode && (wire.Issuance & LiveSpawnIdentity.IssuanceBit) != 0)
            {
                return false;
            }
            if (wire.Generation != _owner.Generation)
            {
                return false;
            }
            if (wire.Kind != KindPed && wire.Kind != KindVehicle
                && wire.Kind != KindObject)
            {
                return false;
            }
            if (wire.Status != (int)NativeCallStatus.Ok || wire.Reserved != reserved)
            {
                return false;
            }
            if (!Finite(wire.PositionX) || !Finite(wire.PositionY)
                || !Finite(wire.PositionZ) || !Finite(wire.RotationX)
                || !Finite(wire.RotationY) || !Finite(wire.RotationZ)
                || !Finite(wire.Heading) || !Finite(wire.Health)
                || !Finite(wire.VehicleSpeed))
            {
                return false;
            }
            if (_viseMode)
            {
                int health;
                return TryExactNonnegativeInt(wire.Health, out health) && wire.VehicleSpeed >= 0f
                    && HasOnlyViseBaseFields(wire);
            }
            if (!Finite(wire.MaxHealth) || !Finite(wire.PedArmor)) return false;
            if (!Bool01(wire.IsDead) || !Bool01(wire.InVehicle)
                || !Bool01(wire.Frozen) || !Bool01(wire.PedIsHuman)
                || !Bool01(wire.VehicleEngineRunning) || !Bool01(wire.VehicleIsPlane)
                || !Bool01(wire.VehicleIsHelicopter) || !Bool01(wire.VehicleIsBike)
                || !Bool01(wire.ObjectIsFragment) || !Bool01(wire.ObjectPhysicsActive))
            {
                return false;
            }
            if (wire.PedGender > 2)
            {
                return false;
            }
            if (wire.Kind == KindPed)
            {
                if (wire.InVehicle == 1)
                {
                    if (wire.VehicleId == 0
                        || wire.VehicleGeneration != _owner.Generation
                        || wire.VehicleIssuance == 0
                        || wire.VehicleId == wire.Id)
                    {
                        return false;
                    }
                }
                else if (wire.VehicleId != 0 || wire.VehicleGeneration != 0
                    || wire.VehicleIssuance != 0)
                {
                    return false;
                }
            }
            else if (wire.InVehicle != 0 || wire.VehicleId != 0
                || wire.VehicleGeneration != 0 || wire.VehicleIssuance != 0)
            {
                return false;
            }
            return true;
        }

        private static bool HasOnlyViseBaseFields(WorldEntityNative wire)
        {
            return FloatToBits(wire.MaxHealth) == 0
                && wire.IsDead == 0 && wire.InVehicle == 0 && wire.Frozen == 0
                && wire.VehicleId == 0 && wire.VehicleGeneration == 0 && wire.VehicleIssuance == 0
                && wire.PedGender == 0 && wire.PedIsHuman == 0 && wire.PedWeaponHash == 0
                && FloatToBits(wire.PedArmor) == 0
                && wire.VehicleEngineRunning == 0 && wire.VehicleIsPlane == 0
                && wire.VehicleIsHelicopter == 0 && wire.VehicleIsBike == 0
                && wire.VehicleOccupants == 0 && wire.VehiclePrimaryColor == 0 && wire.VehicleSecondaryColor == 0
                && wire.ObjectIsFragment == 0 && wire.ObjectPhysicsActive == 0;
        }

        private static bool WireMatchesRef(WorldEntityNative wire, WorldEntityRefNative reference)
        {
            return wire.Id == reference.Id
                && wire.Generation == reference.Generation
                && wire.Issuance == reference.Issuance;
        }

        private static bool RefsEqual(WorldEntityRefNative left, WorldEntityRefNative right)
        {
            return left.Id == right.Id
                && left.Generation == right.Generation
                && left.Issuance == right.Issuance;
        }

        private static WorldEntityRefNative WireRefFromEntity(WorldEntityNative wire)
        {
            return WorldEntityRefNative.Create(wire.Id, wire.Generation, wire.Issuance);
        }

        private static bool IsValidOwner(WorldOwnerNative owner)
        {
            return owner.Size == WorldOwnerNative.ByteSize
                && owner.Version == WorldOwnerNative.RecordVersion
                && owner.Id != 0
                && owner.Generation != 0;
        }

        // Exact managed-int conversion via double: (float)int.MaxValue
        // rounds up to 2147483648f, so compare in double against
        // int.MaxValue to reject 2147483648f precisely. No truncation.
        private static bool TryExactNonnegativeInt(float value, out int result)
        {
            result = 0;
            double number = (double)value;
            if (!Finite(value) || number < 0.0 || number > (double)int.MaxValue)
            {
                return false;
            }
            if (number != Math.Floor(number))
            {
                return false;
            }
            result = (int)number;
            return true;
        }

        private static bool Finite(float value)
        {
            return !float.IsNaN(value) && !float.IsInfinity(value);
        }

        private static bool ExactWireHealth(int value)
        {
            float encoded = value;
            return value >= 0 && (double)encoded == (double)value;
        }

        private static bool Bool01(uint value)
        {
            return value <= 1;
        }

        private static uint FloatToBits(float value)
        {
            return unchecked((uint)BitConverter.ToInt32(BitConverter.GetBytes(value), 0));
        }

        // Wire WorldStatusV1 numeric mapping. -17 is StaleRequest
        // and -18 is NotReady in NativeCallStatus as well; every
        // other named wire value coincides numerically.
        private static NativeCallStatus MapWireStatus(int raw)
        {
            switch (raw)
            {
                case 0:
                    return NativeCallStatus.Ok;
                case -1:
                    return NativeCallStatus.InvalidArgument;
                case -2:
                    return NativeCallStatus.NotFound;
                case -4:
                    return NativeCallStatus.Bounds;
                case -5:
                    return NativeCallStatus.Fault;
                case -6:
                    return NativeCallStatus.Unsupported;
                case -7:
                    return NativeCallStatus.BadState;
                case -15:
                    return NativeCallStatus.BadVersion;
                case -17:
                    return NativeCallStatus.StaleRequest;
                case -18:
                    return NativeCallStatus.NotReady;
                case -19:
                    return NativeCallStatus.LimitExceeded;
                case -20:
                    return NativeCallStatus.SpawnBudgetExceeded;
                case -21:
                    return NativeCallStatus.StalledHit;
                default:
                    return NativeCallStatus.BadState;
            }
        }

        private static EntitySnapshotV1 SnapshotFailure(ulong entityGeneration,
            ulong entityIssuance, NativeCallStatus status)
        {
            return new EntitySnapshotV1(entityGeneration, entityIssuance, status);
        }

        private static EntityStateV1 StateFailure(ulong entityGeneration,
            ulong entityIssuance, NativeCallStatus status)
        {
            EntityStateV1 state = new EntityStateV1();
            state.Version = EntityStateV1.RecordVersion;
            state.Snapshot = new EntitySnapshotV1(entityGeneration, entityIssuance, status);
            state.Fields = EntityFieldsV1.None;
            state.RelatedVehicles = new EntitySnapshotV1[0];
            state.Occupants = new EntitySnapshotV1[0];
            return state;
        }

        private static EntityQueryV1 QueryFailure(NativeCallStatus status)
        {
            return new EntityQueryV1(status, new EntitySnapshotV1[0]);
        }
    }
}
