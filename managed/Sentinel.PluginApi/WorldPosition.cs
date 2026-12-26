using System;
using Sentinel.Managed.Contract;

namespace Sentinel
{
    /// <summary>Copied world coordinates; the backend qualifies the title's coordinate mapping.</summary>
    [Serializable]
    public struct WorldPosition
    {
        private readonly float _x;
        private readonly float _y;
        private readonly float _z;

        public WorldPosition(float x, float y, float z)
        {
            _x = x;
            _y = y;
            _z = z;
        }

        public float X { get { return _x; } }
        public float Y { get { return _y; } }
        public float Z { get { return _z; } }
        public bool IsFinite { get { return Finite(_x) && Finite(_y) && Finite(_z); } }

        internal static bool Finite(float value)
        {
            return value >= -float.MaxValue && value <= float.MaxValue;
        }

        internal WorldPositionV1 ToContract()
        {
            return new WorldPositionV1(_x, _y, _z);
        }
    }
}
