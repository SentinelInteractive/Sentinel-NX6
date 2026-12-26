using Sentinel.Managed.Contract;
using Rage.Native;

namespace Rage
{
    public enum WorldMode
    {
        Synthetic = 0,
        Live = 1
    }

    /// <summary>
    /// World operations over the current Sentinel context. The default world
    /// serves the original facade calls. Explicit live creation and player
    /// lookup require a separate generation-bound service from the host.
    /// </summary>
    public static class World
    {
        public const uint DefaultTimeoutMilliseconds = Sentinel.World.DefaultTimeoutMilliseconds;
        public const uint MaximumTimeoutMilliseconds = Sentinel.World.MaximumTimeoutMilliseconds;
        private static readonly Sentinel.World UnsupportedWorld = new Sentinel.World(null);

        public static Entity[] GetAllEntities()
        {
            Sentinel.World world = CurrentWorld;
            EntitySnapshotV1[] rows = RequireQuery(world.GetEntities(EntityKindV1.None), "World.GetAllEntities");
            Entity[] result = new Entity[rows.Length];
            for (int i = 0; i < rows.Length; i++) result[i] = Wrap(world, rows[i]);
            return result;
        }

        public static Ped[] GetAllPeds()
        {
            Sentinel.World world = CurrentWorld;
            EntitySnapshotV1[] rows = RequireQuery(world.GetEntities(EntityKindV1.Ped), "World.GetAllPeds");
            Ped[] result = new Ped[rows.Length];
            for (int i = 0; i < rows.Length; i++) result[i] = (Ped)Wrap(world, rows[i]);
            return result;
        }

        public static Vehicle[] GetAllVehicles()
        {
            Sentinel.World world = CurrentWorld;
            EntitySnapshotV1[] rows = RequireQuery(world.GetEntities(EntityKindV1.Vehicle), "World.GetAllVehicles");
            Vehicle[] result = new Vehicle[rows.Length];
            for (int i = 0; i < rows.Length; i++) result[i] = (Vehicle)Wrap(world, rows[i]);
            return result;
        }

        public static Object[] GetAllObjects()
        {
            Sentinel.World world = CurrentWorld;
            EntitySnapshotV1[] rows = RequireQuery(world.GetEntities(EntityKindV1.Object), "World.GetAllObjects");
            Object[] result = new Object[rows.Length];
            for (int i = 0; i < rows.Length; i++) result[i] = (Object)Wrap(world, rows[i]);
            return result;
        }

        public static Ped[] GetNearbyNpcs(Sentinel.WorldPosition position, float radius)
        {
            return Nearby<Ped>(position, radius, EntityKindV1.Ped, "World.GetNearbyNpcs");
        }

        public static Vehicle[] GetNearbyVehicles(Sentinel.WorldPosition position, float radius)
        {
            return Nearby<Vehicle>(position, radius, EntityKindV1.Vehicle, "World.GetNearbyVehicles");
        }

        public static Object[] GetNearbyObjects(Sentinel.WorldPosition position, float radius)
        {
            return Nearby<Object>(position, radius, EntityKindV1.Object, "World.GetNearbyObjects");
        }

        private static T[] Nearby<T>(Sentinel.WorldPosition position, float radius, EntityKindV1 kind,
            string operation) where T : Entity
        {
            if (!position.IsFinite || float.IsNaN(radius) || float.IsInfinity(radius) || radius < 0)
                throw new NativeCallException(NativeCallStatus.InvalidArgument, operation, false);
            Sentinel.World world = CurrentWorld;
            EntitySnapshotV1[] rows = RequireQuery(world.GetEntities(kind), operation);
            ulong player = 0, generation = 0;
            if (kind == EntityKindV1.Ped)
            {
                foreach (EntitySnapshotV1 row in RequireQuery(world.GetPlayerEntities(), operation))
                {
                    if (row.Kind != EntityKindV1.Ped) continue;
                    player = row.EntityIssuance;
                    generation = row.EntityGeneration;
                }
            }
            double limit = (double)radius * radius;
            var result = new System.Collections.Generic.List<T>();
            foreach (EntitySnapshotV1 row in rows)
            {
                if (generation == 0) generation = row.EntityGeneration;
                if (row.EntityGeneration != generation)
                    throw new NativeCallException(NativeCallStatus.StaleRequest, operation, false);
                if (row.EntityIssuance == player) continue;
                double x = (double)row.Position.X - position.X;
                double y = (double)row.Position.Y - position.Y;
                double z = (double)row.Position.Z - position.Z;
                if (x*x + y*y + z*z <= limit) result.Add((T)Wrap(world, row));
            }
            return result.ToArray();
        }

