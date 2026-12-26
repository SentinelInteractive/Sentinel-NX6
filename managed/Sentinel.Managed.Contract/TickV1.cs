using System;
using System.Runtime.InteropServices;

namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Serializable tick record. Managed fields are Index, DeltaSeconds
    /// and Flags; Reserved mirrors the native u32 padding field and is
    /// zero unless a caller sets it explicitly.
    /// </summary>
    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    public struct TickV1 : IEquatable<TickV1>
    {
        private ulong _index;
        private double _deltaSeconds;
        private uint _flags;
        private uint _reserved;

        public TickV1(ulong index, double deltaSeconds, uint flags)
        {
            _index = index;
            _deltaSeconds = deltaSeconds;
            _flags = flags;
            _reserved = 0;
        }

        public ulong Index
        {
            get { return _index; }
            set { _index = value; }
        }

        public double DeltaSeconds
        {
            get { return _deltaSeconds; }
            set { _deltaSeconds = value; }
        }

        public uint Flags
        {
            get { return _flags; }
            set { _flags = value; }
        }

        public uint Reserved
        {
            get { return _reserved; }
            set { _reserved = value; }
        }

        public bool Equals(TickV1 other)
        {
            return _index == other._index
                && _deltaSeconds == other._deltaSeconds
                && _flags == other._flags
                && _reserved == other._reserved;
        }

        public override bool Equals(object obj)
        {
            if (!(obj is TickV1))
            {
                return false;
            }
            return Equals((TickV1)obj);
        }

        public override int GetHashCode()
        {
            unchecked
            {
                int hash = _index.GetHashCode();
                hash = (hash * 397) ^ _deltaSeconds.GetHashCode();
                hash = (hash * 397) ^ (int)_flags;
                hash = (hash * 397) ^ (int)_reserved;
                return hash;
            }
        }

        public static bool operator ==(TickV1 left, TickV1 right)
        {
            return left.Equals(right);
        }

        public static bool operator !=(TickV1 left, TickV1 right)
        {
            return !left.Equals(right);
        }
    }
}
