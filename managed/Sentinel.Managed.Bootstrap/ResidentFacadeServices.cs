using System;
using System.Collections.Generic;
using System.Drawing;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Shared word codec for the HostApiV5 facade operations: exactly 16
    // u64 words per call; f32 geometry is one IEEE bit pattern in the low
    // 32 bits of a word (high bits are ignored on decode and written
    // zero on encode).
    internal static class FacadeWordCodec
    {
        internal const int WordCount = 16;

        internal static bool IsValidWords(ulong[] words)
        {
            return words != null && words.Length == WordCount;
        }

        internal static float FloatFromBits(ulong word)
        {
            return BitConverter.ToSingle(BitConverter.GetBytes((uint)word), 0);
        }

        internal static ulong FloatToBits(float value)
        {
            return (ulong)BitConverter.ToUInt32(BitConverter.GetBytes(value), 0);
        }
    }

    internal static class FacadeWrapperReasons
    {
        internal const string GateClosed = "resident facade admission is closed for this generation";
        internal const string Fault = "resident facade service faulted";
        internal const string UnknownStatus = "resident facade service returned an unknown status";
        internal const string Refused = "resident facade service refused the operation without supplying a reason";
    }

    // Resident-mode input observation source over the HostApiV5 facade
    // callback. It implements the existing IInputObservationSource seam,
    // so every focus gate, edge rule, tick-gap rule, and validation in
    // InputServiceProxy applies unchanged; this class only translates
    // each observation to one callback operation:
    //   op 1 focus:   words[0] out 0 unavailable / 1 unfocused / 2 focused
    //   op 2 key:     words[0]=VK in; words[1]=down (0/1), words[2]=tick out
    //   op 3 control: words[0]=group, words[1]=control in; words[2]=f32
    //                 value bits, words[3]=disabled (0/1), words[4]=tick out
    //   op 4 disable: words[0]=group, words[1]=control, words[2]=bool in
    //   op 5 tick:    words[0]=current tick out
    //
    // Tick handling: TryGetTick is op 5 only (confirmed by the host
    // side). There is deliberately no fallback to a tick cached from an
    // op 2/op 3 sample: a stale tick would manufacture exactly the
    // TickMismatch/gap behaviour the proxy exists to refuse honestly.
    // A host that does not answer op 5 simply makes control queries
    // ControlMapUnavailable through the proxy. (The cache below is
    // retained only as a diagnostic/test hook.) Focus and sample faults have
    // no status channel in this seam: a non-Ok op 1 reads as
    // Unavailable (the proxy maps it to the exact FocusUnavailable
    // Unsupported reason), a non-Ok op 2/op 3 reads as "no sample"
    // (false), and an out-of-range word (down/disabled not 0/1, wrong
    // word count, unknown focus word) is refused the same way rather
    // than interpreted. All transport calls are serialized on one gate;
    // InputServiceProxy already serializes its source calls, so this is
    // belt and braces for direct callers. Transport exceptions propagate
    // to InputServiceProxy, which contains them as Fault/SourceFault.
    internal sealed class ResidentInputObservationSource : IInputObservationSource
    {
        private readonly IFacadeNativeCallbackV1 _callbacks;
        private readonly object _gate = new object();
        private ulong _lastObservedTick;
        private bool _hasLastObservedTick;

        internal ResidentInputObservationSource(IFacadeNativeCallbackV1 callbacks)
        {
            if (callbacks == null)
            {
                throw new ArgumentNullException("callbacks");
            }
            _callbacks = callbacks;
        }

        internal bool HasLastObservedTick
        {
            get { lock (_gate) { return _hasLastObservedTick; } }
        }

        internal ulong LastObservedTick
        {
            get { lock (_gate) { return _lastObservedTick; } }
        }

        public InputFocusState GetFocusState(out string reason)
        {
            reason = null;
            ulong[] words = new ulong[FacadeWordCodec.WordCount];
            ulong[] result;
            int status;
            lock (_gate)
            {
                status = _callbacks.Invoke(FacadeNativeOps.Focus, words, null, out result);
            }
            if (status != (int)NativeCallStatus.Ok || !FacadeWordCodec.IsValidWords(result))
            {
                reason = InputServiceReasons.FocusUnavailable;
                return InputFocusState.Unavailable;
            }
            switch (result[0])
            {
                case 0UL:
                    reason = InputServiceReasons.FocusUnavailable;
                    return InputFocusState.Unavailable;
                case 1UL:
                    return InputFocusState.Unfocused;
                case 2UL:
                    return InputFocusState.Focused;
                default:
                    // Unknown focus word: surface it verbatim as an
                    // out-of-range enum value so InputServiceProxy maps
                    // it to BadState/BadFocusState instead of guessing.
                    return (InputFocusState)result[0];
            }
        }

        public bool TrySampleKey(int virtualKey, out bool isDown)
        {
            isDown = false;
            ulong[] words = new ulong[FacadeWordCodec.WordCount];
            words[0] = (ulong)(uint)virtualKey;
            ulong[] result;
            int status;
            lock (_gate)
            {
                status = _callbacks.Invoke(FacadeNativeOps.Key, words, null, out result);
            }
            if (status != (int)NativeCallStatus.Ok || !FacadeWordCodec.IsValidWords(result)
                || result[1] > 1UL)
            {
                return false;
            }
            isDown = result[1] == 1UL;
            lock (_gate)
            {
                _lastObservedTick = result[2];
                _hasLastObservedTick = true;
            }
            return true;
        }

        public bool TryGetTick(out ulong tickIndex)
        {
            tickIndex = 0UL;
            ulong[] words = new ulong[FacadeWordCodec.WordCount];
            ulong[] result;
            int status;
            lock (_gate)
            {
                status = _callbacks.Invoke(FacadeNativeOps.Tick, words, null, out result);
                if (status == (int)NativeCallStatus.Ok && FacadeWordCodec.IsValidWords(result))
                {
                    tickIndex = result[0];
                    _lastObservedTick = tickIndex;
                    _hasLastObservedTick = true;
                    return true;
                }
            }
            return false;
        }

        public bool TrySampleControl(uint inputGroup, uint control,
            out float value, out bool disabled, out ulong tickIndex)
        {
            value = 0f;
            disabled = false;
            tickIndex = 0UL;
            ulong[] words = new ulong[FacadeWordCodec.WordCount];
            words[0] = inputGroup;
            words[1] = control;
            ulong[] result;
            int status;
            lock (_gate)
            {
                status = _callbacks.Invoke(FacadeNativeOps.Control, words, null, out result);
            }
            if (status != (int)NativeCallStatus.Ok || !FacadeWordCodec.IsValidWords(result)
                || result[3] > 1UL)
            {
                return false;
            }
            value = FacadeWordCodec.FloatFromBits(result[2]);
            disabled = result[3] == 1UL;
            tickIndex = result[4];
            lock (_gate)
            {
                _lastObservedTick = tickIndex;
                _hasLastObservedTick = true;
            }
            return true;
        }

        public bool TrySetControlDisabled(uint inputGroup, uint control, bool disabled)
        {
            ulong[] words = new ulong[FacadeWordCodec.WordCount];
            words[0] = inputGroup;
            words[1] = control;
            words[2] = disabled ? 1UL : 0UL;
            ulong[] result;
            int status;
            lock (_gate)
            {
                status = _callbacks.Invoke(FacadeNativeOps.DisableControl, words, null, out result);
            }
            return status == (int)NativeCallStatus.Ok;
        }
    }

    // Resident graphics enqueue transport: stamps the generation owner
    // token into words[15] and forwards the already-validated command
    // to facade operation 10. The runtime keys its queue by owner, so a
    // generation's queued-but-unflushed draws can be purged by the op 22
    // owner close when the generation unloads. Word shape/payload are
    // built by GraphicsServiceProxy.BuildResidentWords (no duplicated
    // validation or geometry handling here).
    internal sealed class ResidentGraphicsEnqueueSink : IGraphicsEnqueueSink
    {
        internal const string RefusedReason =
            "resident graphics enqueue refused by host without a reason";
        internal const string UnknownStatusReason =
            "resident graphics enqueue returned an unknown status";
        internal const string FaultReason = "resident graphics enqueue faulted";

        private readonly IFacadeNativeCallbackV1 _callbacks;
        private readonly ulong _ownerToken;

        internal ResidentGraphicsEnqueueSink(IFacadeNativeCallbackV1 callbacks, ulong ownerToken)
        {
            if (callbacks == null)
            {
                throw new ArgumentNullException("callbacks");
            }
            _callbacks = callbacks;
            _ownerToken = ownerToken;
        }

        internal ulong OwnerToken { get { return _ownerToken; } }

        public NativeCallStatus Enqueue(uint kind, ulong[] words, byte[] payload, out string reason)
        {
            reason = null;
            if (!FacadeWordCodec.IsValidWords(words))
            {
                reason = "resident graphics enqueue words must be exactly 16";
                return NativeCallStatus.InvalidArgument;
            }
            ulong[] stamped = (ulong[])words.Clone();
            stamped[15] = _ownerToken;
            ulong[] result;
            int status;
            try
            {
                status = _callbacks.Invoke(FacadeNativeOps.Enqueue, stamped, payload, out result);
            }
            catch (Exception)
            {
                reason = FaultReason;
                return NativeCallStatus.Fault;
            }
            if (!NativeCallStatusInfo.IsKnown((NativeCallStatus)status))
            {
                reason = UnknownStatusReason;
                return NativeCallStatus.BadState;
            }
            NativeCallStatus typed = (NativeCallStatus)status;
            if (typed != NativeCallStatus.Ok)
            {
                reason = RefusedReason;
            }
            return typed;
        }
    }

    // Resident resolution source over facade operation 11: words[0]
    // width and words[1] height out. A zero or over-int-range size on an
    // Ok status is malformed host output and becomes BadState; a
    // non-Ok status passes through with the proxy's bounded NotReady /
    // refused reasons (the source supplies only the status-specific
    // NotReady wording). Transport exceptions propagate to
    // GraphicsServiceProxy, which contains them as Fault.
    internal sealed class ResidentGraphicsResolutionSource : IGraphicsResolutionSource
    {
        private readonly IFacadeNativeCallbackV1 _callbacks;

        internal ResidentGraphicsResolutionSource(IFacadeNativeCallbackV1 callbacks)
        {
            if (callbacks == null)
            {
                throw new ArgumentNullException("callbacks");
            }
            _callbacks = callbacks;
        }

        public NativeCallStatus TryGetResolution(out int width, out int height, out string reason)
        {
            width = 0;
            height = 0;
            reason = null;
            ulong[] words = new ulong[FacadeWordCodec.WordCount];
            ulong[] result;
            int status = _callbacks.Invoke(FacadeNativeOps.Resolution, words, null, out result);
            if (!NativeCallStatusInfo.IsKnown((NativeCallStatus)status))
            {
                reason = "resident host resolution query returned an unknown status";
                return NativeCallStatus.BadState;
            }
            NativeCallStatus typed = (NativeCallStatus)status;
            if (typed != NativeCallStatus.Ok)
            {
                reason = typed == NativeCallStatus.NotReady
                    ? GraphicsServiceProxy.ResidentResolutionNotReadyReason
                    : "resident host refused the resolution query without supplying a reason";
                return typed;
            }
            if (!FacadeWordCodec.IsValidWords(result)
                || result[0] == 0UL || result[1] == 0UL
                || result[0] > (ulong)int.MaxValue || result[1] > (ulong)int.MaxValue)
            {
                reason = "resident host reported an invalid resolution";
                return NativeCallStatus.BadState;
            }
            width = (int)result[0];
            height = (int)result[1];
            reason = null;
            return NativeCallStatus.Ok;
        }
    }

    // Resident camera projection over facade operation 12: words[0..2]
    // world xyz f32 bits in, words[3] screen x / words[4] screen y f32
    // bits out, words[15]=owner. Until the host captures a proven
    // camera it answers Unsupported; this source maps that (and any
    // malformed Ok output) to the exact existing projection reason in
    // GraphicsServiceProxy. Exceptions propagate to the proxy.
    internal sealed class ResidentGraphicsWorldProjectionSource : IGraphicsWorldProjectionSource
    {
        private readonly IFacadeNativeCallbackV1 _callbacks;
        private readonly ulong _ownerToken;

        internal ResidentGraphicsWorldProjectionSource(IFacadeNativeCallbackV1 callbacks, ulong ownerToken)
        {
            if (callbacks == null)
            {
                throw new ArgumentNullException("callbacks");
            }
            _callbacks = callbacks;
            _ownerToken = ownerToken;
        }

        public NativeCallStatus WorldToScreen(float worldX, float worldY, float worldZ,
            out float screenX, out float screenY, out string reason)
        {
            screenX = 0f;
            screenY = 0f;
            reason = null;
            ulong[] words = new ulong[FacadeWordCodec.WordCount];
            words[0] = FacadeWordCodec.FloatToBits(worldX);
            words[1] = FacadeWordCodec.FloatToBits(worldY);
            words[2] = FacadeWordCodec.FloatToBits(worldZ);
            words[15] = _ownerToken;
            ulong[] result;
            int status = _callbacks.Invoke(FacadeNativeOps.WorldToScreen, words, null, out result);
            if (!NativeCallStatusInfo.IsKnown((NativeCallStatus)status))
            {
                reason = GraphicsServiceProxy.ProjectionUnavailableReason;
                return NativeCallStatus.BadState;
            }
            NativeCallStatus typed = (NativeCallStatus)status;
            if (typed != NativeCallStatus.Ok)
            {
                reason = typed == NativeCallStatus.Unsupported
                    ? GraphicsServiceProxy.ProjectionUnavailableReason
                    : "resident camera projection refused by host without a reason";
                return typed;
            }
            if (!FacadeWordCodec.IsValidWords(result))
            {
                reason = GraphicsServiceProxy.ProjectionUnavailableReason;
                return NativeCallStatus.BadState;
            }
            screenX = FacadeWordCodec.FloatFromBits(result[3]);
            screenY = FacadeWordCodec.FloatFromBits(result[4]);
            reason = null;
            return NativeCallStatus.Ok;
        }
    }

    // Resident checkpoint synchronization wrapper over the bounded
    // desired-state CheckpointServiceProxy. The inner proxy owns the
    // registry (validation, ids, the 128-record bound) in explicit
    // resident desired-state mode, so registration succeeds without a
    // projector; this wrapper keeps the Rust runtime registry in step
    // and rolls the local store back whenever a host callback refuses:
    //   create: inner create -> op20 upsert; failure deletes the local
    //           record again and returns the host failure.
    //   update: snapshot previous -> inner update -> op20 upsert;
    //           failure re-updates the previous record locally.
    //   delete: snapshot previous -> op21 delete -> inner delete;
    //           failure before the inner delete leaves both sides
    //           untouched, and a failure of the inner delete after a
    //           successful op21 re-upserts the previous record.
    // Wire shape: op20 words[0]=local id, words[1..4]=position xyz +
    // radius f32 bits, words[5]=ARGB, words[6..8]=direction xyz f32
    // bits, words[15]=owner token (runtime keys are (owner, id), so
    // local ids need no global prefix). Op21 words[0]=id, words[15]=
    // owner. A null transport means local-only desired state (the
    // SENTINEL_FACADE_SERVICES=1-without-V5-tail case): no callback is
    // sent and no failure can occur at this layer. All sequences run
    // under one gate so a create/upsert/rollback triple cannot
    // interleave with another mutation of the same registry. This
    // wrapper emits no markers itself: FlushPostPresent delegates to
    // the inner proxy, which without a projector draws nothing (the
    // runtime world producer owns marker production from a proven
    // camera).
    internal sealed class ResidentCheckpointService : MarshalByRefObject, ICheckpointServiceV1
    {
        internal const string UpsertRefusedReason =
            "resident checkpoint upsert refused by host without a reason";
        internal const string DeleteRefusedReason =
            "resident checkpoint delete refused by host without a reason";
        internal const string UnknownStatusReason =
            "resident checkpoint synchronization returned an unknown status";
        internal const string FaultReason = "resident checkpoint synchronization faulted";

        private readonly object _gate = new object();
        private readonly CheckpointServiceProxy _inner;
        private readonly IFacadeNativeCallbackV1 _callbacks;
        private readonly ulong _ownerToken;
        private readonly HashSet<ulong> _liveIds = new HashSet<ulong>();

        internal ResidentCheckpointService(CheckpointServiceProxy inner,
            IFacadeNativeCallbackV1 callbacks, ulong ownerToken)
        {
            if (inner == null)
            {
                throw new ArgumentNullException("inner");
            }
            _inner = inner;
            _callbacks = callbacks;
            _ownerToken = ownerToken;
        }

        internal CheckpointServiceProxy InnerService { get { return _inner; } }

        internal ulong OwnerToken { get { return _ownerToken; } }

        internal int LiveRecordCount
        {
            get { lock (_gate) { return _liveIds.Count; } }
        }

        public NativeCallStatus CreateCheckpoint(CheckpointRecordV1 record,
            out ulong checkpointId, out string reason)
        {
            checkpointId = 0UL;
            reason = null;
            lock (_gate)
            {
                NativeCallStatus status = _inner.CreateCheckpoint(record, out checkpointId, out reason);
                if (status != NativeCallStatus.Ok)
                {
                    checkpointId = 0UL;
                    return status;
                }
                CheckpointRecordV1 stored = record;
                stored.Id = checkpointId;
                string syncReason;
                NativeCallStatus sync = SendUpsert(stored, out syncReason);
                if (sync != NativeCallStatus.Ok)
                {
                    string rollbackReason;
                    _inner.DeleteCheckpoint(checkpointId, out rollbackReason);
                    checkpointId = 0UL;
                    reason = syncReason;
                    return sync;
                }
                _liveIds.Add(stored.Id);
                reason = null;
                return NativeCallStatus.Ok;
            }
        }

        public NativeCallStatus UpdateCheckpoint(CheckpointRecordV1 record, out string reason)
        {
            reason = null;
            lock (_gate)
            {
                CheckpointRecordV1 previous;
                NativeCallStatus status = _inner.GetCheckpoint(record.Id, out previous, out reason);
                if (status != NativeCallStatus.Ok)
                {
                    return status;
                }
                status = _inner.UpdateCheckpoint(record, out reason);
                if (status != NativeCallStatus.Ok)
                {
                    return status;
                }
                string syncReason;
                NativeCallStatus sync = SendUpsert(record, out syncReason);
                if (sync != NativeCallStatus.Ok)
                {
                    string rollbackReason;
                    _inner.UpdateCheckpoint(previous, out rollbackReason);
                    reason = syncReason;
                    return sync;
                }
                reason = null;
                return NativeCallStatus.Ok;
            }
        }

        public NativeCallStatus DeleteCheckpoint(ulong checkpointId, out string reason)
        {
            reason = null;
            lock (_gate)
            {
                CheckpointRecordV1 previous;
                NativeCallStatus status = _inner.GetCheckpoint(checkpointId, out previous, out reason);
                if (status != NativeCallStatus.Ok)
                {
                    return status;
                }
                string syncReason;
                NativeCallStatus sync = SendDelete(checkpointId, out syncReason);
                if (sync != NativeCallStatus.Ok)
                {
                    // Nothing changed on either side: the local record
                    // is still the desired state and the runtime record
                    // was not deleted.
                    reason = syncReason;
                    return sync;
                }
                status = _inner.DeleteCheckpoint(checkpointId, out reason);
                if (status != NativeCallStatus.Ok)
                {
                    // The runtime record is already gone; restore it so
                    // both sides still describe the surviving local
                    // desired state.
                    string restoreReason;
                    SendUpsert(previous, out restoreReason);
                    return status;
                }
                _liveIds.Remove(checkpointId);
                reason = null;
                return NativeCallStatus.Ok;
            }
        }

        public NativeCallStatus GetCheckpoint(ulong checkpointId,
            out CheckpointRecordV1 record, out string reason)
        {
            return _inner.GetCheckpoint(checkpointId, out record, out reason);
        }

        public NativeCallStatus Exists(ulong checkpointId, out bool exists, out string reason)
        {
            return _inner.Exists(checkpointId, out exists, out reason);
        }

        // Host-side flush hook (not part of the plugin contract): delegates
        // to the inner desired-state store. Without a projector this
        // draws nothing and emits no markers, in both modes.
        public int FlushPostPresent(Graphics target, Size resolution)
        {
            return _inner.FlushPostPresent(target, resolution);
        }

        // Cleanup path: deletes every live record. Each id is sent to
        // the runtime (op21 when a transport exists) and removed from
        // the local store even if an earlier delete refused, so one bad
        // callback cannot strand the remaining records; the first
        // failure is reported after all attempts. Idempotent: a second
        // call with no live records is Ok and sends nothing. Callers
        // invoke this on the cleanup thread after the child facade gate
        // has closed: deletes use the transport's trusted InvokeCleanup
        // bypass (op21 only), not the plugin-facing gate, so they still
        // run after BootstrapHost closed transport admission at the
        // unload boundary. BootstrapHost's op22 owner purge afterwards
        // is the backstop for any refused delete.
        internal NativeCallStatus DeleteAll(out string reason)
        {
            reason = null;
            lock (_gate)
            {
                List<ulong> ids = new List<ulong>(_liveIds);
                NativeCallStatus firstFailure = NativeCallStatus.Ok;
                string firstReason = null;
                foreach (ulong id in ids)
                {
                    string deleteReason;
                    NativeCallStatus status = SendCleanupDelete(id, out deleteReason);
                    if (status != NativeCallStatus.Ok && firstFailure == NativeCallStatus.Ok)
                    {
                        firstFailure = status;
                        firstReason = deleteReason;
                    }
                    string localReason;
                    _inner.DeleteCheckpoint(id, out localReason);
                }
                _liveIds.Clear();
                if (firstFailure != NativeCallStatus.Ok)
                {
                    reason = firstReason;
                    return firstFailure;
                }
                return NativeCallStatus.Ok;
            }
        }

        private NativeCallStatus SendUpsert(CheckpointRecordV1 record, out string reason)
        {
            reason = null;
            // Alpha gate, after the caller's normal record validation
            // (inner Create/Update already ran) and before any native
            // upsert: the GPU copy seam cannot blend, so a non-opaque
            // checkpoint would be silently dropped marker-side. Reject
            // Unsupported with the shared resident alpha reason instead;
            // Create rolls back its local record and Update restores the
            // previous one. Applies in no-transport mode too: resident
            // desired state must not accept a record the runtime could
            // never draw. (The legacy CheckpointServiceProxy(false) path
            // is untouched and never reaches this wrapper.)
            if (((uint)record.Argb >> 24) != 0xFFU)
            {
                reason = GraphicsServiceProxy.ResidentAlphaUnsupportedReason;
                return NativeCallStatus.Unsupported;
            }
            if (_callbacks == null)
            {
                return NativeCallStatus.Ok;
            }
            ulong[] words = new ulong[FacadeWordCodec.WordCount];
            words[0] = record.Id;
            words[1] = FacadeWordCodec.FloatToBits(record.PositionX);
            words[2] = FacadeWordCodec.FloatToBits(record.PositionY);
            words[3] = FacadeWordCodec.FloatToBits(record.PositionZ);
            words[4] = FacadeWordCodec.FloatToBits(record.Radius);
            words[5] = (ulong)(uint)record.Argb;
            words[6] = FacadeWordCodec.FloatToBits(record.DirectionX);
            words[7] = FacadeWordCodec.FloatToBits(record.DirectionY);
            words[8] = FacadeWordCodec.FloatToBits(record.DirectionZ);
            words[15] = _ownerToken;
            return Send(FacadeNativeOps.CheckpointUpsert, words, UpsertRefusedReason, out reason);
        }

        private NativeCallStatus SendDelete(ulong checkpointId, out string reason)
        {
            reason = null;
            if (_callbacks == null)
            {
                return NativeCallStatus.Ok;
            }
            ulong[] words = new ulong[FacadeWordCodec.WordCount];
            words[0] = checkpointId;
            words[15] = _ownerToken;
            return Send(FacadeNativeOps.CheckpointDelete, words, DeleteRefusedReason, out reason);
        }

        // Cleanup deletes go through the transport's trusted bypass:
        // generation admission is already closed (child gate at
        // TryCleanup, default-domain transport at the unload boundary),
        // and only this op21-only path may still reach the host. The
        // production transport stamps words[15] itself; the value set
        // here is for direct/fake transports in tests.
        private NativeCallStatus SendCleanupDelete(ulong checkpointId, out string reason)
        {
            reason = null;
            if (_callbacks == null)
            {
                return NativeCallStatus.Ok;
            }
            ulong[] words = new ulong[FacadeWordCodec.WordCount];
            words[0] = checkpointId;
            words[15] = _ownerToken;
            ulong[] result;
            int status;
            try
            {
                status = _callbacks.InvokeCleanup(FacadeNativeOps.CheckpointDelete, words, null, out result);
            }
            catch (Exception)
            {
                reason = FaultReason;
                return NativeCallStatus.Fault;
            }
            if (!NativeCallStatusInfo.IsKnown((NativeCallStatus)status))
            {
                reason = UnknownStatusReason;
                return NativeCallStatus.BadState;
            }
            NativeCallStatus typed = (NativeCallStatus)status;
            if (typed != NativeCallStatus.Ok)
            {
                reason = DeleteRefusedReason;
            }
            return typed;
        }

        private NativeCallStatus Send(uint operation, ulong[] words, string refusedReason, out string reason)
        {
            reason = null;
            ulong[] result;
            int status;
            try
            {
                status = _callbacks.Invoke(operation, words, null, out result);
            }
            catch (Exception)
            {
                reason = FaultReason;
                return NativeCallStatus.Fault;
            }
            if (!NativeCallStatusInfo.IsKnown((NativeCallStatus)status))
            {
                reason = UnknownStatusReason;
                return NativeCallStatus.BadState;
            }
            NativeCallStatus typed = (NativeCallStatus)status;
            if (typed != NativeCallStatus.Ok)
            {
                reason = refusedReason;
            }
            return typed;
        }
    }

    // Child-admission gate helpers shared by the five plugin-facing
    // facade wrappers below. A null owner (direct test construction)
    // admits everything; a ChildLoader owner admits only while the
    // generation is accepting work, mirroring TryBeginWorld. The gate
    // closes when cleanup starts, before OnUnload and before domain
    // unload, and TryCleanup drains the active count.
    internal static class ChildFacadeGate
    {
        internal static bool Begin(ChildLoader owner)
        {
            return owner == null || owner.TryBeginFacade();
        }

        internal static void End(ChildLoader owner)
        {
            if (owner != null)
            {
                owner.EndFacade();
            }
        }

        internal static NativeCallStatus Normalize(NativeCallStatus status, out string reason, string observedReason)
        {
            if (!NativeCallStatusInfo.IsKnown(status))
            {
                reason = FacadeWrapperReasons.UnknownStatus;
                return NativeCallStatus.BadState;
            }
            if (status == NativeCallStatus.Ok)
            {
                reason = null;
                return NativeCallStatus.Ok;
            }
            reason = string.IsNullOrEmpty(observedReason) ? FacadeWrapperReasons.Refused : observedReason;
            return status;
        }
    }

    internal sealed class ChildControlsService : MarshalByRefObject, IControlsServiceV1
    {
        private readonly ChildLoader owner;
        private readonly IFacadeNativeCallbackV1 callbacks;
        public override object InitializeLifetimeService() { return null; }

        internal ChildControlsService(ChildLoader owner, IFacadeNativeCallbackV1 callbacks)
        {
            this.owner = owner;
            this.callbacks = callbacks;
        }

        private NativeCallStatus Call(uint op, out ulong[] result)
        {
            result = null;
            if (!ChildFacadeGate.Begin(owner)) return NativeCallStatus.BadState;
            try
            {
                NativeCallStatus status = (NativeCallStatus)callbacks.Invoke(op,
                    new ulong[FacadeWordCodec.WordCount], null, out result);
                if (!NativeCallStatusInfo.IsKnown(status)) return NativeCallStatus.Fault;
                if (status == NativeCallStatus.Ok && !FacadeWordCodec.IsValidWords(result))
                    return NativeCallStatus.BadState;
                return status;
            }
            catch (Exception) { return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(owner); }
        }

        public NativeCallStatus Register()
        {
            ulong[] result;
            return Call(25, out result);
        }

        public NativeCallStatus Poll(out int events, out ulong frame, out bool focused)
        {
            events = 0;
            frame = 0;
            focused = false;
            ulong[] result;
            NativeCallStatus status = Call(26, out result);
            if (status != NativeCallStatus.Ok) return status;
            if ((result[0] > 4 && result[0] != 8) || result[2] > 2
                || (result[2] != 2 && result[0] != 0)) return NativeCallStatus.BadState;
            events = (int)result[0];
            frame = result[1];
            focused = result[2] == 2;
            return NativeCallStatus.Ok;
        }
    }

    internal sealed class ChildInputServiceProxy : MarshalByRefObject, IInputServiceV1
    {
        private readonly ChildLoader _owner;
        private readonly IInputServiceV1 _service;

        internal ChildInputServiceProxy(ChildLoader owner, IInputServiceV1 service)
        {
            _owner = owner;
            _service = service;
        }

        public override object InitializeLifetimeService() { return null; }

        public NativeCallStatus IsKeyDown(int virtualKey, out bool isDown, out string reason)
        {
            isDown = false;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                bool observed;
                string observedReason;
                NativeCallStatus status = _service.IsKeyDown(virtualKey, out observed, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { isDown = observed; }
                return normalized;
            }
            catch (Exception) { isDown = false; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus GetFocusState(out bool focused, out string reason)
        {
            focused = false;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                bool observed;
                string observedReason;
                NativeCallStatus status = _service.GetFocusState(out observed, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { focused = observed; }
                return normalized;
            }
            catch (Exception) { focused = false; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus GetControlValue(uint inputGroup, uint control, out float value, out string reason)
        {
            value = 0f;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                float observed;
                string observedReason;
                NativeCallStatus status = _service.GetControlValue(inputGroup, control, out observed, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { value = observed; }
                return normalized;
            }
            catch (Exception) { value = 0f; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus IsControlPressed(uint inputGroup, uint control, out bool pressed, out string reason)
        {
            pressed = false;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                bool observed;
                string observedReason;
                NativeCallStatus status = _service.IsControlPressed(inputGroup, control, out observed, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { pressed = observed; }
                return normalized;
            }
            catch (Exception) { pressed = false; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus IsControlJustPressed(uint inputGroup, uint control, out bool justPressed, out string reason)
        {
            justPressed = false;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                bool observed;
                string observedReason;
                NativeCallStatus status = _service.IsControlJustPressed(inputGroup, control, out observed, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { justPressed = observed; }
                return normalized;
            }
            catch (Exception) { justPressed = false; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus IsControlJustReleased(uint inputGroup, uint control, out bool justReleased, out string reason)
        {
            justReleased = false;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                bool observed;
                string observedReason;
                NativeCallStatus status = _service.IsControlJustReleased(inputGroup, control, out observed, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { justReleased = observed; }
                return normalized;
            }
            catch (Exception) { justReleased = false; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus IsControlDisabled(uint inputGroup, uint control, out bool disabled, out string reason)
        {
            disabled = false;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                bool observed;
                string observedReason;
                NativeCallStatus status = _service.IsControlDisabled(inputGroup, control, out observed, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { disabled = observed; }
                return normalized;
            }
            catch (Exception) { disabled = false; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus IsDisabledControlPressed(uint inputGroup, uint control, out bool disabledPressed, out string reason)
        {
            disabledPressed = false;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                bool observed;
                string observedReason;
                NativeCallStatus status = _service.IsDisabledControlPressed(inputGroup, control, out observed, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { disabledPressed = observed; }
                return normalized;
            }
            catch (Exception) { disabledPressed = false; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus SetControlDisabled(uint inputGroup, uint control, bool disabled, out string reason)
        {
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                string observedReason;
                NativeCallStatus status = _service.SetControlDisabled(inputGroup, control, disabled, out observedReason);
                return ChildFacadeGate.Normalize(status, out reason, observedReason);
            }
            catch (Exception) { reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }
    }

    internal sealed class ChildGraphicsServiceProxy : MarshalByRefObject, IGraphicsServiceV1
    {
        private readonly ChildLoader _owner;
        private readonly IGraphicsServiceV1 _service;

        internal ChildGraphicsServiceProxy(ChildLoader owner, IGraphicsServiceV1 service)
        {
            _owner = owner;
            _service = service;
        }

        public override object InitializeLifetimeService() { return null; }

        public NativeCallStatus EnqueueText(GraphicsTextCommandV1 command, out string reason)
        {
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                string observedReason;
                NativeCallStatus status = _service.EnqueueText(command, out observedReason);
                return ChildFacadeGate.Normalize(status, out reason, observedReason);
            }
            catch (Exception) { reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus EnqueueRectangle(GraphicsRectangleCommandV1 command, out string reason)
        {
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                string observedReason;
                NativeCallStatus status = _service.EnqueueRectangle(command, out observedReason);
                return ChildFacadeGate.Normalize(status, out reason, observedReason);
            }
            catch (Exception) { reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus EnqueueLine(GraphicsLineCommandV1 command, out string reason)
        {
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                string observedReason;
                NativeCallStatus status = _service.EnqueueLine(command, out observedReason);
                return ChildFacadeGate.Normalize(status, out reason, observedReason);
            }
            catch (Exception) { reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus EnqueueMarker(GraphicsMarkerCommandV1 command, out string reason)
        {
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                string observedReason;
                NativeCallStatus status = _service.EnqueueMarker(command, out observedReason);
                return ChildFacadeGate.Normalize(status, out reason, observedReason);
            }
            catch (Exception) { reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus MeasureText(string text, string fontName, float fontSize,
            out int width, out int height, out string reason)
        {
            width = 0;
            height = 0;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                int observedWidth;
                int observedHeight;
                string observedReason;
                NativeCallStatus status = _service.MeasureText(text, fontName, fontSize,
                    out observedWidth, out observedHeight, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { width = observedWidth; height = observedHeight; }
                return normalized;
            }
            catch (Exception) { width = 0; height = 0; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus GetResolution(out int width, out int height, out string reason)
        {
            width = 0;
            height = 0;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                int observedWidth;
                int observedHeight;
                string observedReason;
                NativeCallStatus status = _service.GetResolution(out observedWidth, out observedHeight, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { width = observedWidth; height = observedHeight; }
                return normalized;
            }
            catch (Exception) { width = 0; height = 0; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus ScreenToWorld(float screenX, float screenY,
            out float worldX, out float worldY, out float worldZ, out string reason)
        {
            worldX = 0f;
            worldY = 0f;
            worldZ = 0f;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                float observedX;
                float observedY;
                float observedZ;
                string observedReason;
                NativeCallStatus status = _service.ScreenToWorld(screenX, screenY,
                    out observedX, out observedY, out observedZ, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { worldX = observedX; worldY = observedY; worldZ = observedZ; }
                return normalized;
            }
            catch (Exception) { worldX = 0f; worldY = 0f; worldZ = 0f; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus WorldToScreen(float worldX, float worldY, float worldZ,
            out float screenX, out float screenY, out string reason)
        {
            screenX = 0f;
            screenY = 0f;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                float observedX;
                float observedY;
                string observedReason;
                NativeCallStatus status = _service.WorldToScreen(worldX, worldY, worldZ,
                    out observedX, out observedY, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { screenX = observedX; screenY = observedY; }
                return normalized;
            }
            catch (Exception) { screenX = 0f; screenY = 0f; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }
    }

    internal sealed class ChildCheckpointServiceProxy : MarshalByRefObject, ICheckpointServiceV1
    {
        private readonly ChildLoader _owner;
        private readonly ICheckpointServiceV1 _service;

        internal ChildCheckpointServiceProxy(ChildLoader owner, ICheckpointServiceV1 service)
        {
            _owner = owner;
            _service = service;
        }

        public override object InitializeLifetimeService() { return null; }

        public NativeCallStatus CreateCheckpoint(CheckpointRecordV1 record,
            out ulong checkpointId, out string reason)
        {
            checkpointId = 0UL;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                ulong observedId;
                string observedReason;
                NativeCallStatus status = _service.CreateCheckpoint(record, out observedId, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { checkpointId = observedId; }
                return normalized;
            }
            catch (Exception) { checkpointId = 0UL; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus UpdateCheckpoint(CheckpointRecordV1 record, out string reason)
        {
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                string observedReason;
                NativeCallStatus status = _service.UpdateCheckpoint(record, out observedReason);
                return ChildFacadeGate.Normalize(status, out reason, observedReason);
            }
            catch (Exception) { reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus DeleteCheckpoint(ulong checkpointId, out string reason)
        {
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                string observedReason;
                NativeCallStatus status = _service.DeleteCheckpoint(checkpointId, out observedReason);
                return ChildFacadeGate.Normalize(status, out reason, observedReason);
            }
            catch (Exception) { reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus GetCheckpoint(ulong checkpointId,
            out CheckpointRecordV1 record, out string reason)
        {
            record = new CheckpointRecordV1();
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                CheckpointRecordV1 observed;
                string observedReason;
                NativeCallStatus status = _service.GetCheckpoint(checkpointId, out observed, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { record = observed; }
                return normalized;
            }
            catch (Exception) { record = new CheckpointRecordV1(); reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus Exists(ulong checkpointId, out bool exists, out string reason)
        {
            exists = false;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                bool observed;
                string observedReason;
                NativeCallStatus status = _service.Exists(checkpointId, out observed, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { exists = observed; }
                return normalized;
            }
            catch (Exception) { exists = false; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }
    }

    internal sealed class ChildPlayerServiceProxy : MarshalByRefObject, IPlayerServiceV1
    {
        private readonly ChildLoader _owner;
        private readonly IPlayerServiceV1 _service;

        internal ChildPlayerServiceProxy(ChildLoader owner, IPlayerServiceV1 service)
        {
            _owner = owner;
            _service = service;
        }

        public override object InitializeLifetimeService() { return null; }

        public NativeCallStatus GetPlayerSnapshot(out PlayerSnapshotV1 snapshot, out string reason)
        {
            snapshot = null;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = PlayerServiceReasons.StaleGeneration; return NativeCallStatus.StaleRequest; }
            try
            {
                PlayerSnapshotV1 observed;
                string observedReason;
                NativeCallStatus status = _service.GetPlayerSnapshot(out observed, out observedReason);
                if (_owner != null && _owner.FacadeAdmissionClosed)
                {
                    reason = PlayerServiceReasons.StaleGeneration;
                    return NativeCallStatus.StaleRequest;
                }
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { snapshot = observed; }
                return normalized;
            }
            catch (Exception) { snapshot = null; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus SetWantedLevel(int wantedLevel, out string reason)
        {
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                string observedReason;
                NativeCallStatus status = _service.SetWantedLevel(wantedLevel, out observedReason);
                return ChildFacadeGate.Normalize(status, out reason, observedReason);
            }
            catch (Exception) { reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }

        public NativeCallStatus SetTimeScale(float timeScale, out string reason)
        {
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                string observedReason;
                NativeCallStatus status = _service.SetTimeScale(timeScale, out observedReason);
                return ChildFacadeGate.Normalize(status, out reason, observedReason);
            }
            catch (Exception) { reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }
    }

    internal sealed class ChildFrameServiceProxy : MarshalByRefObject, IFrameServiceV1
    {
        private readonly ChildLoader _owner;
        private readonly IFrameServiceV1 _service;

        internal ChildFrameServiceProxy(ChildLoader owner, IFrameServiceV1 service)
        {
            _owner = owner;
            _service = service;
        }

        public override object InitializeLifetimeService() { return null; }

        public NativeCallStatus GetFrameSnapshot(out FrameSnapshotV1 snapshot, out string reason)
        {
            snapshot = null;
            reason = null;
            if (!ChildFacadeGate.Begin(_owner)) { reason = FacadeWrapperReasons.GateClosed; return NativeCallStatus.BadState; }
            try
            {
                FrameSnapshotV1 observed;
                string observedReason;
                NativeCallStatus status = _service.GetFrameSnapshot(out observed, out observedReason);
                NativeCallStatus normalized = ChildFacadeGate.Normalize(status, out reason, observedReason);
                if (normalized == NativeCallStatus.Ok) { snapshot = observed; }
                return normalized;
            }
            catch (Exception) { snapshot = null; reason = FacadeWrapperReasons.Fault; return NativeCallStatus.Fault; }
            finally { ChildFacadeGate.End(_owner); }
        }
    }

    // Resident facade service provider installed by ChildLoader as the
    // plugin context's read-only frame source (PluginContextV1.Game)
    // when ConfigureFacade bound a generation. It delegates the frame
    // values to the supplied synthetic frames source and answers
    // IFacadeServiceProviderV1.GetService for the five optional facade
    // services, each behind its child-admission wrapper:
    //
    // - Input/Graphics: only with a non-null transport. Input reuses
    //   InputServiceProxy over ResidentInputObservationSource (all
    //   existing validation/edge rules preserved). Graphics reuses
    //   GraphicsServiceProxy in resident mode: validation, MeasureText
    //   (TextRenderer) stays in the proxy while enqueue/resolution/
    //   projection forward ops 10/11/12. The local GDI flush stays inert.
    // - Checkpoint: always (transport or not) through
    //   ResidentCheckpointService over a desired-state
    //   CheckpointServiceProxy(true); with no transport it is a purely
    //   local bounded registry.
    // - Player/Frame: always, through the existing callback proxies
    //   bound to pending-host callbacks (GetSnapshot NotReady /
    //   PendingHost; player mutations Unsupported / PendingHost after
    //   the proxies' own argument validation). No pause/loading/clock/
    //   tick/player state is fabricated.
    //
    // With a null transport GetService returns null for Input/Graphics
    // (the Rage facades then report their exact service-unavailable
    // Unsupported) and the other three services as above. Unknown
    // interface names return null, matching FacadeServiceProviderProxy.
    //
    // Test hooks: this internal class, ResidentInputObservationSource,
    // ResidentGraphicsEnqueueSink, ResidentGraphicsResolutionSource,
    // ResidentGraphicsWorldProjectionSource, ResidentCheckpointService,
    // and the Inner* properties below. A fixture needs only a fake
    // IFacadeNativeCallbackV1 (MarshalByRefObject) plus any
    // INativeReadOnlyV1 frames source; a null ChildLoader owner admits
    // every call (no generation gate in a single-domain test).
    internal sealed class ResidentFacadeServices : MarshalByRefObject,
        IFacadeServiceProviderV1, INativeReadOnlyV1
    {
        internal const string ServicesEnvironmentVariable = "SENTINEL_FACADE_SERVICES";
        internal const string ServicesEnabledValue = "1";

        private readonly INativeReadOnlyV1 _frames;
        private readonly IFacadeNativeCallbackV1 _callbacks;
        private readonly ulong _ownerToken;

        private readonly IControlsServiceV1 _controlsService;
        private readonly IInputServiceV1 _inputService;
        private readonly IGraphicsServiceV1 _graphicsService;
        private readonly ICheckpointServiceV1 _checkpointService;
        private readonly IPlayerServiceV1 _playerService;
        private readonly IFrameServiceV1 _frameService;

        internal ResidentFacadeServices(INativeReadOnlyV1 frames,
            IFacadeNativeCallbackV1 callbacks, ChildLoader owner, ulong ownerToken)
        {
            if (frames == null)
            {
                throw new ArgumentNullException("frames");
            }
            _frames = frames;
            _callbacks = callbacks;
            _ownerToken = ownerToken;

            if (callbacks != null)
            {
                ResidentInputObservationSource inputSource =
                    new ResidentInputObservationSource(callbacks);
                InputServiceProxy inputInner = new InputServiceProxy(inputSource);
                InnerInputService = inputInner;
                InnerInputSource = inputSource;
                _controlsService = new ChildControlsService(owner, callbacks);
                _inputService = new ChildInputServiceProxy(owner, inputInner);

                GraphicsServiceProxy graphicsInner = new GraphicsServiceProxy(
                    new ResidentGraphicsEnqueueSink(callbacks, ownerToken),
                    new ResidentGraphicsResolutionSource(callbacks),
                    new ResidentGraphicsWorldProjectionSource(callbacks, ownerToken));
                InnerGraphicsService = graphicsInner;
                _graphicsService = new ChildGraphicsServiceProxy(owner, graphicsInner);
            }

            CheckpointServiceProxy checkpointInner = new CheckpointServiceProxy(true);
            ResidentCheckpointService checkpointResident =
                new ResidentCheckpointService(checkpointInner, callbacks, ownerToken);
            InnerCheckpointService = checkpointInner;
            ResidentCheckpoint = checkpointResident;
            _checkpointService = new ChildCheckpointServiceProxy(owner, checkpointResident);

            ResidentPlayerObservationSource playerSource = new ResidentPlayerObservationSource(callbacks, ownerToken);
            PlayerSnapshotCallback readPlayer = ResidentPlayerObservationSource.Enabled
                ? new PlayerSnapshotCallback(playerSource.Read) : PendingPlayerSnapshot;
            PlayerServiceProxy playerInner = new PlayerServiceProxy(
                readPlayer, PendingSetWantedLevel, PendingSetTimeScale);
            InnerPlayerService = playerInner;
            _playerService = new ChildPlayerServiceProxy(owner, playerInner);

            FrameServiceProxy frameInner = new FrameServiceProxy(PendingFrameSnapshot);
            InnerFrameService = frameInner;
            _frameService = new ChildFrameServiceProxy(owner, frameInner);
        }

        // Exact opt-in gate shared by BootstrapHost and ChildLoader: the
        // environment variable must be present and exactly "1" (ordinal).
        // Unset, empty, "0", "true", or padded values install nothing.
        internal static bool ServicesEnabled
        {
            get
            {
                return string.Equals(
                    Environment.GetEnvironmentVariable(ServicesEnvironmentVariable),
                    ServicesEnabledValue, StringComparison.Ordinal);
            }
        }

        // --- Test/fixture hooks (inner services behind the gated wrappers) ---

        internal InputServiceProxy InnerInputService { get; private set; }
        internal ResidentInputObservationSource InnerInputSource { get; private set; }
        internal GraphicsServiceProxy InnerGraphicsService { get; private set; }
        internal CheckpointServiceProxy InnerCheckpointService { get; private set; }
        internal ResidentCheckpointService ResidentCheckpoint { get; private set; }
        internal PlayerServiceProxy InnerPlayerService { get; private set; }
        internal FrameServiceProxy InnerFrameService { get; private set; }

        internal IFacadeNativeCallbackV1 Callbacks { get { return _callbacks; } }
        internal ulong OwnerToken { get { return _ownerToken; } }
        internal INativeReadOnlyV1 Frames { get { return _frames; } }

        // The gated wrappers exactly as handed out through GetService
        // (null for Input/Graphics when no transport was supplied).
        internal IInputServiceV1 InputService { get { return _inputService; } }
        internal IGraphicsServiceV1 GraphicsService { get { return _graphicsService; } }
        internal ICheckpointServiceV1 CheckpointService { get { return _checkpointService; } }
        internal IPlayerServiceV1 PlayerService { get { return _playerService; } }
        internal IFrameServiceV1 FrameService { get { return _frameService; } }

        public override object InitializeLifetimeService() { return null; }

        // --- INativeReadOnlyV1: the wrapped synthetic frame source, unchanged ---

        public ulong Time { get { return _frames.Time; } }
        public ulong FrameCount { get { return _frames.FrameCount; } }
        public double FrameTime { get { return _frames.FrameTime; } }

        // --- IFacadeServiceProviderV1 ---

        public object GetService(string interfaceName)
        {
            if (interfaceName == null)
            {
                return null;
            }
            if (interfaceName == typeof(IControlsServiceV1).FullName) return _controlsService;
            if (interfaceName == typeof(IInputServiceV1).FullName)
            {
                return _inputService;
            }
            if (interfaceName == typeof(IGraphicsServiceV1).FullName)
            {
                return _graphicsService;
            }
            if (interfaceName == typeof(ICheckpointServiceV1).FullName)
            {
                return _checkpointService;
            }
            if (interfaceName == typeof(IPlayerServiceV1).FullName)
            {
                return _playerService;
            }
            if (interfaceName == typeof(IFrameServiceV1).FullName)
            {
                return _frameService;
            }
            return null;
        }

        // Checkpoint cleanup on the generation cleanup thread: deletes
        // every live resident record (op21 per record when a transport
        // exists) and clears the local store. See
        // ResidentCheckpointService.DeleteAll for the failure semantics.
        internal NativeCallStatus CleanupCheckpointRegistry(out string reason)
        {
            return ResidentCheckpoint.DeleteAll(out reason);
        }

        // --- Pending-host player/frame callbacks ---

        private static NativeCallStatus PendingPlayerSnapshot(
            out PlayerSnapshotV1 snapshot, out string reason)
        {
            snapshot = null;
            reason = PlayerServiceReasons.PendingHost;
            return NativeCallStatus.NotReady;
        }

        private static NativeCallStatus PendingSetWantedLevel(int wantedLevel, out string reason)
        {
            reason = PlayerServiceReasons.PendingHost;
            return NativeCallStatus.Unsupported;
        }

        private static NativeCallStatus PendingSetTimeScale(float timeScale, out string reason)
        {
            reason = PlayerServiceReasons.PendingHost;
            return NativeCallStatus.Unsupported;
        }

        private static NativeCallStatus PendingFrameSnapshot(
            out FrameSnapshotV1 snapshot, out string reason)
        {
            snapshot = null;
            reason = FrameServiceReasons.PendingHost;
            return NativeCallStatus.NotReady;
        }
    }
}
