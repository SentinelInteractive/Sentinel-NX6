using System;
using System.Runtime.InteropServices;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Managed mirror of the Rust NativeRequestIdV1 receipt (24 bytes,
    // version 1): Size @0, Version @4, owner_generation @8,
    // request_id @16. Zero IDs are an initialized output buffer, not
    // an issued request.
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    internal struct NativeRequestIdNative
    {
        internal const uint ByteSize = 24;
        internal const uint RecordVersion = 1;

        public uint Size;
        public uint Version;
        public ulong OwnerGeneration;
        public ulong RequestId;

        internal static NativeRequestIdNative Initialized()
        {
            NativeRequestIdNative receipt = new NativeRequestIdNative();
            receipt.Size = ByteSize;
            receipt.Version = RecordVersion;
            receipt.OwnerGeneration = 0;
            receipt.RequestId = 0;
            return receipt;
        }
    }

    // Managed mirror of the Rust NativeCompletionV1 record (104 bytes,
    // version 1): Size @0, Version @4, owner_generation @8,
    // request_id @16, state (u32) @24, status (i32) @28, flags @32,
    // return_count @36, returns (NativeReturnSlotsV1) @40. State is a
    // raw uint so unknown states can be rejected by the caller without
    // this adapter interpreting them.
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    internal struct NativeCompletionNative
    {
        internal const uint ByteSize = 104;
        internal const uint RecordVersion = 1;

        public uint Size;
        public uint Version;
        public ulong OwnerGeneration;
        public ulong RequestId;
        public uint State;
        public int Status;
        public uint Flags;
        public uint ReturnCount;
        public NativeReturnSlotsV1 Returns;

        internal static NativeCompletionNative Initialized()
        {
            NativeCompletionNative completion = new NativeCompletionNative();
            completion.Size = ByteSize;
            completion.Version = RecordVersion;
            completion.OwnerGeneration = 0;
            completion.RequestId = 0;
            completion.State = 0;
            completion.Status = 0;
            completion.Flags = 0;
            completion.ReturnCount = 0;
            completion.Returns = new NativeReturnSlotsV1();
            return completion;
        }
    }

    // Exact B ABI from crates/sentinel-plugin-abi/src/managed_native.rs:
    // extern "system" function pointers returning i32. On Windows x64
    // "system" is StdCall here, matching the existing BridgeV1 and
    // log-sink delegate conventions in this assembly.
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    internal delegate int CallNativeV1Delegate(IntPtr context, ref NativeCallV1 call, ref NativeRequestIdNative receipt);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    internal delegate int PollNativeV1Delegate(IntPtr context, ref NativeRequestIdNative receipt, ref NativeCompletionNative completion);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    internal delegate int CancelNativeV1Delegate(IntPtr context, ref NativeRequestIdNative receipt, ref NativeCompletionNative completion);

    // Prefix-gated capture of the HostApiV2 native tail (offsets
    // 128..168) and the Call/Poll/Cancel marshalling adapter.
    //
    // This type only roots the three host function pointers and
    // forwards by-reference records. It performs no slot, schema,
    // state, or status interpretation or validation, and it defines
    // no owner-open/close/quiescence callbacks: interpreting a
    // receipt or completion (including any return slots) is the
    // caller's job, in its backend/service layer.
    //
    // Lifetime assumptions are deliberately narrow. The caller must
    // supply a non-null hostApi whose storage is valid and readable
    // for the supplied advertisedPrefix, whose tail fields do not
    // change during capture, and whose context and callback pointers
    // stay valid for as long as an instance is used. Successful
    // capture roots the managed delegates for the lifetime of this
    // instance in the fields below (mirroring how BootstrapHost roots
    // the log delegate); it claims nothing about how long the host
    // storage itself lives, and a bad pointer/access violation from
    // invalid host storage is not an ordinary catchable exception.
    //
    // Exceptions from Call/Poll/Cancel are intentionally NOT caught
    // here. Callers must contain them and, for Call, conservatively
    // treat the request as may-have-started, because a fault during
    // or inside the callback cannot prove the host did no work.
    // TryCapture is the exception: it contains every ordinary
    // exception and returns false instead.
    internal sealed class HostNativeCallbacks
    {
        internal const uint RequiredPrefixSize = 168;
        private const uint NativeExtensionVersion = 1;
        private const int NativeVersionOffset = 128;
        private const int NativeSizeOffset = 132;
        private const int NativeContextOffset = 136;
        private const int CallOffset = 144;
        private const int PollOffset = 152;
        private const int CancelOffset = 160;

        private readonly IntPtr _nativeContext;
        private readonly IntPtr _callFunctionPointer;
        private readonly IntPtr _pollFunctionPointer;
        private readonly IntPtr _cancelFunctionPointer;
        // Base Delegate type for the reason documented on
        // BootstrapHost.RootedNativeLog: a host thunk created from a
        // different delegate type with the same signature still must
        // be rootable and callable (via DynamicInvoke) rather than
        // discarded. These fields are the delegate roots.
        private readonly Delegate _callRoot;
        private readonly Delegate _pollRoot;
        private readonly Delegate _cancelRoot;

        private HostNativeCallbacks(IntPtr nativeContext, IntPtr callFunctionPointer,
            IntPtr pollFunctionPointer, IntPtr cancelFunctionPointer,
            Delegate callRoot, Delegate pollRoot, Delegate cancelRoot)
        {
            _nativeContext = nativeContext;
            _callFunctionPointer = callFunctionPointer;
            _pollFunctionPointer = pollFunctionPointer;
            _cancelFunctionPointer = cancelFunctionPointer;
            _callRoot = callRoot;
            _pollRoot = pollRoot;
            _cancelRoot = cancelRoot;
        }

        // Captures the native tail only when the caller-supplied
        // advertised prefix proves at least 168 readable bytes. The
        // prefix gate runs before any read of host storage tail
        // bytes (and before the managed layout check reads nothing
        // from the host at all), so a 128-byte HostApiV1 host is
        // rejected without touching offsets 128..168. On any failure
        // this returns false with callbacks null and no exception
        // escaping.
        internal static bool TryCapture(IntPtr hostApi, uint advertisedPrefix, out HostNativeCallbacks callbacks)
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
                if (!ValidateManagedLayouts())
                {
                    return false;
                }
                uint nativeVersion = unchecked((uint)Marshal.ReadInt32(hostApi, NativeVersionOffset));
                if (nativeVersion != NativeExtensionVersion)
                {
                    return false;
                }
                uint nativeSize = unchecked((uint)Marshal.ReadInt32(hostApi, NativeSizeOffset));
                if (nativeSize < RequiredPrefixSize)
                {
                    return false;
                }
                IntPtr nativeContext = Marshal.ReadIntPtr(hostApi, NativeContextOffset);
                if (nativeContext == IntPtr.Zero)
                {
                    return false;
                }
                IntPtr callFunctionPointer = Marshal.ReadIntPtr(hostApi, CallOffset);
                if (callFunctionPointer == IntPtr.Zero)
                {
                    return false;
                }
                IntPtr pollFunctionPointer = Marshal.ReadIntPtr(hostApi, PollOffset);
                if (pollFunctionPointer == IntPtr.Zero)
                {
                    return false;
                }
                IntPtr cancelFunctionPointer = Marshal.ReadIntPtr(hostApi, CancelOffset);
                if (cancelFunctionPointer == IntPtr.Zero)
                {
                    return false;
                }
                Delegate callRoot = Marshal.GetDelegateForFunctionPointer(
                    callFunctionPointer, typeof(CallNativeV1Delegate));
                Delegate pollRoot = Marshal.GetDelegateForFunctionPointer(
                    pollFunctionPointer, typeof(PollNativeV1Delegate));
                Delegate cancelRoot = Marshal.GetDelegateForFunctionPointer(
                    cancelFunctionPointer, typeof(CancelNativeV1Delegate));
                if (callRoot == null || pollRoot == null || cancelRoot == null)
                {
                    return false;
                }
                callbacks = new HostNativeCallbacks(nativeContext, callFunctionPointer,
                    pollFunctionPointer, cancelFunctionPointer, callRoot, pollRoot, cancelRoot);
                return true;
            }
            catch (Exception)
            {
                callbacks = null;
                return false;
            }
        }

        // Forwards call by reference. The receipt output buffer is
        // initialized (size 24, version 1, zero IDs) before the host
        // is invoked; whatever the host writes is returned verbatim
        // for the caller to validate. Exceptions propagate.
        internal int Call(ref NativeCallV1 call, out NativeRequestIdNative receipt)
        {
            receipt = NativeRequestIdNative.Initialized();
            CallNativeV1Delegate typed = _callRoot as CallNativeV1Delegate;
            if (typed != null)
            {
                return typed(_nativeContext, ref call, ref receipt);
            }
            // Thunk of another delegate type with the same signature:
            // DynamicInvoke marshals copies, so the updated boxed
            // ref arguments must be copied back explicitly.
            object[] args = new object[] { _nativeContext, call, receipt };
            object result = _callRoot.DynamicInvoke(args);
            call = (NativeCallV1)args[1];
            receipt = (NativeRequestIdNative)args[2];
            return (int)result;
        }

        // Forwards receipt by reference (the Rust signature takes it
        // as a const pointer). The completion output buffer is
        // initialized (size 104, version 1, all other fields zero)
        // before the host is invoked. Exceptions propagate.
        internal int Poll(NativeRequestIdNative receipt, out NativeCompletionNative completion)
        {
            completion = NativeCompletionNative.Initialized();
            PollNativeV1Delegate typed = _pollRoot as PollNativeV1Delegate;
            if (typed != null)
            {
                return typed(_nativeContext, ref receipt, ref completion);
            }
            object[] args = new object[] { _nativeContext, receipt, completion };
            object result = _pollRoot.DynamicInvoke(args);
            receipt = (NativeRequestIdNative)args[1];
            completion = (NativeCompletionNative)args[2];
            return (int)result;
        }

        // Same forwarding and initialization contract as Poll, via
        // the cancel callback. Exceptions propagate.
        internal int Cancel(NativeRequestIdNative receipt, out NativeCompletionNative completion)
        {
            completion = NativeCompletionNative.Initialized();
            CancelNativeV1Delegate typed = _cancelRoot as CancelNativeV1Delegate;
            if (typed != null)
            {
                return typed(_nativeContext, ref receipt, ref completion);
            }
            object[] args = new object[] { _nativeContext, receipt, completion };
            object result = _cancelRoot.DynamicInvoke(args);
            receipt = (NativeRequestIdNative)args[1];
            completion = (NativeCompletionNative)args[2];
            return (int)result;
        }

        // Managed layouts must match the Rust records exactly on
        // this x64/net48 target before any tail byte is read.
        private static bool ValidateManagedLayouts()
        {
            return Marshal.SizeOf(typeof(NativeRequestIdNative)) == 24
                && OffsetOf(typeof(NativeRequestIdNative), "Size") == 0
                && OffsetOf(typeof(NativeRequestIdNative), "Version") == 4
                && OffsetOf(typeof(NativeRequestIdNative), "OwnerGeneration") == 8
                && OffsetOf(typeof(NativeRequestIdNative), "RequestId") == 16
                && Marshal.SizeOf(typeof(NativeCompletionNative)) == 104
                && OffsetOf(typeof(NativeCompletionNative), "Size") == 0
                && OffsetOf(typeof(NativeCompletionNative), "Version") == 4
                && OffsetOf(typeof(NativeCompletionNative), "OwnerGeneration") == 8
                && OffsetOf(typeof(NativeCompletionNative), "RequestId") == 16
                && OffsetOf(typeof(NativeCompletionNative), "State") == 24
                && OffsetOf(typeof(NativeCompletionNative), "Status") == 28
                && OffsetOf(typeof(NativeCompletionNative), "Flags") == 32
                && OffsetOf(typeof(NativeCompletionNative), "ReturnCount") == 36
                && OffsetOf(typeof(NativeCompletionNative), "Returns") == 40
                && Marshal.SizeOf(typeof(NativeCallV1)) == 360
                && OffsetOf(typeof(NativeCallV1), "Size") == 0
                && OffsetOf(typeof(NativeCallV1), "Version") == 4
                && OffsetOf(typeof(NativeCallV1), "NativeId") == 8
                && OffsetOf(typeof(NativeCallV1), "ArgumentCount") == 16
                && OffsetOf(typeof(NativeCallV1), "ReturnCount") == 20
                && OffsetOf(typeof(NativeCallV1), "TimeoutMilliseconds") == 24
                && OffsetOf(typeof(NativeCallV1), "Flags") == 28
                && OffsetOf(typeof(NativeCallV1), "Status") == 32
                && OffsetOf(typeof(NativeCallV1), "Reserved") == 36
                && OffsetOf(typeof(NativeCallV1), "Arguments") == 40
                && OffsetOf(typeof(NativeCallV1), "Returns") == 296;
        }

        private static int OffsetOf(Type type, string fieldName)
        {
            return Marshal.OffsetOf(type, fieldName).ToInt32();
        }
    }
}
