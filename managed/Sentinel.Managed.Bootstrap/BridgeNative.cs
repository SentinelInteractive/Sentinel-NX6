using System;
using System.Runtime.InteropServices;

namespace Sentinel.Managed.Bootstrap
{
    // Native BridgeV1 table. Layout: sequential, pack 8, x64 pointers.
    // Total size is 48 bytes (u32 Size, u32 Version, then five pointers).
    // HostApi is an input filled by the native host before Init: it
    // points at the 128-byte HostApiV1 table. Bootstrap reads it and
    // publishes only Load/Advance/Unload/Inspect back into the table;
    // the HostApi field itself is never overwritten.
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    internal struct BridgeV1Native
    {
        public uint Size;
        public uint Version;
        public IntPtr Load;
        public IntPtr Advance;
        public IntPtr Unload;
        public IntPtr Inspect;
        public IntPtr HostApi;
    }

    // Native TickV1 record. Total size is 24 bytes.
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    internal struct NativeTickV1
    {
        public ulong Index;
        public double DeltaSeconds;
        public uint Flags;
        public uint Reserved;
    }

    // Native StepResultV1 record. Total size is 16 bytes.
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    internal struct NativeStepResultV1
    {
        public uint Size;
        public int Status;
        public ulong TickCount;
    }

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    internal delegate int BridgeLoadDelegate(IntPtr requestUtf8, uint length, out ulong token);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    internal delegate int BridgeAdvanceDelegate(ulong token, IntPtr tick, IntPtr stepResult);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    internal delegate int BridgeUnloadDelegate(ulong token, uint timeoutMs);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    internal delegate int BridgeInspectDelegate(ulong token, uint operation);

    // HostApiV1 log sink at offset 8, called with the context pointer
    // copied from offset 16. Length is passed as a full-width 64-bit
    // value: on x64 this also presents the correct low 32 bits to a
    // native signature declared with a 32-bit length, and the buffer
    // is always NUL-terminated after the copied bytes.
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    internal delegate void NativeLogDelegate(IntPtr context, IntPtr utf8Data, ulong length);
}
