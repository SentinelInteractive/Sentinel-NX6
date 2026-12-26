using System;

namespace Rage
{
    /// <summary>
    /// First-element helpers for arrays of entity wrappers. A null source
    /// or predicate is rejected; an empty source, or a predicate that
    /// matches nothing, yields null. The predicate form evaluates entries
    /// in array order and stops at the first match.
    /// </summary>
    public static class Extensions
    {
        public static Ped FirstOrDefault(this Ped[] source)
        {
            return FirstOrDefaultCore(source);
        }

        public static Ped FirstOrDefault(this Ped[] source, Func<Ped, bool> predicate)
        {
            return FirstOrDefaultCore(source, predicate);
        }

        public static Vehicle FirstOrDefault(this Vehicle[] source)
        {
            return FirstOrDefaultCore(source);
        }

        public static Vehicle FirstOrDefault(this Vehicle[] source, Func<Vehicle, bool> predicate)
        {
            return FirstOrDefaultCore(source, predicate);
        }

        public static T FirstOrDefault<T>(this T[] source) where T : Entity
        {
            return FirstOrDefaultCore(source);
        }

        public static T FirstOrDefault<T>(this T[] source, Func<T, bool> predicate) where T : Entity
        {
            return FirstOrDefaultCore(source, predicate);
        }

        private static T FirstOrDefaultCore<T>(T[] source) where T : Entity
        {
            if (source == null) throw new ArgumentNullException("source");
            return source.Length == 0 ? default(T) : source[0];
        }

        private static T FirstOrDefaultCore<T>(T[] source, Func<T, bool> predicate) where T : Entity
        {
            if (source == null) throw new ArgumentNullException("source");
            if (predicate == null) throw new ArgumentNullException("predicate");
            for (int index = 0; index < source.Length; index++)
            {
                T candidate = source[index];
                if (predicate(candidate)) return candidate;
            }
            return default(T);
        }
    }

    /// <summary>
    /// Local nearest-entity search over caller-supplied entity wrapper
    /// arrays. Distances are Euclidean and use each entity's current
    /// Position observation; SpawnSnapshot submission metadata is never
    /// used as a position fallback, and a snapshot failure on any
    /// examined candidate propagates instead of being skipped over.
    /// Null entries are skipped, an empty array yields null, and the
    /// first candidate wins an exact distance tie. The parameterless
    /// forms enumerate through World and preserve its service failures.
    /// The generic forms accept typed Object arrays as well as other
    /// Entity subtype arrays; Entity-array overloads remain available.
    /// </summary>
    public static class Entities
    {
        public static Ped GetClosestPed(Vector3 position)
        {
            ValidatePosition(position);
            return Closest(World.GetAllPeds(), position.X, position.Y, position.Z, false, 0f);
        }

        public static Ped GetClosestPed(Vector3 position, float maxDistance)
        {
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(World.GetAllPeds(), position.X, position.Y, position.Z, true, maxDistance);
        }

        public static Ped GetClosestPed(Ped[] candidates, Vector3 position)
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            return Closest(candidates, position.X, position.Y, position.Z, false, 0f);
        }

