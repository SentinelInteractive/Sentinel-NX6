using System;
using System.Collections.Generic;
using System.Diagnostics;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // The host's execution phase advances native work. Poll only observes it.
    // Receipt completion has no quiescence bit; only the host's owner-close
    // acknowledgement can discharge native work during generation teardown.
    internal sealed class ManagedNativeAsyncSpawnBackend : IAsyncSpawnBackend
    {
        private const uint MaintenanceTimeoutMilliseconds = 5000;
        private readonly ulong _ownerGeneration;
        private readonly HostNativeCallbacks _callbacks;
        private readonly Dictionary<ulong, Request> _requests = new Dictionary<ulong, Request>();
        private readonly HashSet<ulong> _entities = new HashSet<ulong>();
        private readonly HashSet<ulong> _issuedEntities = new HashSet<ulong>();
        private readonly HashSet<ulong> _nativeRequests = new HashSet<ulong>();
        private ulong _nextRequestId;
        private ulong _nativeOwnerGeneration;
        private bool _closing;
        private bool _hostClosed;
        private bool _uncertainWork;
        private bool _callbackActive;
        private bool _nativeWorkIssued;

        private enum Stage
        {
            AcquireModel,
            WaitForModel,
            SubmitSpawn,
            PollSpawn
        }

        private sealed class Request
        {
            internal AsyncSpawnSubmission Submission;
            internal ulong Id;
            internal long AcceptedAt;
            internal Stage Stage;
            internal WorldRequestV1 Snapshot;
            internal bool Started;
            internal bool ModelHeld;
            internal bool ReleaseUncertain;
            internal bool HasReceipt;
            internal NativeRequestIdNative Receipt;
            internal bool HasCompletion;
            internal NativeCompletionNative Completion;
            internal bool Quiescent;
            internal ulong EntityIssuance;
        }

        internal ManagedNativeAsyncSpawnBackend(ulong ownerGeneration, HostNativeCallbacks callbacks)
        {
            if (ownerGeneration == 0 || callbacks == null)
            {
                throw new ArgumentException("a generation and native callbacks are required");
            }
            _ownerGeneration = ownerGeneration;
            _callbacks = callbacks;
        }

        public bool IsAvailable { get { return true; } }

        public AsyncSpawnObservation Submit(AsyncSpawnSubmission submission)
        {
            if (_callbackActive || _closing || _hostClosed || _uncertainWork)
            {
                return Rejected(submission.ModelKey,
                    _uncertainWork ? NativeCallStatus.Fault : NativeCallStatus.BadState);
            }
            if (submission.ModelKey == 0 || submission.TimeoutMilliseconds == 0
                || submission.TimeoutMilliseconds > WorldRequestV1.MaximumTimeoutMilliseconds
                || !WorldServiceProxy.Finite(submission.Position.X)
                || !WorldServiceProxy.Finite(submission.Position.Y)
                || !WorldServiceProxy.Finite(submission.Position.Z)
                || !WorldServiceProxy.Finite(submission.HeadingDegrees)
                || (submission.Operation != AsyncSpawnOperation.Model
                    && submission.Operation != AsyncSpawnOperation.Ped
                    && submission.Operation != AsyncSpawnOperation.Vehicle))
            {
                return Rejected(submission.ModelKey, NativeCallStatus.InvalidArgument);
            }
            if (_requests.Count >= WorldServiceProxy.MaximumRetainedRequests
                || _nextRequestId == ulong.MaxValue)
            {
                return Rejected(submission.ModelKey, NativeCallStatus.LimitExceeded);
            }
            Request request = new Request();
            request.Id = ++_nextRequestId;
            request.Submission = submission;
            request.AcceptedAt = Stopwatch.GetTimestamp();
            request.Stage = Stage.AcquireModel;
            request.Snapshot = Snapshot(request, RequestStateV1.Requested, NativeCallStatus.Ok);
            _requests.Add(request.Id, request);
            return Observe(request);
        }

        public ModelReadinessV1 GetModelReadiness(ulong modelKey)
        {
            if (modelKey == 0 || _callbackActive || _closing || _hostClosed || _uncertainWork)
            {
                return new ModelReadinessV1(modelKey, false, modelKey == 0
                    ? NativeCallStatus.InvalidArgument : _uncertainWork
                        ? NativeCallStatus.Fault : NativeCallStatus.BadState);
            }
            bool ready;
            bool started;
            NativeCallStatus status = ReadModel(modelKey, MaintenanceTimeoutMilliseconds,
                out ready, out started);
            return new ModelReadinessV1(modelKey, ready, status);
        }

        public AsyncSpawnObservation Poll(ulong requestId)
        {
            Request request;
            if (!_requests.TryGetValue(requestId, out request))
            {
                return Rejected(0, NativeCallStatus.StaleRequest);
            }
            if (_hostClosed)
            {
                return Observe(request);
            }
            if (_callbackActive)
            {
                _uncertainWork = true;
                Fail(request, NativeCallStatus.BadState, true);
                return Observe(request);
            }
            if (Terminal(request))
            {
                MaintainTerminal(request);
                return Observe(request);
            }
            if (_closing || _uncertainWork || Remaining(request) == 0)
            {
                return Stop(request, _closing || _uncertainWork
                    ? RequestStateV1.Cancelled : RequestStateV1.TimedOut);
            }
            AdvanceRequest(request);
            return Observe(request);
        }

        public AsyncSpawnObservation Cancel(ulong requestId)
        {
            Request request;
            if (!_requests.TryGetValue(requestId, out request))
            {
                return Rejected(0, NativeCallStatus.StaleRequest);
            }
            if (_callbackActive)
            {
                _uncertainWork = true;
                Fail(request, NativeCallStatus.BadState, true);
                return Observe(request);
            }
            if (_hostClosed || Terminal(request))
            {
                return Observe(request);
            }
            return Stop(request, RequestStateV1.Cancelled);
        }

        public NativeCallStatus ReleaseModel(ulong modelKey)
        {
            if (modelKey == 0)
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (_callbackActive || _hostClosed)
            {
                return NativeCallStatus.BadState;
            }
            foreach (Request request in _requests.Values)
            {
                if (request.Submission.ModelKey == modelKey && request.ModelHeld)
                {
                    return ReleaseHold(request);
                }
            }
            return NativeCallStatus.BadState;
        }

        public NativeCallStatus PlaceEntity(ulong entityGeneration, ulong entityIssuance,
            WorldPositionV1 position, float headingDegrees)
        {
            if (!WorldServiceProxy.Finite(position.X) || !WorldServiceProxy.Finite(position.Y)
                || !WorldServiceProxy.Finite(position.Z) || !WorldServiceProxy.Finite(headingDegrees))
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (_callbackActive || _closing || _hostClosed)
            {
                return NativeCallStatus.BadState;
            }
            if (entityGeneration != _ownerGeneration || !_entities.Contains(entityIssuance))
            {
                return NativeCallStatus.StaleRequest;
            }
            NativeCallV1 call = NewCall(NativeId.SetEntityPosition, MaintenanceTimeoutMilliseconds);
            call.Arguments.Slot00 = entityIssuance;
            SetPlacement(ref call, position, headingDegrees);
            NativeRequestIdNative receipt;
            return InvokeSynchronous(ref call, out receipt);
        }

        private NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance)
        {
            return DeleteEntity(entityGeneration, entityIssuance, MaintenanceTimeoutMilliseconds);
        }

        public NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance,
            uint timeoutMilliseconds)
        {
            if (timeoutMilliseconds == 0
                || timeoutMilliseconds > NativeCallV1.MaximumTimeoutMilliseconds)
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (entityGeneration != _ownerGeneration || entityIssuance == 0
                || !_entities.Contains(entityIssuance))
            {
                return NativeCallStatus.StaleRequest;
            }
            if (_callbackActive || _hostClosed)
            {
                return NativeCallStatus.BadState;
            }
            NativeCallV1 call = NewCall(NativeId.DeleteEntity, timeoutMilliseconds);
            call.Arguments.Slot00 = entityIssuance;
            NativeRequestIdNative receipt;
            NativeCallStatus status = InvokeSynchronous(ref call, out receipt);
            if (status == NativeCallStatus.Ok)
            {
                _entities.Remove(entityIssuance);
            }
            return status;
        }

        public NativeCallStatus Close()
        {
            if (_callbackActive)
            {
                return NativeCallStatus.NotReady;
            }
            _closing = true;
            if (_hostClosed)
            {
                return NativeCallStatus.Ok;
            }
            foreach (Request request in _requests.Values)
            {
                if (!Terminal(request))
                {
                    Stop(request, RequestStateV1.Cancelled);
                }
                else
                {
                    MaintainTerminal(request);
                }
                if (request.ModelHeld)
                {
                    ReleaseHold(request);
                }
            }
            foreach (ulong entity in new List<ulong>(_entities))
            {
                DeleteEntity(_ownerGeneration, entity);
            }
            // Even Ready/Failed callbacks omit task/cleanup quiescence. Never
            // substitute them for the Rust owner's close/advance proof.
            if (_nativeWorkIssued || _uncertainWork || _entities.Count != 0)
            {
                return NativeCallStatus.NotReady;
            }
            foreach (Request request in _requests.Values)
            {
                if (request.ModelHeld)
                {
                    return NativeCallStatus.NotReady;
                }
            }
            return NativeCallStatus.Ok;
        }

        // Called only by the native host through Inspect operation 5 after
        // close_owner/advance have proved cleanup_complete for this callback
        // context. This is an explicit host assertion, never a receipt inference.
        internal NativeCallStatus ConfirmHostOwnerClosed()
        {
            if (_callbackActive || !_closing)
            {
                return NativeCallStatus.NotReady;
            }
            _hostClosed = true;
            _uncertainWork = false;
            _entities.Clear();
            foreach (Request request in _requests.Values)
            {
                request.ModelHeld = false;
                Finish(request, RequestStateV1.Cancelled, NativeCallStatus.Cancelled);
            }
            return NativeCallStatus.Ok;
        }

        private void AdvanceRequest(Request request)
        {
            uint timeout = Remaining(request);
            if (timeout == 0)
            {
                Stop(request, RequestStateV1.TimedOut);
                return;
            }
            NativeCallStatus status;
            NativeRequestIdNative receipt;
            if (request.Stage == Stage.AcquireModel)
            {
                // Exactly one RequestModel call per accepted world operation.
                // Subsequent polls observe readiness without acquiring a hold.
                NativeCallV1 call = NewCall(NativeId.RequestModel, timeout);
                call.Arguments.Slot00 = request.Submission.ModelKey;
                status = InvokeSynchronous(ref call, out receipt);
                request.Started |= (call.Flags & NativeCallV1.StartedFlag) != 0;
                if (status == NativeCallStatus.Ok)
                {
                    request.ModelHeld = true;
                    request.Stage = Stage.WaitForModel;
                    request.Snapshot = Snapshot(request, RequestStateV1.Pending, NativeCallStatus.Ok);
                }
                else
                {
                    Fail(request, status);
                }
                return;
            }
            if (request.Stage == Stage.WaitForModel)
            {
                bool ready;
                bool started;
                status = ReadModel(request.Submission.ModelKey, timeout, out ready, out started);
                request.Started |= started;
                if (status == NativeCallStatus.Ok && ready)
                {
                    if (request.Submission.Operation == AsyncSpawnOperation.Model)
                    {
                        Finish(request, RequestStateV1.Ready, NativeCallStatus.Ok);
                    }
                    else
                    {
                        request.Stage = Stage.SubmitSpawn;
                    }
                }
                else if (status != NativeCallStatus.Ok && status != NativeCallStatus.NotReady)
                {
                    Fail(request, status);
                    ReleaseHold(request);
                }
                return;
            }
            if (request.Stage == Stage.SubmitSpawn)
            {
                NativeId id = request.Submission.Operation == AsyncSpawnOperation.Ped
                    ? NativeId.CreatePedFromModelAsync : NativeId.CreateVehicleAsync;
                NativeCallV1 call = NewCall(id, timeout);
                call.Arguments.Slot00 = request.Submission.ModelKey;
                SetPlacement(ref call, request.Submission.Position, request.Submission.HeadingDegrees);
                status = Invoke(ref call, out receipt);
                request.Started |= (call.Flags & NativeCallV1.StartedFlag) != 0;
                if (Issued(receipt))
                {
                    if (status != NativeCallStatus.NotReady || call.Flags != 0
                        || !call.Returns.Equals(new NativeReturnSlotsV1()) || !AcceptReceipt(receipt))
                    {
                        // A rejected receipt requires owner-close proof, but
                        // grants no authority to poll, cancel or publish an entity.
                        _uncertainWork = true;
                        Fail(request, NativeCallStatus.BadState, true);
                    }
                    else
                    {
                        request.Receipt = receipt;
                        request.HasReceipt = true;
                        request.Stage = Stage.PollSpawn;
                        request.Snapshot = Snapshot(request, RequestStateV1.Pending, NativeCallStatus.Ok);
                    }
                    // Rust acquired its own task model hold before issuing the
                    // receipt. Dropping this client hold cannot invalidate it.
                    ReleaseHold(request);
                }
                else if (status != NativeCallStatus.NotReady || call.Flags != 0)
                {
                    if (status == NativeCallStatus.Ok || status == NativeCallStatus.NotReady)
                    {
                        _uncertainWork = true;
                        status = NativeCallStatus.BadState;
                    }
                    if ((call.Flags & NativeCallV1.StartedFlag) != 0)
                    {
                        _uncertainWork = true;
                    }
                    Fail(request, status);
                    ReleaseHold(request);
                }
                return;
            }
            ReadCompletion(request, false, true);
        }

        private AsyncSpawnObservation Stop(Request request, RequestStateV1 state)
        {
            if (request.HasReceipt && !_hostClosed)
            {
                ReadCompletion(request, true, true);
                if (request.Snapshot.State == RequestStateV1.Ready)
                {
                    return Observe(request);
                }
            }
            Finish(request, state, state == RequestStateV1.TimedOut
                ? NativeCallStatus.TimedOut : NativeCallStatus.Cancelled);
            if (request.ModelHeld)
            {
                ReleaseHold(request);
            }
            return Observe(request);
        }

        private void MaintainTerminal(Request request)
        {
            if (request.HasReceipt)
            {
                ReadCompletion(request, _closing, false);
            }
            if (request.ModelHeld && (_closing || request.Snapshot.State != RequestStateV1.Ready))
            {
                ReleaseHold(request);
            }
        }

        private void ReadCompletion(Request request, bool cancel, bool publish)
        {
            if (_callbackActive)
            {
                _uncertainWork = true;
                Fail(request, NativeCallStatus.BadState, true);
                return;
            }
            NativeCompletionNative completion;
            int status;
            _callbackActive = true;
            try
            {
                status = cancel
                    ? _callbacks.Cancel(request.Receipt, out completion)
                    : _callbacks.Poll(request.Receipt, out completion);
            }
            catch (Exception)
            {
                _uncertainWork = true;
                Fail(request, NativeCallStatus.Fault, true);
                return;
            }
            finally
            {
                _callbackActive = false;
            }
            try
            {
                if (!ValidCompletion(request, completion, status))
                {
                    _uncertainWork = true;
                    Fail(request, NativeCallStatus.BadState, true);
                    return;
                }
                request.Completion = completion;
                request.HasCompletion = true;
                RequestStateV1 state = (RequestStateV1)completion.State;
                ulong entity = state == RequestStateV1.Ready ? completion.Returns.Slot00 : 0;
                if (entity != 0 && request.EntityIssuance == 0)
                {
                    if (!_issuedEntities.Add(entity) || !_entities.Add(entity))
                    {
                        _uncertainWork = true;
                        Fail(request, NativeCallStatus.Duplicate, true);
                        return;
                    }
                    request.EntityIssuance = entity;
                }
                if (!publish || Terminal(request))
                {
                    if (entity != 0 && _entities.Contains(entity)
                        && (_closing || request.Snapshot.State != RequestStateV1.Ready))
                    {
                        DeleteEntity(_ownerGeneration, entity);
                    }
                    return;
                }
                request.Started |= (completion.Flags & NativeCallV1.StartedFlag) != 0;
                if (state == RequestStateV1.Ready)
                {
                    NativeCallStatus placement = _closing ? NativeCallStatus.Ok
                        : PlaceEntity(_ownerGeneration, entity,
                            request.Submission.Position, request.Submission.HeadingDegrees);
                    if (placement != NativeCallStatus.Ok)
                    {
                        Fail(request, placement);
                        DeleteEntity(_ownerGeneration, entity);
                        return;
                    }
                    request.Snapshot = Snapshot(request, RequestStateV1.Ready,
                        NativeCallStatus.Ok, entity);
                }
                else if (WorldRequestTracker.Terminal(state))
                {
                    Finish(request, state, (NativeCallStatus)completion.Status);
                }
                else
                {
                    request.Snapshot = Snapshot(request, RequestStateV1.Pending, NativeCallStatus.Ok);
                }
            }
            catch (Exception)
            {
                _uncertainWork = true;
                Fail(request, NativeCallStatus.Fault, true);
            }
        }

        private static bool ValidCompletion(Request request, NativeCompletionNative next, int status)
        {
            bool terminal = next.State >= (uint)RequestStateV1.Ready;
            NativeCallStatus outcome = (NativeCallStatus)next.Status;
            if (next.Size != NativeCompletionNative.ByteSize
                || next.Version != NativeCompletionNative.RecordVersion
                || next.OwnerGeneration != request.Receipt.OwnerGeneration
                || next.RequestId != request.Receipt.RequestId
                || next.State > (uint)RequestStateV1.Cancelled
                || (next.Flags & ~NativeCallV1.StartedFlag) != 0
                || !NativeCallStatusInfo.IsKnown(outcome)
                || status != (terminal ? next.Status : (int)NativeCallStatus.NotReady)
                || (!terminal && outcome != NativeCallStatus.Ok)
                || (next.State == (uint)RequestStateV1.Requested && next.Flags != 0)
                || (next.State == (uint)RequestStateV1.Pending && next.Flags == 0)
                || (next.State == (uint)RequestStateV1.Ready
                    ? outcome != NativeCallStatus.Ok || next.ReturnCount != 1
                        || next.Returns.Slot00 == 0 || next.Flags == 0
                    : next.ReturnCount != 0 || next.Returns.Slot00 != 0)
                || (next.State == (uint)RequestStateV1.Failed
                    && ((int)outcome >= 0 || outcome == NativeCallStatus.TimedOut
                        || outcome == NativeCallStatus.Cancelled))
                || (next.State == (uint)RequestStateV1.TimedOut && outcome != NativeCallStatus.TimedOut)
                || (next.State == (uint)RequestStateV1.Cancelled && outcome != NativeCallStatus.Cancelled)
                || next.Returns.Slot01 != 0 || next.Returns.Slot02 != 0
                || next.Returns.Slot03 != 0 || next.Returns.Slot04 != 0
                || next.Returns.Slot05 != 0 || next.Returns.Slot06 != 0 || next.Returns.Slot07 != 0)
            {
                return false;
            }
            if (!request.HasCompletion)
            {
                return true;
            }
            NativeCompletionNative previous = request.Completion;
            return (previous.Flags & ~next.Flags) == 0
                && (previous.State != (uint)RequestStateV1.Pending
                    || next.State != (uint)RequestStateV1.Requested)
                && (previous.State < (uint)RequestStateV1.Ready
                    || (next.State == previous.State && next.Status == previous.Status
                        && next.Flags == previous.Flags && next.ReturnCount == previous.ReturnCount
                        && next.Returns.Equals(previous.Returns)));
        }

        private NativeCallStatus ReadModel(ulong modelKey, uint timeout,
            out bool ready, out bool started)
        {
            NativeCallV1 call = NewCall(NativeId.HasModelLoaded, timeout);
            call.Arguments.Slot00 = modelKey;
            NativeRequestIdNative receipt;
            NativeCallStatus status = InvokeSynchronous(ref call, out receipt);
            started = (call.Flags & NativeCallV1.StartedFlag) != 0;
            ready = false;
            if (status == NativeCallStatus.Ok)
            {
                if (call.Returns.Slot00 > 1)
                {
                    _uncertainWork = true;
                    return NativeCallStatus.BadState;
                }
                ready = call.Returns.Slot00 == 1;
            }
            return status;
        }

        private NativeCallStatus ReleaseHold(Request request)
        {
            if (!request.ModelHeld)
            {
                return NativeCallStatus.Ok;
            }
            if (request.ReleaseUncertain)
            {
                return NativeCallStatus.NotReady;
            }
            NativeCallV1 call = NewCall(NativeId.ReleaseModel, MaintenanceTimeoutMilliseconds);
            call.Arguments.Slot00 = request.Submission.ModelKey;
            NativeRequestIdNative receipt;
            NativeCallStatus status = InvokeSynchronous(ref call, out receipt);
            if (status == NativeCallStatus.Ok)
            {
                request.ModelHeld = false;
            }
            else if ((call.Flags & NativeCallV1.StartedFlag) != 0)
            {
                // A lost release acknowledgement must not decrement another
                // request's hold on a retry. The owner-close proof resolves it.
                request.ReleaseUncertain = true;
                _uncertainWork = true;
            }
            return status;
        }

        private NativeCallStatus InvokeSynchronous(ref NativeCallV1 call, out NativeRequestIdNative receipt)
        {
            NativeCallStatus status = Invoke(ref call, out receipt);
            if (Issued(receipt) || (status == NativeCallStatus.Ok && call.Flags != NativeCallV1.StartedFlag))
            {
                _uncertainWork = true;
                call.Flags |= NativeCallV1.StartedFlag;
                return NativeCallStatus.BadState;
            }
            return status;
        }

        private NativeCallStatus Invoke(ref NativeCallV1 call, out NativeRequestIdNative receipt)
        {
            NativeCallV1 input = call;
            receipt = NativeRequestIdNative.Initialized();
            if (_callbackActive)
            {
                _uncertainWork = true;
                call.Flags |= NativeCallV1.StartedFlag;
                return NativeCallStatus.BadState;
            }
            _callbackActive = true;
            try
            {
                int status = _callbacks.Call(ref call, out receipt);
                _nativeWorkIssued |= Issued(receipt);
                if (!NativeCallValidation.ValidResponse(input, call, status)
                    || receipt.Size != NativeRequestIdNative.ByteSize
                    || receipt.Version != NativeRequestIdNative.RecordVersion
                    || ((receipt.OwnerGeneration == 0) != (receipt.RequestId == 0)))
                {
                    _uncertainWork = true;
                    call.Flags |= NativeCallV1.StartedFlag;
                    return NativeCallStatus.BadState;
                }
                if (input.NativeId == (ulong)NativeId.RequestModel
                    && status != (int)NativeCallStatus.Ok
                    && (call.Flags & NativeCallV1.StartedFlag) != 0
                    && status != (int)NativeCallStatus.LimitExceeded)
                {
                    _uncertainWork = true;
                }
                return (NativeCallStatus)status;
            }
            catch (Exception)
            {
                _uncertainWork = true;
                call.Flags |= NativeCallV1.StartedFlag;
                return NativeCallStatus.Fault;
            }
            finally
            {
                _callbackActive = false;
            }
        }

        private bool AcceptReceipt(NativeRequestIdNative receipt)
        {
            if (_nativeOwnerGeneration == 0)
            {
                _nativeOwnerGeneration = receipt.OwnerGeneration;
            }
            return receipt.OwnerGeneration == _nativeOwnerGeneration
                && _nativeRequests.Add(receipt.RequestId);
        }

        private static bool Issued(NativeRequestIdNative receipt)
        {
            return receipt.OwnerGeneration != 0 && receipt.RequestId != 0;
        }

        private static NativeCallV1 NewCall(NativeId id, uint timeout)
        {
            return new NativeCallV1(id, NativeCallValidation.ArgumentCount(id),
                NativeCallValidation.ReturnCount(id), timeout);
        }

        private static void SetPlacement(ref NativeCallV1 call, WorldPositionV1 position, float heading)
        {
            call.Arguments.Slot01 = NativeCallValidation.FloatBits(position.X);
            call.Arguments.Slot02 = NativeCallValidation.FloatBits(position.Y);
            call.Arguments.Slot03 = NativeCallValidation.FloatBits(position.Z);
            call.Arguments.Slot04 = NativeCallValidation.FloatBits(heading);
        }

        private static uint Remaining(Request request)
        {
            double elapsed = (double)(Stopwatch.GetTimestamp() - request.AcceptedAt)
                / Stopwatch.Frequency * 1000.0;
            double remaining = request.Submission.TimeoutMilliseconds - elapsed;
            return remaining <= 0 ? 0u : (uint)Math.Ceiling(remaining);
        }

        private WorldRequestV1 Snapshot(Request request, RequestStateV1 state,
            NativeCallStatus status, ulong entity = 0)
        {
            return new WorldRequestV1(request.Id, _ownerGeneration, state, status,
                request.Submission.ModelKey, entity == 0 ? 0 : _ownerGeneration,
                entity, request.Started);
        }

        private void Finish(Request request, RequestStateV1 state, NativeCallStatus status)
        {
            if (!Terminal(request))
            {
                request.Snapshot = Snapshot(request, state, status);
            }
        }

        private void Fail(Request request, NativeCallStatus status, bool uncertainStart = false)
        {
            if (Terminal(request))
            {
                return;
            }
            request.Started |= uncertainStart;
            RequestStateV1 state = status == NativeCallStatus.TimedOut ? RequestStateV1.TimedOut
                : status == NativeCallStatus.Cancelled ? RequestStateV1.Cancelled : RequestStateV1.Failed;
            Finish(request, state, status);
        }

        private static bool Terminal(Request request)
        {
            return WorldRequestTracker.Terminal(request.Snapshot.State);
        }

        private AsyncSpawnObservation Observe(Request request)
        {
            request.Quiescent |= Terminal(request)
                && (_hostClosed || (!request.HasReceipt && !_uncertainWork
                    && (!request.ModelHeld || request.Snapshot.State == RequestStateV1.Ready)));
            return new AsyncSpawnObservation(request.Snapshot, request.Quiescent);
        }

        private AsyncSpawnObservation Rejected(ulong modelKey, NativeCallStatus status)
        {
            return new AsyncSpawnObservation(WorldServiceProxy.Failure(modelKey, status,
                _uncertainWork), !_uncertainWork);
        }
    }
}
