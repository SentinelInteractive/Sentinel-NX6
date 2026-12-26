using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    internal sealed class WorldServiceProxy : MarshalByRefObject, IWorldServiceV1,
        IEntityLifecycleServiceV1, IEntitySnapshotServiceV1, IEntityWorldServiceV1,
        IEntityColorsServiceV1, IViseWorldServiceV1, ILiveWorldProviderV1
    {
        internal const int MaximumRetainedRequests = 128;
        private readonly object _gate = new object();
        private readonly ulong _ownerGeneration;
        private readonly IAsyncSpawnBackend _backend;
        private readonly ILiveAsyncSpawnBackend _liveSpawn;
        private readonly HostWorldServiceAdapter _hostWorld;
        private readonly HostSpawnWorldService _liveWorld;
        private readonly Dictionary<ulong, RequestEntry> _requests =
            new Dictionary<ulong, RequestEntry>();
        private int _closing;
        private bool _closed;
        private bool _backendFaulted;
        // The backend is serialized without holding the registry monitor across
        // native entry. Reentry reads snapshots or queues a stop for its owner.
        private bool _backendActive;

        private sealed class RequestEntry
        {
            internal readonly WorldRequestTracker Tracker;
            internal bool StopPending;
            internal bool StopStarted;
            internal RequestStateV1 StopState;
            internal NativeCallStatus StopStatus;

            internal RequestEntry(WorldRequestTracker tracker)
            {
                Tracker = tracker;
            }
        }

        internal bool UsesNativeCallbacks
        {
            get { return _backend is ManagedNativeAsyncSpawnBackend; }
        }

        internal WorldServiceProxy(ulong ownerGeneration, IAsyncSpawnBackend backend,
            HostWorldServiceAdapter hostWorld = null, HostSpawnWorldService liveWorld = null,
            ILiveAsyncSpawnBackend liveSpawn = null)
        {
            if (ownerGeneration == 0)
            {
                throw new ArgumentOutOfRangeException("ownerGeneration");
            }
            _ownerGeneration = ownerGeneration;
            _hostWorld = hostWorld;
            _liveWorld = liveWorld;
            if (IsViseMode && hostWorld.CreationStatus == NativeCallStatus.Ok)
            {
                _liveSpawn = liveSpawn;
            }
            _backend = (hostWorld == null ? backend : _liveSpawn) ?? new UnsupportedAsyncSpawnBackend();
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        public NativeCallStatus GetLiveWorld(out IWorldServiceV1 service)
        {
            service = null;
            if (Volatile.Read(ref _closing) != 0) return NativeCallStatus.BadState;
            if (_liveWorld == null) return NativeCallStatus.Unsupported;
            NativeCallStatus status = _liveWorld.Availability;
            if (status == NativeCallStatus.Ok) service = _liveWorld;
            return status;
        }

        public WorldRequestV1 RequestModel(ulong modelKey, uint timeoutMilliseconds)
        {
            return Submit(AsyncSpawnOperation.Model, modelKey,
                new WorldPositionV1(), 0, timeoutMilliseconds);
        }

        public WorldRequestV1 SpawnPed(ulong modelKey, WorldPositionV1 position,
            float headingDegrees, uint timeoutMilliseconds)
        {
            return Submit(AsyncSpawnOperation.Ped, modelKey,
                position, headingDegrees, timeoutMilliseconds);
        }

        public WorldRequestV1 SpawnVehicle(ulong modelKey, WorldPositionV1 position,
            float headingDegrees, uint timeoutMilliseconds)
        {
            return Submit(AsyncSpawnOperation.Vehicle, modelKey,
                position, headingDegrees, timeoutMilliseconds);
        }

        public ModelReadinessV1 GetModelReadiness(ulong modelKey)
        {
            lock (_gate)
            {
                NativeCallStatus rejection = AdmissionStatus();
                if (modelKey == 0 || rejection != NativeCallStatus.Ok)
                {
                    return new ModelReadinessV1(modelKey, false,
                        modelKey == 0 ? NativeCallStatus.InvalidArgument : rejection);
                }
                _backendActive = true;
            }
            try
            {
                if (!_backend.IsAvailable)
                {
                    return new ModelReadinessV1(modelKey, false, NativeCallStatus.Unsupported);
                }
                ModelReadinessV1 result = _backend.GetModelReadiness(modelKey);
                if (result.Size != ModelReadinessV1.ByteSize
                    || result.Version != ModelReadinessV1.RecordVersion
                    || result.ModelKey != modelKey || result.Ready > 1
                    || !NativeCallStatusInfo.IsKnown(result.Status)
                    || (result.Status != NativeCallStatus.Ok && result.Ready != 0))
                {
                    MarkBackendFaulted();
                    return new ModelReadinessV1(modelKey, false, NativeCallStatus.BadState);
                }
                return result;
            }
            catch (Exception)
            {
                MarkBackendFaulted();
                return new ModelReadinessV1(modelKey, false, NativeCallStatus.Fault);
            }
            finally
            {
                CompleteBackendOperation();
            }
        }

        public WorldRequestV1 Poll(ulong ownerGeneration, ulong requestId)
        {
            return Update(ownerGeneration, requestId, false);
        }

        public WorldRequestV1 Cancel(ulong ownerGeneration, ulong requestId)
        {
            return Update(ownerGeneration, requestId, true);
        }

        public NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance,
            uint timeoutMilliseconds)
        {
            bool liveIssuance = IsLiveIssuance(entityIssuance);
            if (!liveIssuance && _hostWorld != null)
            {
                return _hostWorld.DeleteEntity(entityGeneration, entityIssuance, timeoutMilliseconds);
            }
            IAsyncSpawnBackend backend = liveIssuance ? _liveSpawn : _backend;
            lock (_gate)
            {
                if (entityGeneration == 0 || entityIssuance == 0 || timeoutMilliseconds == 0
                    || timeoutMilliseconds > WorldRequestV1.MaximumTimeoutMilliseconds)
                {
                    return NativeCallStatus.InvalidArgument;
                }
                if (entityGeneration != _ownerGeneration)
                {
                    return NativeCallStatus.StaleRequest;
                }
                NativeCallStatus rejection = AdmissionStatus();
                if (rejection != NativeCallStatus.Ok)
                {
                    return rejection;
                }
                _backendActive = true;
            }
            try
            {
                if (backend == null || !backend.IsAvailable)
                {
                    return NativeCallStatus.Unsupported;
                }
                NativeCallStatus status = backend.DeleteEntity(entityGeneration,
                    entityIssuance, timeoutMilliseconds);
                if (!NativeCallStatusInfo.IsKnown(status))
                {
                    MarkBackendFaulted();
                    return NativeCallStatus.BadState;
                }
                return status;
            }
            catch (Exception)
            {
                MarkBackendFaulted();
                return NativeCallStatus.Fault;
            }
            finally
            {
                CompleteBackendOperation();
            }
        }

        public EntitySnapshotV1 GetEntitySnapshot(ulong entityGeneration, ulong entityIssuance)
        {
            if (IsLiveIssuance(entityIssuance))
                return GetLiveEntityState(entityGeneration, entityIssuance).Snapshot;
            if (_hostWorld != null)
                return _hostWorld.GetEntitySnapshot(entityGeneration, entityIssuance);
            NativeCallStatus status = OptionalOperationStatus(entityGeneration,
                entityIssuance, true);
            return new EntitySnapshotV1(entityGeneration, entityIssuance, status);
        }

        public EntityStateV1 GetEntityState(ulong entityGeneration, ulong entityIssuance)
        {
            if (IsLiveIssuance(entityIssuance))
                return GetLiveEntityState(entityGeneration, entityIssuance);
            if (_hostWorld != null)
                return _hostWorld.GetEntityState(entityGeneration, entityIssuance);
            NativeCallStatus status = OptionalOperationStatus(entityGeneration,
                entityIssuance, true);
            return new EntityStateV1
            {
                Snapshot = new EntitySnapshotV1(entityGeneration, entityIssuance, status)
            };
        }

        private bool IsLiveIssuance(ulong entityIssuance)
        {
            return IsViseMode && (entityIssuance & LiveSpawnIdentity.IssuanceBit) != 0;
        }

        private EntityStateV1 GetLiveEntityState(ulong generation, ulong issuance)
        {
            NativeCallStatus status;
            lock (_gate)
            {
                status = generation == 0 ? NativeCallStatus.InvalidArgument
                    : generation != _ownerGeneration ? NativeCallStatus.StaleRequest : AdmissionStatus();
                if (status == NativeCallStatus.Ok)
                {
                    if (_liveSpawn == null) status = NativeCallStatus.Unsupported;
                    else _backendActive = true;
                }
            }
            if (status == NativeCallStatus.Ok)
            {
                try
                {
                    return _liveSpawn.GetEntityState(generation, issuance);
                }
                catch (Exception)
                {
                    MarkBackendFaulted();
                    status = NativeCallStatus.Fault;
                }
                finally
                {
                    CompleteBackendOperation();
                }
            }
            return new EntityStateV1 { Snapshot = new EntitySnapshotV1(generation, issuance, status) };
        }

        public EntityQueryV1 GetEntities(EntityKindV1 kind)
        {
            if (_hostWorld != null) return _hostWorld.GetEntities(kind);
            // Kind None means "all kinds" per the contract; only values
            // outside the EntityKindV1 set are invalid arguments.
            if (kind != EntityKindV1.None && kind != EntityKindV1.Ped
                && kind != EntityKindV1.Vehicle && kind != EntityKindV1.Object)
            {
                return new EntityQueryV1(NativeCallStatus.InvalidArgument,
                    new EntitySnapshotV1[0]);
            }
            return new EntityQueryV1(OptionalOperationStatus(0, 0, false),
                new EntitySnapshotV1[0]);
        }

        public EntityQueryV1 GetPlayerEntities()
        {
            if (_hostWorld != null) return _hostWorld.GetPlayerEntities();
            return new EntityQueryV1(OptionalOperationStatus(0, 0, false),
                new EntitySnapshotV1[0]);
        }

        public NativeCallStatus MutateEntity(EntityMutationV1 mutation)
        {
            if (_hostWorld != null) return _hostWorld.MutateEntity(mutation);
            if (mutation.Version != 1
                || !Enum.IsDefined(typeof(EntityMutationKindV1), mutation.Kind))
            {
                return NativeCallStatus.InvalidArgument;
            }
            return OptionalOperationStatus(mutation.EntityGeneration,
                mutation.EntityIssuance, true);
        }

        public NativeCallStatus SetColors(ulong entityGeneration, ulong entityIssuance,
            uint primaryColor, uint secondaryColor)
        {
            return _hostWorld != null
                ? _hostWorld.SetColors(entityGeneration, entityIssuance, primaryColor, secondaryColor)
                : OptionalOperationStatus(entityGeneration, entityIssuance, true);
        }

        public bool IsViseMode { get { return _hostWorld != null && _hostWorld.IsViseMode; } }

        public NativeCallStatus VerifyPlayerPedHeading(ulong entityGeneration, ulong entityIssuance)
        {
            return _hostWorld != null
                ? _hostWorld.VerifyPlayerPedHeading(entityGeneration, entityIssuance)
                : OptionalOperationStatus(entityGeneration, entityIssuance, true);
        }

        private NativeCallStatus OptionalOperationStatus(ulong entityGeneration,
            ulong entityIssuance, bool hasIdentity)
        {
            lock (_gate)
            {
                if (hasIdentity)
                {
                    if (entityGeneration == 0 || entityIssuance == 0)
                    {
                        return NativeCallStatus.InvalidArgument;
                    }
                    if (entityGeneration != _ownerGeneration)
                    {
                        return NativeCallStatus.StaleRequest;
                    }
                }
                NativeCallStatus rejection = AdmissionStatus();
                return rejection != NativeCallStatus.Ok
                    ? rejection
                    : NativeCallStatus.Unsupported;
            }
        }

        internal void BeginClose()
        {
            Interlocked.Exchange(ref _closing, 1);
            if (_hostWorld != null) _hostWorld.BeginClose();
            if (_liveWorld != null) _liveWorld.BeginClose();
        }

        internal NativeCallStatus ConfirmHostOwnerClosed()
        {
            if (_closing == 0 || !Monitor.TryEnter(_gate))
            {
                return NativeCallStatus.NotReady;
            }
            try
            {
                if (_closed)
                {
                    return NativeCallStatus.Ok;
                }
                if (_backendActive || _liveSpawn != null)
                {
                    // When the facade spawn backend is installed, TryClose drives the spawn owners.
                    return NativeCallStatus.NotReady;
                }
                _backendActive = true;
            }
            finally
            {
                Monitor.Exit(_gate);
            }
            try
            {
                NativeCallStatus liveStatus = _liveWorld == null ? NativeCallStatus.Ok : _liveWorld.TryClose();
                ManagedNativeAsyncSpawnBackend native = _backend as ManagedNativeAsyncSpawnBackend;
                NativeCallStatus nativeStatus = native == null ? NativeCallStatus.Ok : native.ConfirmHostOwnerClosed();
                return MergeCloseStatus(liveStatus, nativeStatus);
            }
            catch (Exception)
            {
                MarkBackendFaulted();
                return NativeCallStatus.Fault;
            }
            finally
            {
                CompleteBackendOperation();
            }
        }

        internal void Advance()
        {
            if (_closing != 0 || !Monitor.TryEnter(_gate))
            {
                return;
            }
            List<RequestEntry> requests;
            try
            {
                if (_closing != 0 || _backendFaulted || _closed || _backendActive)
                {
                    return;
                }
                requests = new List<RequestEntry>(_requests.Values);
                _backendActive = true;
            }
            finally
            {
                Monitor.Exit(_gate);
            }
            try
            {
                foreach (RequestEntry request in requests)
                {
                    lock (_gate)
                    {
                        if (_closing != 0 || _backendFaulted || _closed)
                        {
                            break;
                        }
                        if (request.Tracker.Quiescent)
                        {
                            continue;
                        }
                        QueueRequiredStop(request, false);
                    }
                    UpdateBackend(request);
                }
            }
            catch (Exception)
            {
                MarkBackendFaulted();
            }
            finally
            {
                CompleteBackendOperation();
            }
        }

        // Each host owner reports its own callback failures. A failed close
        // leaves that owner in place while the other routes continue cleanup.
        internal NativeCallStatus TryClose()
        {
            BeginClose();
            NativeCallStatus ownerStatus = _liveWorld == null ? NativeCallStatus.Ok : _liveWorld.TryClose();
            if (_hostWorld != null)
            {
                ownerStatus = MergeCloseStatus(ownerStatus, _hostWorld.TryClose());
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
                foreach (RequestEntry request in _requests.Values)
                {
                    QueueStop(request, RequestStateV1.Cancelled, NativeCallStatus.Cancelled);
                }
                if (_backendActive)
                {
                    return NativeCallStatus.NotReady;
                }
                _backendActive = true;
            }
            finally
            {
                Monitor.Exit(_gate);
            }
            try
            {
                DrainPendingStops();
                NativeCallStatus status = _backend.Close();
                lock (_gate)
                {
                    if (!NativeCallStatusInfo.IsKnown(status))
                    {
                        _backendFaulted = true;
                        status = NativeCallStatus.BadState;
                    }
                    else if (status == NativeCallStatus.Ok && ownerStatus == NativeCallStatus.Ok)
                    {
                        _closed = true;
                    }
                }
                return MergeCloseStatus(ownerStatus, status);
            }
            catch (Exception)
            {
                MarkBackendFaulted();
                return MergeCloseStatus(ownerStatus, NativeCallStatus.Fault);
            }
            finally
            {
                CompleteBackendOperation();
            }
        }

        private static NativeCallStatus MergeCloseStatus(NativeCallStatus first, NativeCallStatus second)
        {
            // Bootstrap retains the generation while any owner has pending cleanup.
            if (first == NativeCallStatus.Ok || second == NativeCallStatus.NotReady
                || second == NativeCallStatus.TimedOut || second == NativeCallStatus.WouldDeadlock)
            {
                return second;
            }
            return first;
        }

        private WorldRequestV1 Submit(AsyncSpawnOperation operation, ulong modelKey,
            WorldPositionV1 position, float headingDegrees, uint timeoutMilliseconds)
        {
            AsyncSpawnSubmission submission = new AsyncSpawnSubmission();
            submission.Operation = operation;
            submission.ModelKey = modelKey;
            submission.Position = position;
            submission.HeadingDegrees = headingDegrees;
            submission.TimeoutMilliseconds = timeoutMilliseconds;
            lock (_gate)
            {
                if (modelKey == 0 || timeoutMilliseconds == 0
                    || timeoutMilliseconds > WorldRequestV1.MaximumTimeoutMilliseconds
                    || !Finite(position.X) || !Finite(position.Y) || !Finite(position.Z)
                    || !Finite(headingDegrees))
                {
                    return Failure(modelKey, NativeCallStatus.InvalidArgument);
                }
                NativeCallStatus rejection = AdmissionStatus();
                if (rejection != NativeCallStatus.Ok)
                {
                    return Failure(modelKey, rejection);
                }
                if (_requests.Count >= MaximumRetainedRequests)
                {
                    return Failure(modelKey, NativeCallStatus.LimitExceeded);
                }
                _backendActive = true;
            }
            RequestEntry accepted = null;
            WorldRequestV1 snapshot;
            try
            {
                if (!_backend.IsAvailable)
                {
                    snapshot = Failure(modelKey, NativeCallStatus.Unsupported);
                }
                else
                {
                    long acceptedAt = Stopwatch.GetTimestamp();
                    AsyncSpawnObservation result = _backend.Submit(submission);
                    lock (_gate)
                    {
                        if (!WorldRequestTracker.ValidSnapshot(result.Snapshot,
                            submission, _ownerGeneration, false)
                            || (result.Quiescent && !WorldRequestTracker.Terminal(result.Snapshot.State)))
                        {
                            _backendFaulted = true;
                            snapshot = Failure(modelKey, NativeCallStatus.BadState, true);
                        }
                        else if (result.Snapshot.RequestId == 0)
                        {
                            snapshot = result.Snapshot;
                        }
                        else if (_requests.ContainsKey(result.Snapshot.RequestId))
                        {
                            _backendFaulted = true;
                            snapshot = Failure(modelKey, NativeCallStatus.Duplicate, true);
                        }
                        else
                        {
                            RequestEntry entry = new RequestEntry(
                                new WorldRequestTracker(submission, result, acceptedAt));
                            _requests.Add(entry.Tracker.RequestId, entry);
                            accepted = entry;
                            QueueRequiredStop(accepted, false);
                            snapshot = accepted.Tracker.Snapshot;
                        }
                    }
                }
            }
            catch (Exception)
            {
                MarkBackendFaulted();
                snapshot = Failure(modelKey, NativeCallStatus.Fault, true);
            }
            finally
            {
                CompleteBackendOperation();
            }
            lock (_gate)
            {
                return accepted == null ? snapshot : accepted.Tracker.Snapshot;
            }
        }

        private WorldRequestV1 Update(ulong ownerGeneration, ulong requestId, bool cancel)
        {
            RequestEntry request;
            lock (_gate)
            {
                if (ownerGeneration != _ownerGeneration || requestId == 0
                    || !_requests.TryGetValue(requestId, out request))
                {
                    return Failure(0, NativeCallStatus.StaleRequest);
                }
                if (request.Tracker.IsTerminal)
                {
                    return request.Tracker.Snapshot;
                }
                QueueRequiredStop(request, cancel);
                if (_backendActive)
                {
                    return request.Tracker.Snapshot;
                }
                _backendActive = true;
            }
            try
            {
                UpdateBackend(request);
            }
            catch (Exception)
            {
                lock (_gate)
                {
                    _backendFaulted = true;
                    request.Tracker.SetCallerTerminal(RequestStateV1.Failed, NativeCallStatus.Fault, true);
                }
            }
            finally
            {
                CompleteBackendOperation();
            }
            lock (_gate)
            {
                return request.Tracker.Snapshot;
            }
        }

        private void UpdateBackend(RequestEntry request)
        {
            bool stop;
            RequestStateV1 state;
            NativeCallStatus status;
            lock (_gate)
            {
                stop = request.StopPending;
                state = request.StopState;
                status = request.StopStatus;
                request.StopPending = false;
            }
            if (stop)
            {
                TryCancelBackend(request, state, status);
                return;
            }
            AsyncSpawnObservation result = _backend.Poll(request.Tracker.RequestId);
            lock (_gate)
            {
                if (!request.Tracker.Observe(result))
                {
                    _backendFaulted = true;
                }
            }
        }

        private void TryCancelBackend(RequestEntry request,
            RequestStateV1 terminalState, NativeCallStatus terminalStatus)
        {
            lock (_gate)
            {
                request.StopStarted = true;
            }
            try
            {
                AsyncSpawnObservation result = _backend.Cancel(request.Tracker.RequestId);
                lock (_gate)
                {
                    // A completion committed before a queued stop remains Ready.
                    // Otherwise caller cancellation is independent of host cleanup.
                    if (result.Snapshot.State == RequestStateV1.Ready)
                    {
                        if (!request.Tracker.Observe(result))
                        {
                            _backendFaulted = true;
                        }
                        return;
                    }
                    if (!request.Tracker.Observe(result, false))
                    {
                        _backendFaulted = true;
                        return;
                    }
                    request.Tracker.SetCallerTerminal(terminalState, terminalStatus);
                }
            }
            catch (Exception)
            {
                lock (_gate)
                {
                    _backendFaulted = true;
                    request.Tracker.SetCallerTerminal(terminalState, terminalStatus, true);
                }
            }
        }

        private void QueueRequiredStop(RequestEntry request, bool cancel)
        {
            if (_closing != 0 || _backendFaulted)
            {
                QueueStop(request, RequestStateV1.Cancelled, NativeCallStatus.Cancelled);
            }
            else if (request.Tracker.DeadlinePassed(Stopwatch.GetTimestamp()))
            {
                QueueStop(request, RequestStateV1.TimedOut, NativeCallStatus.TimedOut);
            }
            else if (cancel)
            {
                QueueStop(request, RequestStateV1.Cancelled, NativeCallStatus.Cancelled);
            }
        }

        private static void QueueStop(RequestEntry request,
            RequestStateV1 state, NativeCallStatus status)
        {
            if (!request.Tracker.IsTerminal && !request.StopPending && !request.StopStarted)
            {
                request.StopPending = true;
                request.StopState = state;
                request.StopStatus = status;
            }
        }

        private RequestEntry TakePendingStop(out RequestStateV1 state,
            out NativeCallStatus status)
        {
            state = RequestStateV1.Cancelled;
            status = NativeCallStatus.Cancelled;
            if (!_closed)
            {
                foreach (RequestEntry request in _requests.Values)
                {
                    if (!request.StopPending)
                    {
                        continue;
                    }
                    request.StopPending = false;
                    // A queued stop still owns a cleanup attempt if the active
                    // observation failed. Only committed Ready wins that race.
                    if (!request.StopStarted
                        && request.Tracker.Snapshot.State != RequestStateV1.Ready)
                    {
                        state = request.StopState;
                        status = request.StopStatus;
                        return request;
                    }
                }
            }
            return null;
        }

        private void CompleteBackendOperation()
        {
            DrainPendingStops(true);
        }

        private void DrainPendingStops(bool releaseBackend = false)
        {
            bool completed = false;
            try
            {
                while (true)
                {
                    RequestStateV1 state;
                    NativeCallStatus status;
                    RequestEntry request;
                    lock (_gate)
                    {
                        request = TakePendingStop(out state, out status);
                        if (request == null)
                        {
                            // Check for deferred work and release admission in
                            // one transition so a concurrent Cancel cannot be lost.
                            if (releaseBackend)
                            {
                                _backendActive = false;
                            }
                            completed = true;
                            return;
                        }
                    }
                    TryCancelBackend(request, state, status);
                }
            }
            finally
            {
                if (!completed && releaseBackend)
                {
                    lock (_gate)
                    {
                        _backendFaulted = true;
                        _backendActive = false;
                    }
                }
            }
        }

        private NativeCallStatus AdmissionStatus()
        {
            if (_closing != 0 || _closed)
            {
                return NativeCallStatus.BadState;
            }
            if (_backendFaulted)
            {
                return NativeCallStatus.Fault;
            }
            return _backendActive ? NativeCallStatus.NotReady : NativeCallStatus.Ok;
        }

        private void MarkBackendFaulted()
        {
            lock (_gate)
            {
                _backendFaulted = true;
            }
        }

        internal static WorldRequestV1 Failure(ulong modelKey, NativeCallStatus status,
            bool mayHaveStarted = false)
        {
            return new WorldRequestV1(0, 0, RequestStateV1.Failed, status,
                modelKey, 0, 0, mayHaveStarted);
        }

        internal static bool Finite(float value)
        {
            return !float.IsNaN(value) && !float.IsInfinity(value);
        }
    }
}