        public static Ped GetClosestPed(Ped[] candidates, Vector3 position, float maxDistance)
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(candidates, position.X, position.Y, position.Z, true, maxDistance);
        }

        public static Ped GetClosestPed(Sentinel.WorldPosition position)
        {
            ValidatePosition(position);
            return Closest(World.GetAllPeds(), position.X, position.Y, position.Z, false, 0f);
        }

        public static Ped GetClosestPed(Sentinel.WorldPosition position, float maxDistance)
        {
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(World.GetAllPeds(), position.X, position.Y, position.Z, true, maxDistance);
        }

        public static Ped GetClosestPed(Ped[] candidates, Sentinel.WorldPosition position)
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            return Closest(candidates, position.X, position.Y, position.Z, false, 0f);
        }

        public static Ped GetClosestPed(Ped[] candidates, Sentinel.WorldPosition position, float maxDistance)
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(candidates, position.X, position.Y, position.Z, true, maxDistance);
        }

        public static Vehicle GetClosestVehicle(Vector3 position)
        {
            ValidatePosition(position);
            return Closest(World.GetAllVehicles(), position.X, position.Y, position.Z, false, 0f);
        }

        public static Vehicle GetClosestVehicle(Vector3 position, float maxDistance)
        {
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(World.GetAllVehicles(), position.X, position.Y, position.Z, true, maxDistance);
        }

        public static Vehicle GetClosestVehicle(Vehicle[] candidates, Vector3 position)
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            return Closest(candidates, position.X, position.Y, position.Z, false, 0f);
        }

        public static Vehicle GetClosestVehicle(Vehicle[] candidates, Vector3 position, float maxDistance)
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(candidates, position.X, position.Y, position.Z, true, maxDistance);
        }

        public static Vehicle GetClosestVehicle(Sentinel.WorldPosition position)
        {
            ValidatePosition(position);
            return Closest(World.GetAllVehicles(), position.X, position.Y, position.Z, false, 0f);
        }

        public static Vehicle GetClosestVehicle(Sentinel.WorldPosition position, float maxDistance)
        {
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(World.GetAllVehicles(), position.X, position.Y, position.Z, true, maxDistance);
        }

        public static Vehicle GetClosestVehicle(Vehicle[] candidates, Sentinel.WorldPosition position)
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            return Closest(candidates, position.X, position.Y, position.Z, false, 0f);
        }

        public static Vehicle GetClosestVehicle(Vehicle[] candidates, Sentinel.WorldPosition position, float maxDistance)
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(candidates, position.X, position.Y, position.Z, true, maxDistance);
        }

        public static Entity GetClosestObject(Vector3 position)
        {
            ValidatePosition(position);
            return Closest(World.GetAllObjects(), position.X, position.Y, position.Z, false, 0f);
        }

        public static Entity GetClosestObject(Vector3 position, float maxDistance)
        {
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(World.GetAllObjects(), position.X, position.Y, position.Z, true, maxDistance);
        }

        public static Entity GetClosestObject(Entity[] candidates, Vector3 position)
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            return Closest(candidates, position.X, position.Y, position.Z, false, 0f);
        }

        public static Entity GetClosestObject(Entity[] candidates, Vector3 position, float maxDistance)
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(candidates, position.X, position.Y, position.Z, true, maxDistance);
        }

        public static Entity GetClosestObject(Sentinel.WorldPosition position)
        {
            ValidatePosition(position);
            return Closest(World.GetAllObjects(), position.X, position.Y, position.Z, false, 0f);
        }

        public static Entity GetClosestObject(Sentinel.WorldPosition position, float maxDistance)
        {
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(World.GetAllObjects(), position.X, position.Y, position.Z, true, maxDistance);
        }

        public static Entity GetClosestObject(Entity[] candidates, Sentinel.WorldPosition position)
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            return Closest(candidates, position.X, position.Y, position.Z, false, 0f);
        }

        public static Entity GetClosestObject(Entity[] candidates, Sentinel.WorldPosition position, float maxDistance)
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(candidates, position.X, position.Y, position.Z, true, maxDistance);
        }

        public static T GetClosestObject<T>(T[] candidates, Vector3 position) where T : Entity
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            return Closest(candidates, position.X, position.Y, position.Z, false, 0f);
        }

        public static T GetClosestObject<T>(T[] candidates, Vector3 position, float maxDistance) where T : Entity
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(candidates, position.X, position.Y, position.Z, true, maxDistance);
        }

        public static T GetClosestObject<T>(T[] candidates, Sentinel.WorldPosition position) where T : Entity
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            return Closest(candidates, position.X, position.Y, position.Z, false, 0f);
        }

        public static T GetClosestObject<T>(T[] candidates, Sentinel.WorldPosition position, float maxDistance) where T : Entity
        {
            ValidateCandidates(candidates);
            ValidatePosition(position);
            ValidateMaxDistance(maxDistance);
            return Closest(candidates, position.X, position.Y, position.Z, true, maxDistance);
        }

        private static T Closest<T>(T[] candidates, float x, float y, float z,
            bool hasMaxDistance, float maxDistance) where T : Entity
        {
            T best = null;
            double bestDistance = 0;
            bool haveBest = false;
            for (int index = 0; index < candidates.Length; index++)
            {
                T candidate = candidates[index];
                if (candidate == null) continue;
                Sentinel.WorldPosition observed = candidate.Position;
                if (!observed.IsFinite) continue;
                double dx = (double)observed.X - x;
                double dy = (double)observed.Y - y;
                double dz = (double)observed.Z - z;
                double distance = Math.Sqrt(dx * dx + dy * dy + dz * dz);
                if (hasMaxDistance && distance > (double)maxDistance) continue;
                if (!haveBest || distance < bestDistance)
                {
                    best = candidate;
                    bestDistance = distance;
                    haveBest = true;
                }
            }
            return best;
        }

        private static void ValidateCandidates<T>(T[] candidates) where T : Entity
        {
            if (candidates == null) throw new ArgumentNullException("candidates");
        }

        private static void ValidatePosition(Vector3 position)
        {
            if (!Finite(position.X) || !Finite(position.Y) || !Finite(position.Z))
            {
                throw new ArgumentException("Position must be finite.", "position");
            }
        }

        private static void ValidatePosition(Sentinel.WorldPosition position)
        {
            if (!position.IsFinite)
            {
                throw new ArgumentException("Position must be finite.", "position");
            }
        }

        private static void ValidateMaxDistance(float maxDistance)
        {
            if (!Finite(maxDistance) || maxDistance < 0f)
            {
                throw new ArgumentException("Max distance must be finite and nonnegative.", "maxDistance");
            }
        }

        private static bool Finite(float value)
        {
            return !float.IsNaN(value) && !float.IsInfinity(value);
        }
    }
}
