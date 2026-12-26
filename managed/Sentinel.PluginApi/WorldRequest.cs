using Sentinel.Managed.Contract;

namespace Sentinel
{
    public enum RequestState : uint
    {
        Requested = 0,
        Pending = 1,
        Ready = 2,
        Failed = 3,
        TimedOut = 4,
        Cancelled = 5
    }

    /// <summary>
    /// A host-owned asynchronous request. Polling reads a copied snapshot.
    /// Cancellation or timeout never implies that an admitted effect was undone.
    /// Poll/Cancel take a short-lived operation permit: the publication
    /// lock is held only to read or publish a snapshot, never across
    /// service entry, so a service call that reenters this request or
    /// waits on another thread's Poll/Cancel cannot deadlock on it. A
    /// busy or reentrant Poll returns the cached snapshot without a
    /// service call; a busy or reentrant Cancel queues its intent and
    /// returns the cached snapshot, and the permit owner drains that
    /// queued cancellation with one Cancel entry before returning --
    /// unless its own response already published a terminal snapshot,
    /// which always wins. Once a terminal snapshot is stored it never
    /// regresses or changes.
    /// </summary>
    public abstract class WorldRequest
    {
        private readonly IWorldServiceV1 _service;
        private readonly ModelKey _model;
        private readonly bool _requiresEntity;
        // Publication lock only: guards _snapshot, _operationActive and
        // _cancelQueued for brief reads/writes. Never held across a
        // service (remote/native callback) entry.
        private readonly object _sync = new object();
        private bool _operationActive;
        private bool _cancelQueued;
        private WorldRequestV1 _snapshot;

        internal WorldRequest(IWorldServiceV1 service, ModelKey model,
            WorldRequestV1 snapshot, bool requiresEntity)
        {
            _service = service;
            _model = model;
            _requiresEntity = requiresEntity;
            _snapshot = Validate(snapshot, false);
        }

        public ModelKey Model { get { return _model; } }
        public RequestState State
        {
            get
            {
                lock (_sync)
                {
                    return (RequestState)_snapshot.State;
                }
            }
        }
        public NativeCallStatus Status
        {
            get
            {
                lock (_sync)
                {
                    return _snapshot.Status;
                }
            }
        }
        public bool IsTerminal
        {
            get
            {
                lock (_sync)
                {
                    return IsTerminalState(_snapshot.State);
                }
            }
        }
        public bool MayHaveStarted
        {
            get
            {
                lock (_sync)
                {
                    return (_snapshot.Flags & WorldRequestV1.MayHaveStartedFlag) != 0;
                }
            }
        }

        public RequestState Poll()
        {
            return Advance(false);
        }

        public RequestState Cancel()
        {
            return Advance(true);
        }

        // Operation-permit advance. At most one caller owns the permit and
        // at most one extra (queued-cancel drain) service entry is made
        // per call, so Advance is bounded and never spins on queued
        // intents that arrive while it runs.
        private RequestState Advance(bool callerWantsCancel)
        {
            bool cancelDrained = false;
            while (true)
            {
                bool useCancel;
                ulong ownerGeneration;
                ulong requestId;
                lock (_sync)
                {
                    if (IsTerminalState(_snapshot.State))
                    {
                        return (RequestState)_snapshot.State;
                    }
                    if (_operationActive)
                    {
                        // Busy or reentrant call (same thread via a service
                        // callback, or another thread): do not enter the
                        // service again and do not wait for the owner.
                        if (callerWantsCancel)
                        {
                            _cancelQueued = true;
                        }
                        return (RequestState)_snapshot.State;
                    }
                    _operationActive = true;
                    useCancel = callerWantsCancel || _cancelQueued;
                    if (useCancel)
                    {
                        _cancelQueued = false;
                        cancelDrained = true;
                    }
                    ownerGeneration = _snapshot.OwnerGeneration;
                    requestId = _snapshot.RequestId;
                }

                WorldRequestV1 response;
                try
                {
                    // _sync is not held here. Service entry may reenter
                    // Poll/Cancel on this thread (cached return / queued
                    // cancel) or wait for a cross-thread Cancel, neither
                    // of which can deadlock on the publication lock.
                    response = useCancel
                        ? _service.Cancel(ownerGeneration, requestId)
                        : _service.Poll(ownerGeneration, requestId);
                }
                catch
                {
                    lock (_sync)
                    {
                        _operationActive = false;
                    }
                    throw;
                }

                bool drainQueuedCancel = false;
                lock (_sync)
                {
                    _operationActive = false;
                    // Sole permit owner publishes. Validate is monotonic
                    // against the current snapshot: terminal is immutable,
                    // MayHaveStarted cannot clear, Pending cannot regress
                    // to Requested.
                    _snapshot = Validate(response, true);
                    if (IsTerminalState(_snapshot.State))
                    {
                        _cancelQueued = false;
                        return (RequestState)_snapshot.State;
                    }
                    if (_cancelQueued && !cancelDrained)
                    {
                        drainQueuedCancel = true;
                    }
                    else
                    {
                        return (RequestState)_snapshot.State;
                    }
                }
                if (drainQueuedCancel)
                {
                    // A cancel was queued while our service call was in
                    // flight: drain it with one Cancel entry before
                    // returning. The loop re-claims the free permit; a
                    // cancel queued during that drain stays queued for
                    // the next Advance call.
                    callerWantsCancel = true;
                }
            }
        }

