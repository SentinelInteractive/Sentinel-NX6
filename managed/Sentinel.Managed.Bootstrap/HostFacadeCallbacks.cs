using System;
using System.Runtime.InteropServices;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // HostApiV5 facade operation numbers. The native callback is one
    // multiplexed extern "system" function:
    //   int(ctx, uint op, ulong* words, uint word_count,
    //       const u8* payload, uint payload_len)
    // returning a NativeCallStatus numeric. Words are always 16 u64
    // slots. Geometry travels as f32 bit patterns in the low 32 bits of
    // successive words (see GraphicsServiceProxy.BuildResidentWords).
    internal static class FacadeNativeOps
    {
        internal const uint Focus = 1;
        internal const uint Key = 2;
        internal const uint Control = 3;
        internal const uint DisableControl = 4;
        internal const uint Tick = 5;
        internal const uint Enqueue = 10;
        internal const uint Resolution = 11;
        internal const uint WorldToScreen = 12;
        internal const uint CheckpointUpsert = 20;
        internal const uint CheckpointDelete = 21;
        internal const uint OwnerClose = 22;
        internal const uint OwnerOpen = 23;
        internal const uint SpawnOpen = 30;
        internal const uint SpawnSubmit = 31;
        internal const uint SpawnPoll = 32;
        internal const uint SpawnCancel = 33;
        internal const uint SpawnDelete = 34;
        internal const uint SpawnClose = 35;
    }

    // Exact HostApiV5 facade-tail ABI (offsets 264..288, after HostApiV4):
    //   version u32 @264, size u32 @268, ctx ptr @272, callback ptr @280.
    // extern "system" function pointer returning a NativeCallStatus i32.
    // On Windows x64 "system" is Winapi here, matching HostWorldCallbacks.
    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    internal delegate int FacadeCallbackV1Delegate(IntPtr context, uint operation,
        IntPtr words, uint wordCount, IntPtr payload, uint payloadLength);

    // Prefix-gated capture of the HostApiV5 facade tail (offsets
    // 264..288) and the raw word/payload forwarding adapter. This
    // mirrors HostWorldCallbacks: capture is gated on the advertised
    // prefix before any facade-tail byte is read, the delegate is rooted
    // for this instance's lifetime, and a host thunk created from a
    // different delegate type with the same signature remains callable
    // via DynamicInvoke. Unlike the world tail, the facade context may
    // be null: the facade observations are process-global host state,
    // so a stateless host has no context object to hand us. The earlier
    // tails (native/console/world) are neither required nor read here.
    //
    // The caller must supply a non-null hostApi whose storage is valid
    // and readable for the supplied advertisedPrefix, whose tail fields
    // do not change during capture, and whose callback pointer stays
    // valid for as long as an instance is used. Successful capture roots
    // the managed delegate in the field below; it claims nothing about
    // how long the host storage itself lives, and a bad
    // pointer/access violation from invalid host storage is not an
    // ordinary catchable exception.
    //
    // Invoke performs no operation interpretation: it copies exactly 16
    // words in, forwards the payload bytes (null/empty forwards a null
    // pointer with length 0), copies the 16 words back out, and returns
    // the raw host status verbatim for the caller to validate. Native
    // invocations are serialized on one gate so concurrent plugin
    // threads can never enter the host callback simultaneously; the
    // gate is a Monitor, so a same-thread reentry would not deadlock.
    // Exceptions from Invoke are intentionally NOT caught here; the
    // per-generation ResidentFacadeCallbackProxy contains them as Fault.
    // TryCapture is the exception: it contains every ordinary exception
    // and returns false instead.
    internal sealed class HostFacadeCallbacks
    {
        internal const uint RequiredPrefixSize = 288;
        internal const uint FacadeExtensionVersion = 1;
        internal const int WordCount = 16;

        private const int FacadeVersionOffset = 264;
        private const int FacadeSizeOffset = 268;
        private const int FacadeContextOffset = 272;
        private const int FacadeCallbackOffset = 280;

        private readonly object _invokeGate = new object();
        private readonly IntPtr _facadeContext;
        private readonly IntPtr _callbackFunctionPointer;
        // Base Delegate root for the reason documented on
        // HostNativeCallbacks: a host thunk of another delegate type with
        // the same signature must still be rootable and callable via
        // DynamicInvoke rather than discarded.
        private readonly Delegate _callbackRoot;

        private HostFacadeCallbacks(IntPtr facadeContext, IntPtr callbackFunctionPointer, Delegate callbackRoot)
        {
            _facadeContext = facadeContext;
            _callbackFunctionPointer = callbackFunctionPointer;
            _callbackRoot = callbackRoot;
        }

        // Captures the facade tail only when the caller-supplied
        // advertised prefix proves at least 288 readable bytes. The gate
        // runs before any read of facade-tail bytes, so a 128-byte
        // HostApiV1, 168-byte HostApiV2, 208-byte HostApiV3, or 264-byte
        // HostApiV4 host is rejected without touching offsets 264..288.
        // Version must be exactly 1 and size at least 288 (a larger
        // advertised table stays acceptable, matching read_host_api_v4
        // for the world tail). The callback must be present; the context
        // may be null (stateless process-global hosts). On any failure
        // this returns false with callbacks null and no exception
        // escaping.
        internal static bool TryCapture(IntPtr hostApi, uint advertisedPrefix, out HostFacadeCallbacks callbacks)
        {
            callbacks = null;
            try
            {
                if (advertisedPrefix < RequiredPrefixSize)
                {
                    return false;
                }
                if (hostApi == IntPtr.Zero)
                {
                    return false;
                }
                uint facadeVersion = unchecked((uint)Marshal.ReadInt32(hostApi, FacadeVersionOffset));
                if (facadeVersion != FacadeExtensionVersion)
                {
                    return false;
                }
                uint facadeSize = unchecked((uint)Marshal.ReadInt32(hostApi, FacadeSizeOffset));
                if (facadeSize < RequiredPrefixSize)
                {
                    return false;
                }
                // Null is permitted: stateless process-global hosts have
                // no context object to hand us.
                IntPtr facadeContext = Marshal.ReadIntPtr(hostApi, FacadeContextOffset);
                IntPtr callbackFunctionPointer = Marshal.ReadIntPtr(hostApi, FacadeCallbackOffset);
                if (callbackFunctionPointer == IntPtr.Zero)
                {
                    return false;
                }
                Delegate callbackRoot = Marshal.GetDelegateForFunctionPointer(
                    callbackFunctionPointer, typeof(FacadeCallbackV1Delegate));
                if (callbackRoot == null)
                {
                    return false;
                }
                callbacks = new HostFacadeCallbacks(facadeContext, callbackFunctionPointer, callbackRoot);
                return true;
            }
            catch (Exception)
            {
                callbacks = null;
                return false;
            }
        }

        // Forwards one operation. words must be exactly 16 entries; any
        // other length is refused locally with InvalidArgument and never
        // reaches the host. The 16 words are copied into an exclusively
        // owned native buffer, the payload (when non-empty) into another,
        // and the 16 words are copied back into the caller's array after
        // the call regardless of the returned status (callers must still
        // gate interpretation on an Ok status). The native pointers never
        // escape this method. Exceptions propagate to the caller.
        internal int Invoke(uint operation, ulong[] words, byte[] payload)
        {
            if (words == null || words.Length != WordCount)
            {
                return (int)NativeCallStatus.InvalidArgument;
            }
            uint payloadLength = payload == null ? 0U : (uint)payload.Length;
            lock (_invokeGate)
            {
                IntPtr wordsPtr = Marshal.AllocHGlobal(WordCount * sizeof(ulong));
                IntPtr payloadPtr = IntPtr.Zero;
                try
                {
                    // Marshal.Copy has no ulong[] overload; move the 16
                    // words one Int64 at a time (bit-identical).
                    for (int i = 0; i < WordCount; i++)
                    {
                        Marshal.WriteInt64(IntPtr.Add(wordsPtr, i * sizeof(long)), unchecked((long)words[i]));
                    }
                    if (payloadLength > 0)
                    {
                        payloadPtr = Marshal.AllocHGlobal((int)payloadLength);
                        Marshal.Copy(payload, 0, payloadPtr, (int)payloadLength);
                    }
                    int status;
                    FacadeCallbackV1Delegate typed = _callbackRoot as FacadeCallbackV1Delegate;
                    if (typed != null)
                    {
                        status = typed(_facadeContext, operation, wordsPtr,
                            (uint)WordCount, payloadPtr, payloadLength);
                    }
                    else
                    {
                        object result = _callbackRoot.DynamicInvoke(_facadeContext,
                            operation, wordsPtr, (uint)WordCount, payloadPtr, payloadLength);
                        status = (int)result;
                    }
                    for (int i = 0; i < WordCount; i++)
                    {
                        words[i] = unchecked((ulong)Marshal.ReadInt64(IntPtr.Add(wordsPtr, i * sizeof(long))));
                    }
                    return status;
                }
                finally
                {
                    if (payloadPtr != IntPtr.Zero)
                    {
                        Marshal.FreeHGlobal(payloadPtr);
                    }
                    Marshal.FreeHGlobal(wordsPtr);
                }
            }
        }
    }

    // Per-generation default-domain transport handed to the child loader
    // through IChildLoaderV1.ConfigureFacade. It wraps the process-lifetime
    // captured HostFacadeCallbacks with a generation admission gate,
    // mirroring SyncNativeCallProxy over HostNativeCallbacks:
    //
    // - BootstrapHost.Close()es this proxy when unload begins closing the
    //   generation (and when a failed load is discarded or retained), so a
    //   retained child-side reference can never start a new host callback
    //   after its generation closed. Admission is serialized with Invoke
    //   under the gate: a call either flips the active count before Close
    //   (and is tracked by IsIdle/WaitIdle) or is refused after it with
    //   BadState and a zeroed result array -- never races past.
    // - The unload worker drains via WaitIdle before AppDomain.Unload and
    //   retains (retryable) if the budget expires first.
    // - Malformed local arguments (words not exactly 16, payload over
    //   65536 bytes) are refused with InvalidArgument before admission
    //   and before any host callback. Ordinary callback exceptions become
    //   Fault with a zeroed result array: work may have happened and must
    //   never be retried by the caller. The raw host status is otherwise
    //   returned verbatim (including unknown values, which callers must
    //   validate with NativeCallStatusInfo.IsKnown).
    internal sealed class ResidentFacadeCallbackProxy : MarshalByRefObject, IFacadeNativeCallbackV1
    {
        internal const int MaximumPayloadBytes = 65536;

        private readonly HostFacadeCallbacks _callbacks;
        private readonly ulong _ownerToken;
        // _gate serializes admission only (closed check + active count
        // flip); the host callback itself always runs outside _gate.
        private readonly object _gate = new object();
        private int _activeCalls;
        private bool _closed;

        // ownerToken is the generation candidate token assigned by
        // BootstrapHost.Load. It travels in words[15] on graphics
        // enqueue (op 10) and checkpoint upsert/delete (ops 20/21), and
        // scopes every Rust-side per-owner record and queue entry: the
        // runtime registry keys are (owner, id), so the managed local
        // checkpoint ids stay unique per generation by composition.
        internal ResidentFacadeCallbackProxy(HostFacadeCallbacks callbacks, ulong ownerToken)
        {
            if (callbacks == null)
            {
                throw new ArgumentNullException("callbacks");
            }
            _callbacks = callbacks;
            _ownerToken = ownerToken;
        }

        internal ulong OwnerToken { get { return _ownerToken; } }

        // Explicit owner open (op 23, words[15]=owner, words[0]=owner).
        // BootstrapHost sends this before the services are exposed to the
        // plugin so the runtime admits the owner explicitly rather than
        // lazily on first use. Best effort: the raw status is returned
        // for BootstrapHost diagnostics but a refused open must not fail
        // the load by itself -- every later operation still reports its
        // own exact status through the services. Ordinary exceptions
        // become Fault.
        internal int OpenOwner()
        {
            ulong[] words = new ulong[HostFacadeCallbacks.WordCount];
            words[0] = _ownerToken;
            words[15] = _ownerToken;
            try
            {
                return _callbacks.Invoke(FacadeNativeOps.OwnerOpen, words, null);
            }
            catch (Exception)
            {
                return (int)NativeCallStatus.Fault;
            }
        }

        // Owner close (op 22, words[15]=owner, words[0]=owner): purges
        // the owner's queued graphics draws and checkpoint records
        // Rust-side so no orphan markers or draws survive the
        // generation. Sent directly on the captured callbacks after
        // Close() has shut generation admission, so no new stale work
        // can be admitted while (or after) the purge runs; the reverse
        // order would race. Best effort and idempotent: the raw status
        // is intentionally ignored by callers (a host without op 22
        // simply answers Unsupported) and ordinary exceptions are
        // contained. The call is synchronous on the caller's thread and
        // serialized with other native invocations inside
        // HostFacadeCallbacks.
        internal void CleanupOwnerAfterClose()
        {
            ulong[] words = new ulong[HostFacadeCallbacks.WordCount];
            words[0] = _ownerToken;
            words[15] = _ownerToken;
            try
            {
                _callbacks.Invoke(FacadeNativeOps.OwnerClose, words, null);
            }
            catch (Exception)
            {
                // Best effort by contract: see the comment above.
            }
        }

        internal bool IsClosed { get { lock (_gate) { return _closed; } } }

        internal bool IsIdle { get { lock (_gate) { return _activeCalls == 0; } } }

        // Permanently closes generation admission on this proxy. See the
        // class comment; idempotent and safe to call more than once.
        internal void Close()
        {
            lock (_gate)
            {
                _closed = true;
                Monitor.PulseAll(_gate);
            }
        }

        // Bounded drain for generation lifecycle: true once no callback
        // admitted earlier is still in flight.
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

        public int Invoke(uint operation, ulong[] words, byte[] payload, out ulong[] resultWords)
        {
            return InvokeCore(operation, words, payload, false, out resultWords);
        }

        public int InvokeCleanup(uint operation, ulong[] words, byte[] payload, out ulong[] resultWords)
        {
            return InvokeCore(operation, words, payload, true, out resultWords);
        }

        // Shared transport core. Trust boundaries enforced here, whatever
        // the child-side caller put in words[15]:
        // - words[15] is always overwritten with this generation's owner
        //   token, so a child-side reference can never enqueue for, or
        //   purge, a foreign owner.
        // - Owner open (23) and owner close (22) are denied through both
        //   public entry points with InvalidArgument and never reach the
        //   host; only the internal OpenOwner/CleanupOwnerAfterClose
        //   methods on this default-domain object send them.
        // - Spawn operations are reserved for the default-domain world proxy.
        // - The cleanup entry point additionally refuses every operation
        //   except checkpoint delete (21), and bypasses the closed flag
        //   so the cleanup thread can delete records after admission
        //   closed. It is still active-count tracked, so unload drains.
        private int InvokeCore(uint operation, ulong[] words, byte[] payload, bool cleanupOnly, out ulong[] resultWords)
        {
            resultWords = new ulong[HostFacadeCallbacks.WordCount];
            if (words == null || words.Length != HostFacadeCallbacks.WordCount
                || (payload != null && payload.Length > MaximumPayloadBytes))
            {
                return (int)NativeCallStatus.InvalidArgument;
            }
            if (operation == FacadeNativeOps.OwnerOpen || operation == FacadeNativeOps.OwnerClose
                || (operation >= FacadeNativeOps.SpawnOpen && operation <= FacadeNativeOps.SpawnClose))
            {
                return (int)NativeCallStatus.InvalidArgument;
            }
            if (cleanupOnly && operation != FacadeNativeOps.CheckpointDelete)
            {
                return (int)NativeCallStatus.InvalidArgument;
            }
            lock (_gate)
            {
                if (_closed && !cleanupOnly)
                {
                    // Generation admission closed: provably no callback.
                    return operation == 40 ? (int)NativeCallStatus.StaleRequest : (int)NativeCallStatus.BadState;
                }
                _activeCalls++;
            }
            try
            {
                ulong[] copy = (ulong[])words.Clone();
                copy[15] = _ownerToken;
                int status;
                try
                {
                    status = _callbacks.Invoke(operation, copy, payload);
                }
                catch (Exception)
                {
                    // A fault during or inside the callback cannot prove
                    // the host did no work: report Fault with zeroed
                    // results and never retry.
                    resultWords = new ulong[HostFacadeCallbacks.WordCount];
                    return (int)NativeCallStatus.Fault;
                }
                if (operation == 40)
                {
                    lock (_gate)
                    {
                        if (_closed) return (int)NativeCallStatus.StaleRequest;
                        if (status != (int)NativeCallStatus.Ok) return status;
                        resultWords = copy;
                        return status;
                    }
                }
                resultWords = copy;
                return status;
            }
            finally
            {
                lock (_gate)
                {
                    _activeCalls--;
                    Monitor.PulseAll(_gate);
                }
            }
        }
    }
}
