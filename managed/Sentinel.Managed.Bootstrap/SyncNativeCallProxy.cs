using System;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Production synchronous INativeCallServiceV1 backed by the captured
    // HostApiV2 native callbacks (HostNativeCallbacks). Handed to the
    // plugin generation through PluginContextV1.NativeCallService so the
    // Rage facade's explicit-RVA Call(offset) reaches the Rust
    // NativeCallService. When no HostApiV2 native tail was captured the
    // host passes null instead and the plugin-side facade reports
    // Unsupported; this proxy is never constructed without callbacks.
    //
    // Whitelist (the only route exposed here): NativeId is exactly the
    // tagged explicit-RVA selector 0x5256410000000000UL | (uint)rva for
    // rva in {0x03E85810, 0x03E857D0, 0x03E85700}, with exactly zero
    // arguments and one return. Every other NativeId -- including the
    // synthetic Sentinel operations 1..9 served by the asynchronous
    // World backend -- is rejected NotFound before any callback, so this
    // synchronous adapter never exposes them. Status mapping mirrors
    // the Rust validate_call order: BadVersion, InvalidArgument (size),
    // Bounds, InvalidArgument (flags/status/reserved/timeout), NotFound
    // (non-whitelisted NativeId), BadSignature (counts), InvalidArgument
    // (nonzero argument canaries).
    //
    // Scalar callback contract: the host Call callback is invoked
    // exactly once per accepted request and never retried. Its receipt
    // must stay zero-issued (size 24, version 1, both IDs 0): an async
    // receipt on this scalar path is ambiguous and is rejected Fault
    // with Started set -- the receipt is never polled or cancelled
    // here. The mutated record must echo the request header and
    // arguments exactly, carry a known status equal to the callback
    // return int, keep Reserved 0 and Flags within {Started}, preserve
    // caller returns on non-Ok, and zero every return slot past
    // ReturnCount on Ok (NativeCallValidation.ValidResponse); an Ok
    // completion must also carry the Started flag. Any violation, and
    // any ordinary exception from the callback, becomes Fault with
    // Started set: work may have happened and must never be retried.
    // Pre-callback rejections return the request with the rejection
    // status, Started clear, and caller returns preserved.
    internal sealed class SyncNativeCallProxy : MarshalByRefObject, INativeCallServiceV1
    {
        private const ulong RvaNativeIdTag = 0x5256410000000000UL;

        private readonly ulong _ownerGeneration;
        private readonly HostNativeCallbacks _callbacks;
        // _gate serializes admission only (closed check + active count
        // flip); the host callback itself always runs outside _gate.
        private readonly object _gate = new object();
        private int _activeCalls;
        private bool _closed;

        internal SyncNativeCallProxy(ulong ownerGeneration, HostNativeCallbacks callbacks)
        {
            if (ownerGeneration == 0)
            {
                throw new ArgumentException("an owner generation is required");
            }
            if (callbacks == null)
            {
                throw new ArgumentNullException("callbacks");
            }
            _ownerGeneration = ownerGeneration;
            _callbacks = callbacks;
        }

        internal ulong OwnerGeneration { get { return _ownerGeneration; } }

        internal bool IsClosed { get { lock (_gate) { return _closed; } } }

        internal bool IsIdle { get { lock (_gate) { return _activeCalls == 0; } } }

        // Permanently closes generation admission on this proxy. The
        // bootstrap host invokes it when unload begins closing the
        // generation and when a failed load is discarded or retained,
        // so a retained child-side reference can never start a new
        // host callback after its generation closed. Admission is
        // serialized with Call under _gate: a call either flips the
        // active count before Close (and is tracked by IsIdle) or is
        // refused after it -- never races past. Idempotent; an
        // already in-flight callback is unaffected (it may have
        // started), and later calls are refused before the callback.
        internal void Close()
        {
            lock (_gate)
            {
                _closed = true;
                Monitor.PulseAll(_gate);
            }
        }

        // Bounded drain for generation lifecycle: true once no callback
        // admitted earlier is still in flight. The unload worker waits
        // on this before unloading the child domain and retains the
        // generation (retryable) if the budget expires first.
        internal bool WaitIdle(int timeoutMilliseconds)
        {
            System.Diagnostics.Stopwatch watch = System.Diagnostics.Stopwatch.StartNew();
            lock (_gate)
            {
                while (_activeCalls > 0)
                {
                    long remaining = timeoutMilliseconds - watch.ElapsedMilliseconds;
                    if (remaining <= 0) return false;
                    Monitor.Wait(_gate, remaining > 1000 ? 1000 : (int)remaining);
                }
                return true;
            }
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        public NativeCallV1 Call(NativeCallV1 request)
        {
            NativeCallV1 input = request;
            NativeCallStatus rejection = ValidateRequest(input);
            if (rejection != NativeCallStatus.Ok)
            {
                return NativeCallValidation.Failure(input, rejection, false);
            }
            lock (_gate)
            {
                if (_closed)
                {
                    // Generation admission closed: provably no callback.
                    return NativeCallValidation.Failure(input,
                        NativeCallStatus.BadState, false);
                }
                if (_activeCalls != 0)
                {
                    // Overlapping/reentrant use of this proxy instance:
                    // this request provably never reached the callback.
                    return NativeCallValidation.Failure(input,
                        NativeCallStatus.WouldDeadlock, false);
                }
                _activeCalls = 1;
            }
            try
            {
                NativeCallV1 call = input;
                NativeRequestIdNative receipt;
                int callbackStatus;
                try
                {
                    callbackStatus = _callbacks.Call(ref call, out receipt);
                }
                catch (Exception)
                {
                    // A fault during or inside the callback cannot prove
                    // the host did no work: conservatively Fault+Started.
                    return NativeCallValidation.Failure(input,
                        NativeCallStatus.Fault, true);
                }
                if (!ValidScalarReceipt(receipt)
                    || !ValidScalarResponse(input, call, callbackStatus))
                {
                    return NativeCallValidation.Failure(input,
                        NativeCallStatus.Fault, true);
                }
                return call;
            }
            finally
            {
                lock (_gate)
                {
                    _activeCalls = 0;
                    Monitor.PulseAll(_gate);
                }
            }
        }

        private static bool ValidScalarReceipt(NativeRequestIdNative receipt)
        {
            return receipt.Size == NativeRequestIdNative.ByteSize
                && receipt.Version == NativeRequestIdNative.RecordVersion
                && receipt.OwnerGeneration == 0
                && receipt.RequestId == 0;
        }

        private static bool ValidScalarResponse(NativeCallV1 input,
            NativeCallV1 response, int callbackStatus)
        {
            if (!NativeCallValidation.ValidResponse(input, response, callbackStatus))
            {
                return false;
            }
            // A completed scalar call must report that it started; an Ok
            // without Started is ambiguous (mirrors the synchronous
            // world-backend invariant).
            if (response.Status == (int)NativeCallStatus.Ok
                && (response.Flags & NativeCallV1.StartedFlag) == 0)
            {
                return false;
            }
            // Canonical scalar canary: an Ok return must be a properly
            // sign-extended 32-bit scalar (the Rust service decodes I32
            // returns this way); anything else is a hostile/broken host
            // response and must not reach the plugin facade as a value.
            if (response.Status == (int)NativeCallStatus.Ok)
            {
                ulong bits = response.Returns.Slot00;
                if (unchecked((ulong)(long)(int)bits) != bits)
                {
                    return false;
                }
            }
            return true;
        }

        private static NativeCallStatus ValidateRequest(NativeCallV1 request)
        {
            if (request.Version != NativeCallV1.RecordVersion)
            {
                return NativeCallStatus.BadVersion;
            }
            if (request.Size != NativeCallV1.ByteSize)
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (request.ArgumentCount > NativeCallV1.ArgumentCapacity
                || request.ReturnCount > NativeCallV1.ReturnCapacity)
            {
                return NativeCallStatus.Bounds;
            }
            if (request.NativeId == 0 || request.Flags != 0 || request.Status != 0
                || request.Reserved != 0 || request.TimeoutMilliseconds == 0
                || request.TimeoutMilliseconds > NativeCallV1.MaximumTimeoutMilliseconds)
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (!IsWhitelistedRva(request.NativeId))
            {
                return NativeCallStatus.NotFound;
            }
            if (request.ArgumentCount != 0 || request.ReturnCount != 1)
            {
                return NativeCallStatus.BadSignature;
            }
            // Zero-argument canary: every argument slot must be zero
            // (mirrors the Rust validate_call scan).
            for (uint index = 0; index < NativeCallV1.ArgumentCapacity; index++)
            {
                if (NativeCallValidation.ArgumentAt(request.Arguments, index) != 0)
                {
                    return NativeCallStatus.InvalidArgument;
                }
            }
            return NativeCallStatus.Ok;
        }

        private static bool IsWhitelistedRva(ulong nativeId)
        {
            if ((nativeId & 0xFFFFFFFF00000000UL) != RvaNativeIdTag)
            {
                return false;
            }
            uint rva = unchecked((uint)nativeId);
            return rva == 0x03E85810U || rva == 0x03E857D0U || rva == 0x03E85700U;
        }
    }
}
