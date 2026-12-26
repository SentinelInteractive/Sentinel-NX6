using System;
using Sentinel.Managed.Contract;

namespace Rage
{
    /// <summary>A copied 16-byte title handle. It cannot be used as a host entity reference.</summary>
    public struct EntityHandle : IEquatable<EntityHandle>
    {
        private readonly ulong _low;
        private readonly ulong _high;

        internal EntityHandle(ulong low, ulong high)
        {
            _low = low;
            _high = high;
        }

        public ulong Low { get { return _low; } }
        public ulong High { get { return _high; } }
        public bool IsValid { get { return _low != 0 || _high != 0; } }
        public bool Equals(EntityHandle other) { return _low == other._low && _high == other._high; }
        public override bool Equals(object other) { return other is EntityHandle && Equals((EntityHandle)other); }
        public override int GetHashCode() { return _low.GetHashCode() ^ _high.GetHashCode(); }
        public override string ToString()
        {
            return _high.ToString("X16", System.Globalization.CultureInfo.InvariantCulture)
                + ":" + _low.ToString("X16", System.Globalization.CultureInfo.InvariantCulture);
        }
    }

    /// <summary>
    /// Immutable copied spawn submission metadata. It records the requested
    /// position, heading and model, not a live transform or existence result.
    /// </summary>
    public sealed class SpawnSnapshot
    {
        private readonly Sentinel.ModelKey _model;
        private readonly Sentinel.WorldPosition _position;
        private readonly float _headingDegrees;

        internal SpawnSnapshot(Sentinel.ModelKey model, Sentinel.WorldPosition position,
            float headingDegrees)
        {
            _model = model;
            _position = position;
            _headingDegrees = headingDegrees;
        }

        public Sentinel.ModelKey Model { get { return _model; } }
        public Sentinel.WorldPosition Position { get { return _position; } }
        public float HeadingDegrees { get { return _headingDegrees; } }
    }

    /// <summary>
    /// Value-only XYZ rotation in degrees, independent of a heading observation.
    /// </summary>
    public struct EntityRotation
    {
        private readonly float _xDegrees;
        private readonly float _yDegrees;
        private readonly float _zDegrees;

        public EntityRotation(float xDegrees, float yDegrees, float zDegrees)
        {
            _xDegrees = xDegrees;
            _yDegrees = yDegrees;
            _zDegrees = zDegrees;
        }

        public float XDegrees { get { return _xDegrees; } }
        public float YDegrees { get { return _yDegrees; } }
        public float ZDegrees { get { return _zDegrees; } }
    }

    /// <summary>
    /// An opaque host-issued reference. Properties read copied observations
    /// through the world that issued it.
    /// </summary>
    public abstract class Entity
    {
        private readonly Sentinel.World _originatingWorld;
        private readonly Sentinel.EntityRef _reference;
        private readonly SpawnSnapshot _spawnSnapshot;

        internal Entity(Sentinel.World originatingWorld, Sentinel.EntityRef reference,
            SpawnSnapshot spawnSnapshot)
        {
            if (originatingWorld == null) throw new ArgumentNullException("originatingWorld");
            ulong generation;
            ulong issuance;
            if (!reference.TryGetIdentity(out generation, out issuance)
                || (spawnSnapshot != null && (!spawnSnapshot.Model.IsValid || !spawnSnapshot.Position.IsFinite
                || !Sentinel.WorldPosition.Finite(spawnSnapshot.HeadingDegrees))))
            {
                throw new ArgumentException("A validated host-issued entity is required.");
            }
            _originatingWorld = originatingWorld;
            _reference = reference;
            _spawnSnapshot = spawnSnapshot;
        }

        public Sentinel.EntityRef Reference { get { return _reference; } }
        public SpawnSnapshot SpawnSnapshot { get { return _spawnSnapshot; } }

        /// <summary>Reads copied coordinates from the current validated snapshot.</summary>
        public Sentinel.WorldPosition Position
        {
            get
            {
                EntitySnapshotV1 snapshot = RequireSnapshot("Entity.Position");
                return new Sentinel.WorldPosition(snapshot.Position.X, snapshot.Position.Y, snapshot.Position.Z);
            }
        }

        /// <summary>Reads the full model key from the current validated snapshot.</summary>
        public Sentinel.ModelKey Model
        {
            get { return new Sentinel.ModelKey(RequireSnapshot("Entity.Model").ModelKey); }
        }

        public float HeadingDegrees
        {
            get { return RequireSnapshot("Entity.HeadingDegrees").HeadingDegrees; }
        }

        public EntityRotation Rotation
        {
            get
            {
                WorldPositionV1 value = RequireState(EntityFieldsV1.Rotation, "Entity.Rotation").RotationDegrees;
                return new EntityRotation(value.X, value.Y, value.Z);
            }
        }

        public int Health
        {
            get { return RequireState(EntityFieldsV1.Health, "Entity.Health").Health; }
        }

        public int MaxHealth { get { return RequireState(EntityFieldsV1.MaxHealth, "Entity.MaxHealth").MaxHealth; } }

