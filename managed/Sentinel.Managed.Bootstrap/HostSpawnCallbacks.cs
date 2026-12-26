using System;
using System.Runtime.InteropServices;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    [StructLayout(LayoutKind.Explicit, Size = 40, Pack = 8)]
    internal struct SpawnRequestNative
    {
        internal const uint ByteSize = 40;

        [FieldOffset(0)] public uint Size;
        [FieldOffset(4)] public uint Version;
        [FieldOffset(8)] public uint Kind;
        [FieldOffset(12)] public uint TimeoutMilliseconds;
        [FieldOffset(16)] public ulong Model;
        [FieldOffset(24)] public WorldPositionV1 Offset;
        [FieldOffset(36)] public uint Reserved;
    }

    [StructLayout(LayoutKind.Explicit, Size = 112, Pack = 8)]
    internal struct SpawnResultNative
    {
        internal const uint ByteSize = 112;
        internal const uint MayHaveStarted = 1;
        internal const uint Retained = 2;
        internal const uint DeleteRequested = 4;
        internal const uint DeleteMayHaveStarted = 8;
        internal const uint DeleteRetained = 16;
        internal const uint EntityGone = 32;
        internal const uint AllFlags = MayHaveStarted | Retained | DeleteRequested
            | DeleteMayHaveStarted | DeleteRetained | EntityGone;

        [FieldOffset(0)] public uint Size;
        [FieldOffset(4)] public uint Version;
        [FieldOffset(8)] public ulong Ticket;
        [FieldOffset(16)] public int Status;
        [FieldOffset(20)] public int DeleteStatus;
        [FieldOffset(24)] public uint Kind;
        [FieldOffset(28)] public uint Flags;
        [FieldOffset(32)] public ulong Model;
        [FieldOffset(40)] public WorldEntityRefNative Entity;
        [FieldOffset(72)] public ulong HandleLow;
        [FieldOffset(80)] public ulong HandleHigh;
        [FieldOffset(88)] public WorldPositionV1 Position;
        [FieldOffset(100)] public int Health;
        [FieldOffset(104)] public float HeadingDegrees;
        [FieldOffset(108)] public uint Reserved;

        internal static SpawnResultNative Initialized()
        {
            return new SpawnResultNative
            {
                Size = ByteSize, Version = 1, Entity = WorldEntityRefNative.Initialized()
            };
        }
    }

    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    internal delegate int SpawnOpenV1Delegate(IntPtr context, ref WorldOwnerNative result);
    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    internal delegate int SpawnSubmitV1Delegate(IntPtr context, ref WorldOwnerNative owner,
        ref SpawnRequestNative request, ref SpawnResultNative result);
    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    internal delegate int SpawnPollV1Delegate(IntPtr context, ref WorldOwnerNative owner,
        uint operation, ulong ticket, ref SpawnResultNative result);
    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    internal delegate int SpawnDeleteV1Delegate(IntPtr context, ref WorldOwnerNative owner,
        ref WorldEntityRefNative entity, uint timeoutMilliseconds);
    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    internal delegate int SpawnCloseV1Delegate(IntPtr context, ref WorldOwnerNative owner);

    internal sealed class HostSpawnCallbacks
    {
        internal const uint RequiredPrefixSize = 336;
        internal const uint PollTicket = 0;
        internal const uint CancelTicket = 1;
        internal const uint PollPlayer = 2;
        internal const uint ValidatePlayer = 3;
        internal const ulong PlayerEntityId = ulong.MaxValue;

        private readonly IntPtr _context;
        private readonly SpawnOpenV1Delegate _open;
        private readonly SpawnSubmitV1Delegate _submit;
        private readonly SpawnPollV1Delegate _poll;
        private readonly SpawnDeleteV1Delegate _delete;
        private readonly SpawnCloseV1Delegate _close;

        private HostSpawnCallbacks(IntPtr context, SpawnOpenV1Delegate open,
            SpawnSubmitV1Delegate submit, SpawnPollV1Delegate poll,
            SpawnDeleteV1Delegate delete, SpawnCloseV1Delegate close)
        {
            _context = context;
            _open = open;
            _submit = submit;
            _poll = poll;
            _delete = delete;
            _close = close;
        }

        internal static bool TryCapture(IntPtr hostApi, uint prefix, out HostSpawnCallbacks callbacks)
        {
            callbacks = null;
            if (prefix < RequiredPrefixSize || hostApi == IntPtr.Zero || IntPtr.Size != 8) return false;
            try
            {
                uint size = unchecked((uint)Marshal.ReadInt32(hostApi, 292));
                if (Marshal.ReadInt32(hostApi, 288) != 1 || size < RequiredPrefixSize || size > prefix)
                    return false;
                IntPtr context = Marshal.ReadIntPtr(hostApi, 16);
                if (context == IntPtr.Zero) return false;
                SpawnOpenV1Delegate open = Capture<SpawnOpenV1Delegate>(hostApi, 296);
                SpawnSubmitV1Delegate submit = Capture<SpawnSubmitV1Delegate>(hostApi, 304);
                SpawnPollV1Delegate poll = Capture<SpawnPollV1Delegate>(hostApi, 312);
                SpawnDeleteV1Delegate delete = Capture<SpawnDeleteV1Delegate>(hostApi, 320);
                SpawnCloseV1Delegate close = Capture<SpawnCloseV1Delegate>(hostApi, 328);
                if (open == null || submit == null || poll == null || delete == null || close == null)
                    return false;
                callbacks = new HostSpawnCallbacks(context, open, submit, poll, delete, close);
                return true;
            }
            catch (Exception) { return false; }
        }

        private static T Capture<T>(IntPtr table, int offset) where T : class
        {
            IntPtr address = Marshal.ReadIntPtr(table, offset);
            return address == IntPtr.Zero ? null : Marshal.GetDelegateForFunctionPointer(address, typeof(T)) as T;
        }

        internal int Open(ref WorldOwnerNative owner) { return _open(_context, ref owner); }

        internal int Submit(WorldOwnerNative owner, SpawnRequestNative request, out SpawnResultNative result)
        {
            result = SpawnResultNative.Initialized();
            return _submit(_context, ref owner, ref request, ref result);
        }

        internal int Poll(WorldOwnerNative owner, uint operation, ulong ticket, out SpawnResultNative result)
        {
            result = SpawnResultNative.Initialized();
            return _poll(_context, ref owner, operation, ticket, ref result);
        }

        internal int Delete(WorldOwnerNative owner, WorldEntityRefNative entity, uint timeoutMilliseconds)
        {
            return _delete(_context, ref owner, ref entity, timeoutMilliseconds);
        }

        internal int Close(WorldOwnerNative owner) { return _close(_context, ref owner); }
    }
}