        public static Ped GetPedNear(Sentinel.WorldPosition position, float radius)
        {
            return (Ped)FindNear(position, radius, EntityKindV1.Ped, "World.GetPedNear");
        }

        public static Vehicle GetVehicleNear(Sentinel.WorldPosition position, float radius)
        {
            return (Vehicle)FindNear(position, radius, EntityKindV1.Vehicle, "World.GetVehicleNear");
        }

        public static Entity GetEntityNear(Sentinel.WorldPosition position, float radius)
        {
            return FindNear(position, radius, EntityKindV1.None, "World.GetEntityNear");
        }

        public static Ped GetClosestPed(Sentinel.WorldPosition position)
        {
            return (Ped)FindNear(position, double.PositiveInfinity, EntityKindV1.Ped, "World.GetClosestPed", true);
        }

        public static Vehicle GetClosestVehicle(Sentinel.WorldPosition position)
        {
            return (Vehicle)FindNear(position, double.PositiveInfinity, EntityKindV1.Vehicle, "World.GetClosestVehicle", true);
        }

        public static Ped GetPlayerPed() { return (Ped)GetPlayerEntity(EntityKindV1.Ped, "World.GetPlayerPed"); }
        public static Ped GetPlayerPed(WorldMode mode)
        {
            return (Ped)GetPlayerEntity(EntityKindV1.Ped, "World.GetPlayerPed", mode);
        }
        public static Vehicle GetPlayerVehicle() { return (Vehicle)GetPlayerEntity(EntityKindV1.Vehicle, "World.GetPlayerVehicle"); }
        /// <summary>The copied player-ped relationship, or null after a successful absence observation.</summary>
        public static Ped Player { get { return (Ped)GetPlayerEntity(EntityKindV1.Ped, "World.Player"); } }

        private static Entity GetPlayerEntity(EntityKindV1 kind, string operation, WorldMode mode = WorldMode.Synthetic)
        {
            Sentinel.World world;
            NativeCallStatus status = ResolveWorld(mode, out world);
            if (status != NativeCallStatus.Ok) throw new NativeCallException(status, operation, false);
            EntitySnapshotV1[] rows = RequireQuery(world.GetPlayerEntities(), operation);
            for (int i = 0; i < rows.Length; i++) if (rows[i].Kind == kind) return Wrap(world, rows[i]);
            return null;
        }

        private static Entity FindNear(Sentinel.WorldPosition position, double radius, EntityKindV1 kind,
            string operation, bool unbounded = false)
        {
            if (!position.IsFinite || double.IsNaN(radius) || radius < 0
                || (double.IsInfinity(radius) && !unbounded))
                throw new NativeCallException(NativeCallStatus.InvalidArgument, operation, false);
            Sentinel.World world = CurrentWorld;
            EntitySnapshotV1[] rows = RequireQuery(world.GetEntities(kind), operation);
            double closest = radius * radius;
            int index = -1;
            for (int i = 0; i < rows.Length; i++)
            {
                double dx = (double)rows[i].Position.X - position.X;
                double dy = (double)rows[i].Position.Y - position.Y;
                double dz = (double)rows[i].Position.Z - position.Z;
                double distance = dx * dx + dy * dy + dz * dz;
                if (distance <= closest && (index < 0 || distance < closest)) { index = i; closest = distance; }
            }
            return index < 0 ? null : Wrap(world, rows[index]);
        }

        private static EntitySnapshotV1[] RequireQuery(EntityQueryV1 query, string operation)
        {
            if (query.Status != NativeCallStatus.Ok) throw new NativeCallException(query.Status, operation, false);
            return query.Entities;
        }

        internal static Entity Wrap(Sentinel.World world, EntitySnapshotV1 snapshot)
        {
            Sentinel.EntityRef reference = world.FromSnapshot(snapshot);
            switch (snapshot.Kind)
            {
                case EntityKindV1.Ped: return new Ped(world, reference, null);
                case EntityKindV1.Vehicle: return new Vehicle(world, reference, null);
                case EntityKindV1.Object: return new Object(world, reference, null);
                default: throw new NativeCallException(NativeCallStatus.BadState, "World.EntityKind", false);
            }
        }

        public static Sentinel.ModelRequest RequestModel(WorldMode mode, Sentinel.ModelKey model,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            if (!model.IsValid || timeoutMilliseconds == 0 || timeoutMilliseconds > MaximumTimeoutMilliseconds)
                return UnsupportedWorld.RequestModel(model, timeoutMilliseconds);
            Sentinel.World world;
            NativeCallStatus status = ResolveWorld(mode, out world);
            return status == NativeCallStatus.Ok ? world.RequestModel(model, timeoutMilliseconds)
                : new Sentinel.ModelRequest(null, model, Sentinel.World.Failure(model, status));
        }