        /// <summary>Returns only the independently supplied host handle copy.</summary>
        public int Handle
        {
            get { return RequireState(EntityFieldsV1.Handle, "Entity.Handle").Handle; }
        }

        /// <summary>Reads both observed title handle words without converting them to the legacy integer handle.</summary>
        public EntityHandle TitleHandle
        {
            get
            {
                EntityStateV1 state = RequireState(EntityFieldsV1.FullHandle, "Entity.TitleHandle");
                return new EntityHandle(state.HandleLow, state.HandleHigh);
            }
        }

        public bool Exists()
        {
            return RequireState(EntityFieldsV1.Exists, "Entity.Exists").Exists;
        }

        public bool IsDead { get { return RequireState(EntityFieldsV1.IsDead, "Entity.IsDead").IsDead; } }
        public bool IsInVehicle { get { return RequireState(EntityFieldsV1.IsInVehicle, "Entity.IsInVehicle").IsInVehicle; } }
        public bool IsPositionFrozen { get { return RequireState(EntityFieldsV1.IsPositionFrozen, "Entity.IsPositionFrozen").IsPositionFrozen; } }
        public Vehicle CurrentVehicle
        {
            get
            {
                EntityStateV1 state = RequireState(EntityFieldsV1.CurrentVehicle, "Entity.CurrentVehicle");
                return state.RelatedVehicles.Length == 0 ? null
                    : (Vehicle)World.Wrap(_originatingWorld, state.RelatedVehicles[0]);
            }
        }

        public NativeCallStatus SetPosition(Sentinel.WorldPosition position)
        {
            if (!position.IsFinite) return NativeCallStatus.InvalidArgument;
            return Mutate(new EntityMutationV1 { Kind = EntityMutationKindV1.SetPosition,
                Vector = new WorldPositionV1(position.X, position.Y, position.Z) });
        }

        public NativeCallStatus SetRotation(EntityRotation rotation)
        {
            if (!Sentinel.WorldPosition.Finite(rotation.XDegrees)
                || !Sentinel.WorldPosition.Finite(rotation.YDegrees)
                || !Sentinel.WorldPosition.Finite(rotation.ZDegrees)) return NativeCallStatus.InvalidArgument;
            return Mutate(new EntityMutationV1 { Kind = EntityMutationKindV1.SetRotation,
                Vector = new WorldPositionV1(rotation.XDegrees, rotation.YDegrees, rotation.ZDegrees) });
        }

        public NativeCallStatus SetHealth(int health)
        {
            if (health < 0) return NativeCallStatus.InvalidArgument;
            return Mutate(new EntityMutationV1 { Kind = EntityMutationKindV1.SetHealth, Integer = health });
        }

        public NativeCallStatus SetModel(Sentinel.ModelKey model)
        {
            if (!model.IsValid) return NativeCallStatus.InvalidArgument;
            return Mutate(new EntityMutationV1 { Kind = EntityMutationKindV1.SetModel, ModelKey = model.Value });
        }

        protected EntityStateV1 RequireState(EntityFieldsV1 field, string operation)
        {
            EntityStateV1 state = World.GetEntityState(this);
            NativeCallStatus status = state.Snapshot.Status;
            if (status == NativeCallStatus.Ok && (state.Fields & field) != field)
                status = NativeCallStatus.Unsupported;
            if (status != NativeCallStatus.Ok) throw new Native.NativeCallException(status, operation, false);
            return state;
        }

        protected NativeCallStatus Mutate(EntityMutationV1 mutation)
        {
            mutation.Version = 1;
            return World.Mutate(this, mutation);
        }

        private EntitySnapshotV1 RequireSnapshot(string operation)
        {
            EntitySnapshotV1 snapshot = World.GetEntity(this);
            if (snapshot.Status != NativeCallStatus.Ok)
            {
                throw new Native.NativeCallException(snapshot.Status, operation, false);
            }
            return snapshot;
        }

        internal Sentinel.World OriginatingWorld { get { return _originatingWorld; } }
    }

    public sealed class Ped : Entity
    {
        internal Ped(Sentinel.World originatingWorld, Sentinel.EntityRef reference,
            SpawnSnapshot spawnSnapshot)
            : base(originatingWorld, reference, spawnSnapshot)
        {
        }

        public bool TryGetCurrentVehicle(out Vehicle vehicle)
        {
            vehicle = CurrentVehicle;
            return vehicle != null;
        }

        public PedGenderV1 Gender { get { return RequireState(EntityFieldsV1.Gender, "Ped.Gender").Gender; } }
        public bool IsHuman { get { return RequireState(EntityFieldsV1.IsHuman, "Ped.IsHuman").IsHuman; } }
        public ulong WeaponHash { get { return RequireState(EntityFieldsV1.WeaponHash, "Ped.WeaponHash").WeaponHash; } }
        public int Armor { get { return RequireState(EntityFieldsV1.Armor, "Ped.Armor").Armor; } }
        public NativeCallStatus TaskWander() { return Mutate(new EntityMutationV1 { Kind = EntityMutationKindV1.TaskWander }); }
        public NativeCallStatus TaskStandStill(int milliseconds)
        {
            if (milliseconds < 0) return NativeCallStatus.InvalidArgument;
            return Mutate(new EntityMutationV1 { Kind = EntityMutationKindV1.TaskStandStill, Integer = milliseconds });
        }
        public NativeCallStatus Kill() { return Mutate(new EntityMutationV1 { Kind = EntityMutationKindV1.Kill }); }
    }

