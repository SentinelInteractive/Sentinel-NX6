using System;
using System.Runtime.InteropServices;
using Sentinel.Managed.Contract;

namespace Sentinel
{
    /// <summary>Plugin-facing tick record; mirrors TickV1 fields.</summary>
    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    public struct Tick : IEquatable<Tick>
    {
        private ulong _index;
        private double _deltaSeconds;
        private uint _flags;

        public Tick(ulong index, double deltaSeconds, uint flags)
        {
            _index = index;
            _deltaSeconds = deltaSeconds;
            _flags = flags;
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

        internal static Tick FromContract(TickV1 tick)
        {
            return new Tick(tick.Index, tick.DeltaSeconds, tick.Flags);
        }

        internal TickV1 ToContract()
        {
            return new TickV1(_index, _deltaSeconds, _flags);
        }

        public bool Equals(Tick other)
        {
            return _index == other._index
                && _deltaSeconds == other._deltaSeconds
                && _flags == other._flags;
        }

        public override bool Equals(object obj)
        {
            if (!(obj is Tick))
            {
                return false;
            }
            return Equals((Tick)obj);
        }

        public override int GetHashCode()
        {
            unchecked
            {
                int hash = _index.GetHashCode();
                hash = (hash * 397) ^ _deltaSeconds.GetHashCode();
                hash = (hash * 397) ^ (int)_flags;
                return hash;
            }
        }

        public static bool operator ==(Tick left, Tick right)
        {
            return left.Equals(right);
        }

        public static bool operator !=(Tick left, Tick right)
        {
            return !left.Equals(right);
        }
    }
}