        public static Sentinel.ModelReadiness GetModelReadiness(WorldMode mode, Sentinel.ModelKey model)
        {
            if (!model.IsValid) return UnsupportedWorld.GetModelReadiness(model);
            Sentinel.World world;
            NativeCallStatus status = ResolveWorld(mode, out world);
            return status == NativeCallStatus.Ok ? world.GetModelReadiness(model)
                : new Sentinel.ModelReadiness(model, false, status);
        }

        public static Sentinel.ModelRequest RequestModel(Sentinel.ModelKey model,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            return CurrentWorld.RequestModel(model, timeoutMilliseconds);
        }

        public static Sentinel.ModelReadiness GetModelReadiness(Sentinel.ModelKey model)
        {
            return CurrentWorld.GetModelReadiness(model);
        }

        public static EntitySpawnRequest<Ped> SpawnPed(Sentinel.ModelKey model,
            Sentinel.WorldPosition position, float headingDegrees,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            return CreatePed(WorldMode.Synthetic, model, position, headingDegrees, timeoutMilliseconds);
        }

        /// <summary>Submits an asynchronous request to the selected world.</summary>
        public static EntitySpawnRequest<Ped> CreatePed(WorldMode mode, Sentinel.ModelKey model,
            Sentinel.WorldPosition position, float headingDegrees,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            Sentinel.World world;
            NativeCallStatus status = ResolveSpawnWorld(mode, model, position, headingDegrees, timeoutMilliseconds, out world);
            Sentinel.SpawnRequest request = status == NativeCallStatus.Ok
                ? world.SpawnPed(model, position, headingDegrees, timeoutMilliseconds)
                : new Sentinel.SpawnRequest(null, model, Sentinel.World.Failure(model, status));
            return new EntitySpawnRequest<Ped>(world, request,
                new SpawnSnapshot(model, position, headingDegrees),
                delegate(Sentinel.World owner, Sentinel.EntityRef reference, SpawnSnapshot snapshot)
                {
                    return new Ped(owner, reference, snapshot);
                });
        }

        public static EntitySpawnRequest<Vehicle> SpawnVehicle(Sentinel.ModelKey model,
            Sentinel.WorldPosition position, float headingDegrees,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            return CreateVehicle(WorldMode.Synthetic, model, position, headingDegrees, timeoutMilliseconds);
        }

        /// <summary>Submits an asynchronous request to the selected world.</summary>
        public static EntitySpawnRequest<Vehicle> CreateVehicle(WorldMode mode, Sentinel.ModelKey model,
            Sentinel.WorldPosition position, float headingDegrees,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            Sentinel.World world;
            NativeCallStatus status = ResolveSpawnWorld(mode, model, position, headingDegrees, timeoutMilliseconds, out world);
            Sentinel.SpawnRequest request = status == NativeCallStatus.Ok
                ? world.SpawnVehicle(model, position, headingDegrees, timeoutMilliseconds)
                : new Sentinel.SpawnRequest(null, model, Sentinel.World.Failure(model, status));
            return new EntitySpawnRequest<Vehicle>(world, request,
                new SpawnSnapshot(model, position, headingDegrees),
                delegate(Sentinel.World owner, Sentinel.EntityRef reference, SpawnSnapshot snapshot)
                {
                    return new Vehicle(owner, reference, snapshot);
                });
        }

        /// <summary>Submits the same asynchronous synthetic request as SpawnPed.</summary>
        public static EntitySpawnRequest<Ped> CreatePed(Sentinel.ModelKey model,
            Sentinel.WorldPosition position, float headingDegrees,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            return SpawnPed(model, position, headingDegrees, timeoutMilliseconds);
        }

        /// <summary>Submits the same asynchronous synthetic request as SpawnVehicle.</summary>
        public static EntitySpawnRequest<Vehicle> CreateVehicle(Sentinel.ModelKey model,
            Sentinel.WorldPosition position, float headingDegrees,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            return SpawnVehicle(model, position, headingDegrees, timeoutMilliseconds);
        }

        /// <summary>Uses the originating world's validated deletion lifecycle.</summary>
        public static NativeCallStatus Delete(Entity entity,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            return DeleteEntity(entity, timeoutMilliseconds);
        }

        public static NativeCallStatus DeleteEntity(Entity entity,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            if (entity == null || timeoutMilliseconds == 0 || timeoutMilliseconds > MaximumTimeoutMilliseconds)
            {
                return NativeCallStatus.InvalidArgument;
            }
            NativeCallStatus status = CheckEntityOwner(entity);
            if (status != NativeCallStatus.Ok) return status;
            return entity.OriginatingWorld.DeleteEntity(entity.Reference, timeoutMilliseconds);
        }