    public sealed class Vehicle : Entity
    {
        internal Vehicle(Sentinel.World originatingWorld, Sentinel.EntityRef reference,
            SpawnSnapshot spawnSnapshot)
            : base(originatingWorld, reference, spawnSnapshot)
        {
        }

        public bool IsEngineRunning { get { return RequireState(EntityFieldsV1.IsEngineRunning, "Vehicle.IsEngineRunning").IsEngineRunning; } }
        public NativeCallStatus SetEngineRunning(bool running)
        {
            return Mutate(new EntityMutationV1 { Kind = EntityMutationKindV1.SetEngineRunning, Boolean = running });
        }
        public bool IsPlane { get { return RequireState(EntityFieldsV1.VehicleClass, "Vehicle.IsPlane").IsPlane; } }
        public bool IsHelicopter { get { return RequireState(EntityFieldsV1.VehicleClass, "Vehicle.IsHelicopter").IsHelicopter; } }
        public bool IsBike { get { return RequireState(EntityFieldsV1.VehicleClass, "Vehicle.IsBike").IsBike; } }
        public Ped[] Occupants
        {
            get
            {
                EntitySnapshotV1[] rows = RequireState(EntityFieldsV1.Occupants, "Vehicle.Occupants").Occupants;
                Ped[] result = new Ped[rows.Length];
                for (int i = 0; i < result.Length; i++) result[i] = (Ped)World.Wrap(OriginatingWorld, rows[i]);
                return result;
            }
        }
        public bool HasColorPair(uint primary, uint secondary)
        {
            EntityStateV1 state = RequireState(EntityFieldsV1.Colors, "Vehicle.HasColorPair");
            return state.PrimaryColor == primary && state.SecondaryColor == secondary;
        }

        public uint PrimaryColor { get { return RequireState(EntityFieldsV1.Colors, "Vehicle.PrimaryColor").PrimaryColor; } }
        public uint SecondaryColor { get { return RequireState(EntityFieldsV1.Colors, "Vehicle.SecondaryColor").SecondaryColor; } }
        public float Speed { get { return RequireState(EntityFieldsV1.Speed, "Vehicle.Speed").Speed; } }
    }

    public sealed class Object : Entity
    {
        internal Object(Sentinel.World originatingWorld, Sentinel.EntityRef reference, SpawnSnapshot spawnSnapshot)
            : base(originatingWorld, reference, spawnSnapshot) { }

        public bool IsFragment { get { return RequireState(EntityFieldsV1.IsFragment, "Object.IsFragment").IsFragment; } }
        public NativeCallStatus SetPhysicsActive(bool active)
        {
            return Mutate(new EntityMutationV1 { Kind = EntityMutationKindV1.SetPhysicsActive, Boolean = active });
        }
    }

    /// <summary>Typed view over the existing validated Sentinel spawn request.</summary>
    public sealed class EntitySpawnRequest<TEntity> where TEntity : Entity
    {
        private readonly Sentinel.World _originatingWorld;
        private readonly Sentinel.SpawnRequest _request;
        private readonly SpawnSnapshot _spawnSnapshot;
        private readonly Func<Sentinel.World, Sentinel.EntityRef, SpawnSnapshot, TEntity> _createEntity;
        private readonly object _sync = new object();
        private TEntity _entity;

        internal EntitySpawnRequest(Sentinel.World originatingWorld, Sentinel.SpawnRequest request,
            SpawnSnapshot spawnSnapshot,
            Func<Sentinel.World, Sentinel.EntityRef, SpawnSnapshot, TEntity> createEntity)
        {
            _originatingWorld = originatingWorld;
            _request = request;
            _spawnSnapshot = spawnSnapshot;
            _createEntity = createEntity;
        }

        public Sentinel.ModelKey Model { get { return _request.Model; } }
        public Sentinel.RequestState State { get { return _request.State; } }
        public NativeCallStatus Status { get { return _request.Status; } }
        public bool IsTerminal { get { return _request.IsTerminal; } }
        public bool MayHaveStarted { get { return _request.MayHaveStarted; } }
        public SpawnSnapshot SpawnSnapshot { get { return _spawnSnapshot; } }
        public Sentinel.RequestState Poll() { return _request.Poll(); }
        public Sentinel.RequestState Cancel() { return _request.Cancel(); }

        public bool TryGetEntity(out TEntity entity)
        {
            entity = null;
            Sentinel.EntityRef reference;
            if (!_request.TryGetEntity(out reference)) return false;
            lock (_sync)
            {
                if (_entity == null)
                {
                    _entity = _createEntity(_originatingWorld, reference, _spawnSnapshot);
                }
                entity = _entity;
                return true;
            }
        }
    }
}
