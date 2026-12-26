using System;

namespace Sentinel
{
    /// <summary>A full 64-bit model identifier. It is never interpreted as an address.</summary>
    [Serializable]
    public struct ModelKey : IEquatable<ModelKey>
    {
        private readonly ulong _value;

        public ModelKey(ulong value)
        {
            _value = value;
        }

        public ulong Value { get { return _value; } }
        public bool IsValid { get { return _value != 0; } }
        public bool Equals(ModelKey other) { return _value == other._value; }
        public override bool Equals(object obj) { return obj is ModelKey && Equals((ModelKey)obj); }
        public override int GetHashCode() { return _value.GetHashCode(); }
        public static bool operator ==(ModelKey left, ModelKey right) { return left.Equals(right); }
        public static bool operator !=(ModelKey left, ModelKey right) { return !left.Equals(right); }
    }
}
