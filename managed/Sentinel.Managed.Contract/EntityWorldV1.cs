using System;
using System.Runtime.Serialization;

namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Ped gender observation. Values outside this set are malformed when a
    /// state advertises the Gender field.
    /// </summary>
    public enum PedGenderV1 : uint
    {
        Unknown = 0,
        Male = 1,
        Female = 2
    }

    /// <summary>
    /// Which fields of an <see cref="EntityStateV1"/> carry a service-supplied
    /// value. An unadvertised field carries no observation, even if the
    /// managed object happens to hold a coincidental default value.
    /// </summary>
    [Flags]
    public enum EntityFieldsV1 : uint
    {
        None = 0,
        Rotation = 1,
        Health = 2,
        MaxHealth = 4,
        Handle = 8,
        Exists = 16,
        IsDead = 32,
        IsInVehicle = 64,
        CurrentVehicle = 128,
        IsPositionFrozen = 256,
        Gender = 512,
        IsHuman = 1024,
        WeaponHash = 2048,
        Armor = 4096,
        IsEngineRunning = 8192,
        VehicleClass = 16384,
        Occupants = 32768,
        Colors = 65536,
        Speed = 131072,
        IsFragment = 262144,
        /// <summary>The complete two-word title handle in HandleLow/HandleHigh.</summary>
        FullHandle = 524288,
        /// <summary>Host spawn transport name for <see cref="FullHandle"/>.</summary>
        NativeHandle = FullHandle
    }

    /// <summary>
    /// The operation requested by an <see cref="EntityMutationV1"/>. Zero is
    /// not a valid operation. The payload fields that apply to each operation
    /// are documented on <see cref="EntityMutationV1"/>.
    /// </summary>
    public enum EntityMutationKindV1 : uint
    {
        SetPosition = 1,
        SetRotation = 2,
        SetHealth = 3,
        SetModel = 4,
        TaskWander = 5,
        TaskStandStill = 6,
        Kill = 7,
        SetEngineRunning = 8,
        SetPhysicsActive = 9
    }

    /// <summary>
    /// Copied entity observation for one host-issued entity. This is a
    /// managed-only serializable record, not a native wire record: it has no
    /// fixed native layout, and no Rust/HostApi type is changed by adding it.
    /// <see cref="Snapshot"/> carries the identity pair, kind, model and
    /// status shared with <see cref="EntitySnapshotV1"/>; the remaining
    /// fields are meaningful only when the matching <see cref="EntityFieldsV1"/>
    /// flag is advertised. Ped-only advertised fields are IsInVehicle,
    /// CurrentVehicle, Gender, IsHuman, WeaponHash and Armor. Vehicle-only
    /// advertised fields are IsEngineRunning, VehicleClass, Occupants and
    /// Colors. The object-only advertised field is IsFragment. Speed is
    /// vehicle-only outside VISE mode. Rotation, Health, MaxHealth, Handle,
    /// Exists, IsDead, IsPositionFrozen and FullHandle apply to every entity
    /// kind when advertised.
    /// </summary>
    [Serializable]
    public sealed class EntityStateV1
    {
        public const uint RecordVersion = 1;

        /// <summary>Record version; must be 1.</summary>
        public uint Version = 1;

        /// <summary>Identity, kind, model, placement and status of the entity.</summary>
        public EntitySnapshotV1 Snapshot;

        /// <summary>Which of the fields below carry an observation.</summary>
        public EntityFieldsV1 Fields;

        /// <summary>Full XYZ rotation in degrees; valid when Fields advertises Rotation.</summary>
        public WorldPositionV1 RotationDegrees;

        public int Health;
        public int MaxHealth;
        public int Handle;
        public bool Exists;
        public bool IsDead;
        public bool IsInVehicle;
        public bool IsPositionFrozen;

        /// <summary>
        /// The ped's current vehicle (at most one vehicle snapshot). Valid
        /// when Fields advertises CurrentVehicle and meaningful for a ped.
        /// </summary>
        public EntitySnapshotV1[] RelatedVehicles = new EntitySnapshotV1[0];

        public PedGenderV1 Gender;
        public bool IsHuman;
        public ulong WeaponHash;
        public int Armor;

        public bool IsEngineRunning;
        public bool IsPlane;
        public bool IsHelicopter;
        public bool IsBike;

        /// <summary>
        /// Ped snapshots occupying a vehicle. Valid when Fields advertises
        /// Occupants and meaningful for a vehicle.
        /// </summary>
        public EntitySnapshotV1[] Occupants = new EntitySnapshotV1[0];

        public uint PrimaryColor;
        public uint SecondaryColor;
        public float Speed;
        public bool IsFragment;

        /// <summary>Observed title handle words, valid when FullHandle is advertised. Neither word is an issuance.</summary>
        [OptionalField] public ulong HandleLow;
        [OptionalField] public ulong HandleHigh;

        /// <summary>Compatibility names for the same two words. An older producer may populate only one pair.</summary>
        [OptionalField] public ulong NativeHandleLow;
        [OptionalField] public ulong NativeHandleHigh;
    }

    /// <summary>
    /// Copied entity query result. This is a managed-only serializable
    /// record, not a native wire record. A successful result carries at most
    /// 4096 snapshots; a failure carries no snapshots.
    /// </summary>
    [Serializable]
    public sealed class EntityQueryV1
    {
        public const uint RecordVersion = 1;
        public const int MaximumEntities = 4096;

        /// <summary>Record version; must be 1.</summary>
        public uint Version = 1;

        public NativeCallStatus Status;

        /// <summary>Copied snapshots; empty on every failure.</summary>
        public EntitySnapshotV1[] Entities = new EntitySnapshotV1[0];

        public EntityQueryV1()
        {
        }

        public EntityQueryV1(NativeCallStatus status, EntitySnapshotV1[] entities)
        {
            Version = RecordVersion;
            Status = status;
            Entities = entities;
        }
    }

    /// <summary>
    /// One synchronous entity mutation request. This is a managed-only
    /// serializable value, not a native wire record; the PluginApi facade
    /// binds it to an <c>EntityRef</c> and normalizes fields that the selected
    /// operation does not use to zero before the service is contacted.
    /// Relevant payload per <see cref="Kind"/>:
    /// SetPosition/SetRotation use <see cref="Vector"/> as finite XYZ degrees
    /// or coordinates, SetHealth uses a nonnegative <see cref="Integer"/>,
    /// SetModel uses a nonzero <see cref="ModelKey"/>, TaskStandStill uses
    /// <see cref="Integer"/> as a duration in milliseconds (nonnegative; the
    /// service owns expiry, there is no managed timer), TaskWander and Kill
    /// carry no payload (in particular TaskWander has no duration), and
    /// SetEngineRunning/SetPhysicsActive use <see cref="Boolean"/>.
    /// The default struct has Version 0 and is invalid; use a constructor or
    /// set Version to 1 explicitly.
    /// </summary>
    [Serializable]
    public struct EntityMutationV1
    {
        public const uint RecordVersion = 1;

        /// <summary>Record version; must be 1.</summary>
        public uint Version;

        public ulong EntityGeneration;
        public ulong EntityIssuance;
        public EntityMutationKindV1 Kind;
        public WorldPositionV1 Vector;
        public int Integer;
        public ulong ModelKey;
        public bool Boolean;

        public EntityMutationV1(ulong entityGeneration, ulong entityIssuance,
            EntityMutationKindV1 kind)
            : this(entityGeneration, entityIssuance, kind,
                new WorldPositionV1(), 0, 0, false)
        {
        }

        public EntityMutationV1(ulong entityGeneration, ulong entityIssuance,
            EntityMutationKindV1 kind, WorldPositionV1 vector, int integer,
            ulong modelKey, bool boolean)
        {
            Version = RecordVersion;
            EntityGeneration = entityGeneration;
            EntityIssuance = entityIssuance;
            Kind = kind;
            Vector = vector;
            Integer = integer;
            ModelKey = modelKey;
            Boolean = boolean;
        }
    }

    /// <summary>
    /// Optional companion implemented beside <see cref="IWorldServiceV1"/> on
    /// the same generation-bound proxy object. The existing
    /// <see cref="IWorldServiceV1"/> signature gains no required method, and
    /// discovering this companion adds no context property, constructor,
    /// BridgeV1/HostApi field or Rust native ABI change. All arguments and
    /// results are managed serializable values passed by value.
    ///
    /// Semantics for implementers and callers:
    /// - GetEntityState returns a copied state whose Snapshot echoes the
    ///   requested identity pair and carries the result status. A non-Ok
    ///   snapshot is an empty failure (no advertised fields, no payload).
    /// - GetEntities treats kind None (0) as "all kinds" and otherwise
    ///   returns only snapshots of the requested kind, at most 4096 rows.
    /// - GetPlayerEntities returns 0..2 snapshots: at most one ped and at
    ///   most one vehicle, with unique identities. An empty Ok result means
    ///   there is no player; it is not an error.
    /// - MutateEntity is synchronous and its returned status is final. Ok
    ///   from a synthetic service means the mutation was confirmed applied;
    ///   it does not prove a live title effect. Fault and TimedOut are
    ///   uncertain (the mutation may have started) and must never be
    ///   retried automatically by the caller or the facade.
    /// Ordinary failures are reported through the returned status/snapshot,
    /// not by throwing; the facade maps a thrown companion call to Fault.
    /// </summary>
    public interface IEntityWorldServiceV1
    {
        EntityStateV1 GetEntityState(ulong entityGeneration, ulong entityIssuance);
        EntityQueryV1 GetEntities(EntityKindV1 kind);
        EntityQueryV1 GetPlayerEntities();
        NativeCallStatus MutateEntity(EntityMutationV1 mutation);
    }

    /// <summary>Optional companion for VISE entity observations and its fixed player-ped test.</summary>
    public interface IViseWorldServiceV1
    {
        /// <summary>Whether the service is using the VISE base-field wire records.</summary>
        bool IsViseMode { get; }

        /// <summary>
        /// Requests one host-owned player-ped heading change and restore using
        /// the issued ped identity. NotReady means the transaction is pending.
        /// An identical call polls its status. Ok means the host verified both
        /// the change and the restored heading. Fault means verification failed
        /// and Unsupported means the host refused the transaction.
        /// </summary>
        NativeCallStatus VerifyPlayerPedHeading(ulong entityGeneration, ulong entityIssuance);
    }
}
