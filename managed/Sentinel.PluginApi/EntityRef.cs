using System;
using System.Runtime.InteropServices;
using Sentinel.Managed.Contract;

namespace Sentinel
{
    /// <summary>
    /// Opaque 16-byte entity reference. It carries no raw address and
    /// has no public numeric construction or address conversion method.
    /// SpawnRequest exposes only a validated host-issued registry reference.
    /// The all-zero value is the reserved invalid sentinel
    /// (<see cref="Empty"/>); a host-issued reference must never have
    /// both words zero. Keeping a reference does not keep its entity
    /// alive, and copying one does not acquire ownership.
    /// Newly issued spawn references require two nonzero host registry
    /// identities. IsValid checks only local nonemptiness, not live validity.
    /// </summary>
    [Serializable]
    [StructLayout(LayoutKind.Sequential, Pack = 8)]
    public struct EntityRef : IEntityRefV1, IEquatable<EntityRef>
    {
        public static readonly EntityRef Empty = new EntityRef(0, 0);

        private readonly ulong _word0;
        private readonly ulong _word1;

        internal EntityRef(ulong word0, ulong word1)
        {
            _word0 = word0;
            _word1 = word1;
        }

        internal bool TryGetIdentity(out ulong entityGeneration, out ulong entityIssuance)
        {
            entityGeneration = _word0;
            entityIssuance = _word1;
            return entityGeneration != 0 && entityIssuance != 0;
        }

        public bool IsValid
        {
            get { return _word0 != 0 || _word1 != 0; }
        }

        public bool Equals(EntityRef other)
        {
            return _word0 == other._word0 && _word1 == other._word1;
        }

        public override bool Equals(object obj)
        {
            if (!(obj is EntityRef))
            {
                return false;
            }
            return Equals((EntityRef)obj);
        }

        public override int GetHashCode()
        {
            unchecked
            {
                return (_word0.GetHashCode() * 397) ^ _word1.GetHashCode();
            }
        }

        public static bool operator ==(EntityRef left, EntityRef right)
        {
            return left.Equals(right);
        }

        public static bool operator !=(EntityRef left, EntityRef right)
        {
            return !left.Equals(right);
        }

        public override string ToString()
        {
            return IsValid ? "EntityRef" : "EntityRef(empty)";
        }
    }
}
