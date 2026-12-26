using System;
using System.Collections.Generic;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // WorldServiceProxy serializes access, including close. The Rust owner
    // retains accepted tickets even if the managed callback reply is lost.
    internal sealed class LiveAsyncSpawnBackend : ILiveAsyncSpawnBackend
    {
        private const ulong RetainedFlag = 2;
        private const ulong ReceiptFlags = WorldRequestV1.MayHaveStartedFlag | RetainedFlag;
        private readonly ulong _ownerGeneration;
        private readonly HostFacadeCallbacks _callbacks;
        private readonly Dictionary<ulong, Request> _requests = new Dictionary<ulong, Request>();
        private bool _opened;
        private bool _needsClose;
        private bool _closed;
        private bool _closing;
        private bool _submissionFaulted;

        private sealed class Request
        {
            internal readonly EntityKindV1 Kind;
            internal readonly WorldPositionV1 Target;
            internal WorldRequestV1 Snapshot;
            internal WorldRequestV1? TerminalReceipt;
            internal ulong HandleLow;
            internal ulong HandleHigh;
            internal bool NativeStarted;
            internal bool Cancelling;
            internal bool CleanupVerified;
            internal bool Quiescent;
            internal bool DeletePending;
            internal bool Deleted;

            internal Request(EntityKindV1 kind, WorldPositionV1 target, WorldRequestV1 snapshot)
            {
                Kind = kind;
                Target = target;
                Snapshot = snapshot;
            }

            internal AsyncSpawnObservation Observation
            {
                get { return new AsyncSpawnObservation(Snapshot, Quiescent); }
            }
        }

        internal LiveAsyncSpawnBackend(ulong ownerGeneration, HostFacadeCallbacks callbacks)
        {
            _ownerGeneration = ownerGeneration;
            _callbacks = callbacks;
        }

        public bool IsAvailable { get { return _callbacks != null && !_closed && !_closing; } }

        public AsyncSpawnObservation Submit(AsyncSpawnSubmission submission)
        {
            if (submission.Operation == AsyncSpawnOperation.Model)
                return Reject(submission.ModelKey, NativeCallStatus.Unsupported);
            if (_submissionFaulted) return Reject(submission.ModelKey, NativeCallStatus.Fault);
            NativeCallStatus status = EnsureOpen();
            if (status != NativeCallStatus.Ok) return Reject(submission.ModelKey, status);

            EntityKindV1 kind = submission.Operation == AsyncSpawnOperation.Ped
                ? EntityKindV1.Ped : EntityKindV1.Vehicle;
            ulong[] words = Words((ulong)kind);
            words[1] = submission.ModelKey;
            words[2] = FloatWord(submission.Position.X);
            words[3] = FloatWord(submission.Position.Y);
            words[4] = FloatWord(submission.Position.Z);
            words[5] = FloatWord(submission.HeadingDegrees);
            words[6] = submission.TimeoutMilliseconds;
            status = Invoke(FacadeNativeOps.SpawnSubmit, words);
            if (status != NativeCallStatus.Ok)
            {
                _submissionFaulted = status == NativeCallStatus.Fault;
                return Reject(submission.ModelKey, status, _submissionFaulted);
            }

            ulong id = words[0];
            if (id == 0 || (id & LiveSpawnIdentity.IssuanceBit) != 0
                || !ValidSimpleReply(words) || _requests.ContainsKey(id))
            {
                _submissionFaulted = true;
                return Reject(submission.ModelKey, NativeCallStatus.BadState, true);
            }
            Request request = new Request(kind, submission.Position,
                new WorldRequestV1(id, _ownerGeneration, RequestStateV1.Pending,
                    NativeCallStatus.Ok, submission.ModelKey, 0, 0));
            _requests.Add(id, request);
            return request.Observation;
        }

        public AsyncSpawnObservation Poll(ulong requestId)
        {
            Request request;
            if (!_requests.TryGetValue(requestId, out request))
                return Reject(0, NativeCallStatus.StaleRequest);
            if (request.Quiescent) return request.Observation;
            if (request.Cancelling) return DriveCancel(request);

            ulong[] words = Words(requestId);
            NativeCallStatus status = Invoke(FacadeNativeOps.SpawnPoll, words);
            if (status == NativeCallStatus.NotReady) return request.Observation;
            if (status == NativeCallStatus.Ok && ObserveReceipt(request, words))
                return request.Observation;

            // A malformed or faulted receipt is conservatively retained as
            // pending work. Returning a terminal failure here would make the
            // WorldRequest tracker stop polling while the owned ticket may
            // still own a task or entity.
            request.Cancelling = true;
            request.Quiescent = false;
            request.Snapshot = Snapshot(request, RequestStateV1.Pending,
                NativeCallStatus.Ok, true);
            return request.Observation;
        }

        public AsyncSpawnObservation Cancel(ulong requestId)
        {
            Request request;
            if (!_requests.TryGetValue(requestId, out request))
                return Reject(0, NativeCallStatus.StaleRequest);
            if (request.Quiescent) return request.Observation;
            request.Cancelling = true;
            return DriveCancel(request);
        }

        private AsyncSpawnObservation DriveCancel(Request request)
        {
            if (!request.CleanupVerified)
            {
                request.CleanupVerified = InvokeCleanup(FacadeNativeOps.SpawnCancel,
                    request.Snapshot.RequestId) == NativeCallStatus.Ok;
            }
            if (request.CleanupVerified && (request.TerminalReceipt.HasValue || ReadReleasedReceipt(request)))
            {
                WorldRequestV1 receipt = request.TerminalReceipt.Value;
                request.Snapshot = Snapshot(request, receipt.State, receipt.Status, receipt.Flags != 0);
                request.Quiescent = true;
            }
            else
            {
                request.Snapshot = Snapshot(request, RequestStateV1.Pending, NativeCallStatus.Ok, true);
            }
            return request.Observation;
        }

        private bool ReadReleasedReceipt(Request request)
        {
            // A successful cancel acknowledges cleanup. Poll supplies the original
            // outcome, or StaleRequest if cancellation deleted a completed entity.
            ulong[] words = Words(request.Snapshot.RequestId);
            NativeCallStatus result = Invoke(FacadeNativeOps.SpawnPoll, words);
            if (result == NativeCallStatus.StaleRequest)
            {
                request.TerminalReceipt = Snapshot(request, RequestStateV1.Cancelled, NativeCallStatus.Cancelled, true);
                return true;
            }

            RequestStateV1 state;
            NativeCallStatus status;
            if (result != NativeCallStatus.Ok || !TryReadReceipt(request, words, out state, out status)
                || state == RequestStateV1.Ready || !WorldRequestTracker.Terminal(state)
                || (words[3] & RetainedFlag) != 0)
                return false;

            request.TerminalReceipt = Snapshot(request, state, status,
                (words[3] & WorldRequestV1.MayHaveStartedFlag) != 0);
            return true;
        }

        private bool ObserveReceipt(Request request, ulong[] words)
        {
            RequestStateV1 state;
            NativeCallStatus status;
            if (!TryReadReceipt(request, words, out state, out status)) return false;
            if (state == RequestStateV1.Ready)
            {
                EntityStateV1 observed;
                if (!TryReadEntity(request, words, false, out observed)) return false;
                request.HandleLow = observed.HandleLow;
                request.HandleHigh = observed.HandleHigh;
            }

            request.NativeStarted = (words[3] & WorldRequestV1.MayHaveStartedFlag) != 0;
            bool retained = (words[3] & RetainedFlag) != 0;
            bool terminal = WorldRequestTracker.Terminal(state);
            WorldRequestV1 receipt = Snapshot(request, state, status, request.NativeStarted);
            request.Quiescent = terminal && !retained;
            request.Cancelling = terminal && retained;
            if (request.Cancelling)
            {
                // Publish the original receipt only after SpawnCancel confirms cleanup.
                request.TerminalReceipt = receipt;
                request.Snapshot = Snapshot(request, RequestStateV1.Pending,
                    NativeCallStatus.Ok, request.NativeStarted);
            }
            else
            {
                request.Snapshot = receipt;
            }
            return true;
        }

        private bool TryReadReceipt(Request request, ulong[] words, out RequestStateV1 state,
            out NativeCallStatus status)
        {
            state = (RequestStateV1)words[1];
            status = (NativeCallStatus)unchecked((int)words[2]);
            if (words[0] != request.Snapshot.RequestId || words[4] != (ulong)request.Kind
                || words[5] != request.Snapshot.ModelKey || words[13] != 0 || words[14] != 0
                || words[15] != _ownerGeneration || (words[3] & ~ReceiptFlags) != 0
                || words[1] < (ulong)RequestStateV1.Pending || words[1] > (ulong)RequestStateV1.Cancelled)
                return false;

            if (words[2] != unchecked((ulong)(long)(int)status) || !NativeCallStatusInfo.IsKnown(status)
                || (request.NativeStarted && (words[3] & WorldRequestV1.MayHaveStartedFlag) == 0))
                return false;

            if (state == RequestStateV1.Ready)
                return status == NativeCallStatus.Ok && words[3] == WorldRequestV1.MayHaveStartedFlag;
            for (int index = 6; index <= 12; index++)
                if (words[index] != 0) return false;
            return ValidReceiptStatus(state, status);
        }

        private bool TryReadEntity(Request request, ulong[] words, bool refresh, out EntityStateV1 state)
        {
            state = null;
            ulong handleLow = words[10];
            ulong handleHigh = words[11];
            float x, y, z, heading;
            if (!TryFloat(words[6], out x) || !TryFloat(words[7], out y)
                || !TryFloat(words[8], out z) || !TryFloat(words[12], out heading)
                || words[9] > int.MaxValue || (handleLow == 0 && handleHigh == 0))
                return false;
            if (refresh)
            {
                if (handleLow != request.HandleLow || handleHigh != request.HandleHigh) return false;
            }
            else
            {
                // Match the owned-hit queue's placement tolerance for the create receipt.
                float dx = x - request.Target.X;
                float dy = y - request.Target.Y;
                float dz = z - request.Target.Z;
                if (dx * dx + dy * dy + dz * dz > 100f) return false;
            }

            state = new EntityStateV1
            {
                Snapshot = new EntitySnapshotV1(_ownerGeneration,
                    LiveSpawnIdentity.IssuanceBit | request.Snapshot.RequestId,
                    NativeCallStatus.Ok, request.Kind, request.Snapshot.ModelKey,
                    new WorldPositionV1(x, y, z), heading),
                Fields = EntityFieldsV1.Exists | EntityFieldsV1.Health | EntityFieldsV1.FullHandle,
                Exists = true,
                Health = (int)words[9],
                HandleLow = handleLow,
                HandleHigh = handleHigh,
                NativeHandleLow = handleLow,
                NativeHandleHigh = handleHigh
            };
            return true;
        }

        public EntityStateV1 GetEntityState(ulong entityGeneration, ulong entityIssuance)
        {
            Request request = FindEntity(entityGeneration, entityIssuance);
            if (request == null || request.Deleted)
                return StateFailure(entityGeneration, entityIssuance, NativeCallStatus.StaleRequest);
            if (request.DeletePending)
                return StateFailure(entityGeneration, entityIssuance, NativeCallStatus.NotReady);

            ulong[] words = Words(request.Snapshot.RequestId);
            NativeCallStatus status = Invoke(FacadeNativeOps.SpawnPoll, words);
            if (status != NativeCallStatus.Ok)
                return StateFailure(entityGeneration, entityIssuance, status);
            RequestStateV1 receiptState;
            if (!TryReadReceipt(request, words, out receiptState, out status))
                return StateFailure(entityGeneration, entityIssuance, NativeCallStatus.BadState);
            if (receiptState != RequestStateV1.Ready)
                return StateFailure(entityGeneration, entityIssuance,
                    receiptState == RequestStateV1.Pending ? NativeCallStatus.NotReady : status);

            EntityStateV1 state;
            return TryReadEntity(request, words, true, out state) ? state
                : StateFailure(entityGeneration, entityIssuance, NativeCallStatus.BadState);
        }

        public NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance,
            uint timeoutMilliseconds)
        {
            Request request = FindEntity(entityGeneration, entityIssuance);
            if (request == null || request.Deleted) return NativeCallStatus.StaleRequest;
            // The wire delete uses the owned ticket's deadline policy.
            NativeCallStatus status = InvokeCleanup(FacadeNativeOps.SpawnDelete, request.Snapshot.RequestId);
            request.Deleted = status == NativeCallStatus.Ok;
            request.DeletePending = !request.Deleted;
            return status == NativeCallStatus.StaleRequest || status == NativeCallStatus.NotFound
                ? NativeCallStatus.Fault : status;
        }

        private Request FindEntity(ulong generation, ulong issuance)
        {
            Request request;
            return generation == _ownerGeneration && (issuance & LiveSpawnIdentity.IssuanceBit) != 0
                && _requests.TryGetValue(issuance & ~LiveSpawnIdentity.IssuanceBit, out request)
                && request.Snapshot.State == RequestStateV1.Ready ? request : null;
        }

        public ModelReadinessV1 GetModelReadiness(ulong modelKey)
        {
            return new ModelReadinessV1(modelKey, false, NativeCallStatus.Unsupported);
        }

        public NativeCallStatus ReleaseModel(ulong modelKey) { return NativeCallStatus.Unsupported; }

        public NativeCallStatus PlaceEntity(ulong entityGeneration, ulong entityIssuance,
            WorldPositionV1 position, float headingDegrees) { return NativeCallStatus.Unsupported; }

        public NativeCallStatus Close()
        {
            _closing = true;
            NativeCallStatus status = _needsClose
                ? InvokeCleanup(FacadeNativeOps.SpawnClose, 0) : NativeCallStatus.Ok;
            if (status == NativeCallStatus.Ok)
            {
                _needsClose = false;
                _closed = true;
                _requests.Clear();
            }
            return status;
        }

        private NativeCallStatus EnsureOpen()
        {
            if (!IsAvailable) return NativeCallStatus.Unsupported;
            if (_opened) return NativeCallStatus.Ok;
            ulong[] words = Words(0);
            NativeCallStatus status = Invoke(FacadeNativeOps.SpawnOpen, words);
            _needsClose |= status == NativeCallStatus.Ok || status == NativeCallStatus.Fault;
            if (status == NativeCallStatus.Ok)
            {
                _opened = words[0] == 1 && ValidSimpleReply(words);
                if (!_opened)
                {
                    _submissionFaulted = true;
                    return NativeCallStatus.BadState;
                }
            }
            else if (status == NativeCallStatus.Fault)
            {
                _submissionFaulted = true;
            }
            return status == NativeCallStatus.InvalidArgument ? NativeCallStatus.Unsupported : status;
        }

        private ulong[] Words(ulong first)
        {
            ulong[] words = new ulong[HostFacadeCallbacks.WordCount];
            words[0] = first;
            words[15] = _ownerGeneration;
            return words;
        }

        private NativeCallStatus Invoke(uint operation, ulong[] words)
        {
            try
            {
                NativeCallStatus status = (NativeCallStatus)_callbacks.Invoke(operation, words, null);
                return NativeCallStatusInfo.IsKnown(status) ? status : NativeCallStatus.Fault;
            }
            catch (Exception) { return NativeCallStatus.Fault; }
        }

        private NativeCallStatus InvokeCleanup(uint operation, ulong id)
        {
            ulong[] words = Words(id);
            NativeCallStatus status = Invoke(operation, words);
            if (status == NativeCallStatus.Ok && (words[0] != 0 || !ValidSimpleReply(words)))
                return NativeCallStatus.Fault;
            return status;
        }

        private bool ValidSimpleReply(ulong[] words)
        {
            for (int index = 1; index < 15; index++)
                if (words[index] != 0) return false;
            return words[15] == _ownerGeneration;
        }

        private static WorldRequestV1 Snapshot(Request request, RequestStateV1 state,
            NativeCallStatus status, bool started)
        {
            bool ready = state == RequestStateV1.Ready;
            started |= (request.Snapshot.Flags & WorldRequestV1.MayHaveStartedFlag) != 0;
            return new WorldRequestV1(request.Snapshot.RequestId, request.Snapshot.OwnerGeneration,
                state, status, request.Snapshot.ModelKey, ready ? request.Snapshot.OwnerGeneration : 0,
                ready ? LiveSpawnIdentity.IssuanceBit | request.Snapshot.RequestId : 0, started);
        }

        private static EntityStateV1 StateFailure(ulong generation, ulong issuance, NativeCallStatus status)
        {
            return new EntityStateV1 { Snapshot = new EntitySnapshotV1(generation, issuance, status) };
        }

        private static bool ValidReceiptStatus(RequestStateV1 state, NativeCallStatus status)
        {
            switch (state)
            {
                case RequestStateV1.Pending: return status == NativeCallStatus.Ok;
                case RequestStateV1.Failed: return FailedStatus(status) == status;
                case RequestStateV1.TimedOut: return status == NativeCallStatus.TimedOut;
                case RequestStateV1.Cancelled: return status == NativeCallStatus.Cancelled;
                default: return false;
            }
        }

        private static NativeCallStatus FailedStatus(NativeCallStatus status)
        {
            return status == NativeCallStatus.Ok || status == NativeCallStatus.Cancelled
                || status == NativeCallStatus.TimedOut ? NativeCallStatus.BadState : status;
        }

        private static AsyncSpawnObservation Reject(ulong model, NativeCallStatus status, bool started = false)
        {
            return new AsyncSpawnObservation(WorldServiceProxy.Failure(model, FailedStatus(status), started), !started);
        }

        private static ulong FloatWord(float value)
        {
            return BitConverter.ToUInt32(BitConverter.GetBytes(value), 0);
        }

        private static bool TryFloat(ulong word, out float value)
        {
            value = 0;
            if (word > uint.MaxValue) return false;
            value = BitConverter.ToSingle(BitConverter.GetBytes((uint)word), 0);
            return WorldServiceProxy.Finite(value);
        }
    }
}