        public static EntitySnapshotV1 GetEntity(Entity entity)
        {
            NativeCallStatus status = CheckEntityOwner(entity);
            if (status != NativeCallStatus.Ok) return SnapshotFailure(status);
            EntitySnapshotV1 snapshot = entity.OriginatingWorld.GetEntity(entity.Reference);
            if (snapshot.Status == NativeCallStatus.Ok && !MatchesKind(entity, snapshot.Kind))
            {
                return new EntitySnapshotV1(snapshot.EntityGeneration, snapshot.EntityIssuance,
                    NativeCallStatus.BadState);
            }
            return snapshot;
        }

        public static bool TryGetEntitySnapshot(Entity entity, out EntitySnapshotV1 snapshot)
        {
            snapshot = GetEntity(entity);
            return snapshot.Status == NativeCallStatus.Ok;
        }

        private static bool MatchesKind(Entity entity, EntityKindV1 kind)
        {
            return (entity is Ped && kind == EntityKindV1.Ped)
                || (entity is Vehicle && kind == EntityKindV1.Vehicle)
                || (entity is Object && kind == EntityKindV1.Object);
        }

        /// <summary>Reads one validated copy of the entity's base snapshot and advertised fields.</summary>
        public static EntityStateV1 GetEntityState(Entity entity)
        {
            NativeCallStatus failure = CheckEntityOwner(entity);
            if (failure != NativeCallStatus.Ok) return new EntityStateV1 { Snapshot = SnapshotFailure(failure) };
            EntityStateV1 state = entity.OriginatingWorld.GetEntityState(entity.Reference);
            if (state.Snapshot.Status == NativeCallStatus.Ok && !MatchesKind(entity, state.Snapshot.Kind))
                return new EntityStateV1 { Snapshot = SnapshotFailure(NativeCallStatus.BadState) };
            return state;
        }

        internal static NativeCallStatus Mutate(Entity entity, EntityMutationV1 mutation)
        {
            NativeCallStatus status = CheckEntityOwner(entity);
            if (status != NativeCallStatus.Ok) return status;
            ulong generation;
            ulong issuance;
            if (!entity.Reference.TryGetIdentity(out generation, out issuance)) return NativeCallStatus.InvalidArgument;
            mutation.EntityGeneration = generation;
            mutation.EntityIssuance = issuance;
            return entity.OriginatingWorld.MutateEntity(entity.Reference, mutation);
        }

        private static NativeCallStatus CheckEntityOwner(Entity entity)
        {
            if (entity == null) return NativeCallStatus.InvalidArgument;
            Sentinel.PluginContext context = CurrentContext;
            if (context == null) return NativeCallStatus.Unsupported;
            return context.World.Owns(entity.OriginatingWorld) ? NativeCallStatus.Ok : NativeCallStatus.StaleRequest;
        }

        private static NativeCallStatus ResolveSpawnWorld(WorldMode mode, Sentinel.ModelKey model,
            Sentinel.WorldPosition position, float headingDegrees, uint timeoutMilliseconds, out Sentinel.World world)
        {
            if (!Sentinel.World.IsValidSpawn(model, position, headingDegrees, timeoutMilliseconds))
            {
                world = null;
                return NativeCallStatus.InvalidArgument;
            }
            return ResolveWorld(mode, out world);
        }

        private static NativeCallStatus ResolveWorld(WorldMode mode, out Sentinel.World world)
        {
            world = null;
            if (mode != WorldMode.Synthetic && mode != WorldMode.Live) return NativeCallStatus.InvalidArgument;
            Sentinel.PluginContext context = CurrentContext;
            if (context == null) return NativeCallStatus.Unsupported;
            if (mode == WorldMode.Live) return context.World.GetLiveWorld(out world);
            world = context.World;
            return NativeCallStatus.Ok;
        }

        private static EntitySnapshotV1 SnapshotFailure(NativeCallStatus status)
        {
            return new EntitySnapshotV1(0, 0, status);
        }

        private static Sentinel.World CurrentWorld
        {
            get
            {
                Sentinel.PluginContext context = CurrentContext;
                return context == null ? UnsupportedWorld : context.World;
            }
        }

        private static Sentinel.PluginContext CurrentContext
        {
            get
            {
                try { return LocalCompatibility.RequireContext(); }
                catch (Native.NativeCallException ex)
                {
                    if (ex.Status == NativeCallStatus.Unsupported) return null;
                    throw;
                }
            }
        }
    }
}
