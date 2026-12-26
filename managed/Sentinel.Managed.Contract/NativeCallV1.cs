using System;
using System.Runtime.InteropServices;

namespace Sentinel.Managed.Contract
{
    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    public struct NativeArgumentSlotsV1
    {
        public ulong Slot00, Slot01, Slot02, Slot03, Slot04, Slot05, Slot06, Slot07;
        public ulong Slot08, Slot09, Slot10, Slot11, Slot12, Slot13, Slot14, Slot15;
        public ulong Slot16, Slot17, Slot18, Slot19, Slot20, Slot21, Slot22, Slot23;
        public ulong Slot24, Slot25, Slot26, Slot27, Slot28, Slot29, Slot30, Slot31;
    }

    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    public struct NativeReturnSlotsV1
    {
        public ulong Slot00, Slot01, Slot02, Slot03, Slot04, Slot05, Slot06, Slot07;
    }

    /// <summary>
    /// 360-byte copied record. Slots are inline scalar data, never addresses,
    /// script/task object pointers, or tokens chosen to stand for pointers.
    /// The host validates the per-operation schema before constructing any
    /// title-specific call frame in its own storage.
    /// </summary>
    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    public struct NativeCallV1
    {
        public const uint ByteSize = 360;
        public const uint RecordVersion = 1;
        public const uint ArgumentCapacity = 32;
        public const uint ReturnCapacity = 8;
        public const uint StartedFlag = 1;
        public const uint MaximumTimeoutMilliseconds = 60000;

        public uint Size;
        public uint Version;
        public ulong NativeId;
        public uint ArgumentCount;
        public uint ReturnCount;
        public uint TimeoutMilliseconds;
        public uint Flags;
        public int Status;
        public uint Reserved;
        public NativeArgumentSlotsV1 Arguments;
        public NativeReturnSlotsV1 Returns;

        public NativeCallV1(Sentinel.Managed.Contract.NativeId nativeId, uint argumentCount,
            uint returnCount, uint timeoutMilliseconds)
        {
            this = new NativeCallV1();
            Size = ByteSize;
            Version = RecordVersion;
            NativeId = (ulong)nativeId;
            ArgumentCount = argumentCount;
            ReturnCount = returnCount;
            TimeoutMilliseconds = timeoutMilliseconds;
        }
    }
}