        internal bool TryGetResult(out EntityRef entity)
        {
            lock (_sync)
            {
                entity = EntityRef.Empty;
                if (_snapshot.State != RequestStateV1.Ready || !_requiresEntity)
                {
                    return false;
                }
                entity = new EntityRef(_snapshot.EntityGeneration, _snapshot.EntityIssuance);
                return true;
            }
        }

        private WorldRequestV1 Validate(WorldRequestV1 snapshot, bool sameRequest)
        {
            // Terminal monotonicity, defense in depth behind the operation
            // permit and terminal short-circuit: a stored terminal snapshot
            // is immutable. A stale, regressed, mutated, or malformed
            // response arriving after it must never replace it (Poll/Cancel
            // on a terminal request already return the cached state without
            // a service call).
            if (sameRequest && IsTerminalState(_snapshot.State))
            {
                return _snapshot;
            }
            bool terminalFailure = snapshot.State == RequestStateV1.Failed
                || snapshot.State == RequestStateV1.TimedOut || snapshot.State == RequestStateV1.Cancelled;
            bool valid = snapshot.Size == WorldRequestV1.ByteSize
                && snapshot.Version == WorldRequestV1.RecordVersion
                && snapshot.Reserved == 0
                && (snapshot.Flags & ~WorldRequestV1.MayHaveStartedFlag) == 0
                && NativeCallStatusInfo.IsKnown(snapshot.Status)
                && snapshot.ModelKey == _model.Value
                && (uint)snapshot.State <= (uint)RequestStateV1.Cancelled
                && (terminalFailure ? (int)snapshot.Status < 0 : snapshot.Status == NativeCallStatus.Ok)
                && (terminalFailure || (snapshot.RequestId != 0 && snapshot.OwnerGeneration != 0))
                && ((snapshot.RequestId == 0) == (snapshot.OwnerGeneration == 0))
                && (_service != null || terminalFailure)
                && (snapshot.State != RequestStateV1.Requested || snapshot.Flags == 0)
                && (snapshot.State != RequestStateV1.TimedOut || snapshot.Status == NativeCallStatus.TimedOut)
                && (snapshot.State != RequestStateV1.Cancelled || snapshot.Status == NativeCallStatus.Cancelled)
                && (!sameRequest || (snapshot.RequestId == _snapshot.RequestId
                    && snapshot.OwnerGeneration == _snapshot.OwnerGeneration))
                && (!sameRequest || (_snapshot.Flags & WorldRequestV1.MayHaveStartedFlag) == 0
                    || (snapshot.Flags & WorldRequestV1.MayHaveStartedFlag) != 0)
                && (!sameRequest || snapshot.State != RequestStateV1.Requested
                    || _snapshot.State == RequestStateV1.Requested)
                && (snapshot.State != RequestStateV1.Ready || !_requiresEntity
                    || (snapshot.EntityGeneration != 0 && snapshot.EntityIssuance != 0))
                && ((snapshot.State == RequestStateV1.Ready && _requiresEntity)
                    || (snapshot.EntityGeneration == 0 && snapshot.EntityIssuance == 0));
            if (valid)
            {
                return snapshot;
            }
            return new WorldRequestV1(_snapshot.RequestId, _snapshot.OwnerGeneration,
                RequestStateV1.Failed, NativeCallStatus.BadState, _model.Value, 0, 0,
                sameRequest || _service != null);
        }

        private static bool IsTerminalState(RequestStateV1 state)
        {
            return (uint)state >= (uint)RequestStateV1.Ready
                && (uint)state <= (uint)RequestStateV1.Cancelled;
        }
    }

    public sealed class ModelRequest : WorldRequest
    {
        internal ModelRequest(IWorldServiceV1 service, ModelKey model, WorldRequestV1 snapshot)
            : base(service, model, snapshot, false)
        {
        }

        public bool IsReady { get { return State == RequestState.Ready; } }
    }

    public sealed class SpawnRequest : WorldRequest
    {
        internal SpawnRequest(IWorldServiceV1 service, ModelKey model, WorldRequestV1 snapshot)
            : base(service, model, snapshot, true)
        {
        }

        public bool TryGetEntity(out EntityRef entity)
        {
            return TryGetResult(out entity);
        }
    }
}
