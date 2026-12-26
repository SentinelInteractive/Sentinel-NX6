using System;
using System.Runtime.InteropServices;

namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Serializable step result, 16 bytes: Size (u32, offset 0, set to
    /// 16 by the constructor), Status (i32, offset 4), TickCount
    /// (u64, offset 8). The bootstrap copies these fields into its own
    /// native DTO; this managed layout is not used directly at the
    /// native boundary.
    /// </summary>
    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    public struct StepResultV1 : IEquatable<StepResultV1>
    {
        private uint _size;
        private int _status;
        private ulong _tickCount;

        public StepResultV1(int status, ulong tickCount)
        {
            _size = 16;
            _status = status;
            _tickCount = tickCount;
        }

        public uint Size
        {
            get { return _size; }
            set { _size = value; }
        }

        public int Status
        {
            get { return _status; }
            set { _status = value; }
        }

        public ulong TickCount
        {
            get { return _tickCount; }
            set { _tickCount = value; }
        }

        public bool Equals(StepResultV1 other)
        {
            return _size == other._size
                && _status == other._status
                && _tickCount == other._tickCount;
        }

        public override bool Equals(object obj)
        {
            if (!(obj is StepResultV1))
            {
                return false;
            }
            return Equals((StepResultV1)obj);
        }

        public override int GetHashCode()
        {
            unchecked
            {
                int hash = (int)_size;
                hash = (hash * 397) ^ _status;
                hash = (hash * 397) ^ _tickCount.GetHashCode();
                return hash;
            }
        }

        public static bool operator ==(StepResultV1 left, StepResultV1 right)
        {
            return left.Equals(right);
        }

        public static bool operator !=(StepResultV1 left, StepResultV1 right)
        {
            return !left.Equals(right);
        }
    }
}
