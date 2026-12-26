using System;
using System.Runtime.InteropServices;

namespace Sentinel.Managed.Bootstrap
{
    // Managed mirrors of the Rust HostApiV4 world records
    // (crates/sentinel-plugin-abi/src/world.rs). VISE queries, entity rows
    // and the heading transaction use version 2 with the same layouts.
    // Each record has explicit layout and no pointers, so a struct copy
    // is a complete wire copy:
    //   WorldOwnerNative    24 bytes: Size @0, Version @4, Id @8, Generation @16
    //   WorldEntityRefNative 32 bytes: Size @0, Version @4, Id @8,
    //     Generation @16, Issuance @24
    //   WorldEntityNative  184 bytes: Size @0, Version @4, Id @8,
    //     Generation @16, Issuance @24, Kind (u32) @32, Status (i32) @36,
    //     ModelHash @40, Position @48, Rotation @60, Heading @72,
    //     Health @76, MaxHealth @80, IsDead @84, InVehicle @88, Frozen @92,
    //     VehicleId @96, VehicleGeneration @104, VehicleIssuance @112,
    //     PedGender @120, PedIsHuman @124, PedWeaponHash @128, PedArmor @136,
    //     VehicleEngineRunning @140, VehicleIsPlane @144,
    //     VehicleIsHelicopter @148, VehicleIsBike @152, VehicleOccupants @156,
    //     VehiclePrimaryColor @160, VehicleSecondaryColor @164,
    //     VehicleSpeed @168, ObjectIsFragment @172,
    //     ObjectPhysicsActive @176, Reserved @180
    //   WorldQueryNative   24 bytes: Size @0, Version @4, Kind @8,
    //     Offset @12, Capacity @16, Reserved @20
    //   WorldMutationNative 64 bytes: Size @0, Version @4, Entity @8,
    //     Operation @40, Reserved @44, Value0..3 @48
    // Boolean-shaped wire fields stay raw uint so non-0/1 values can be
    // rejected by the caller without this adapter interpreting them.
    [StructLayout(LayoutKind.Explicit, Pack = 8)]
    internal struct WorldOwnerNative
    {
        internal const uint ByteSize = 24;
        internal const uint RecordVersion = 1;

        [FieldOffset(0)] public uint Size;
        [FieldOffset(4)] public uint Version;
        [FieldOffset(8)] public ulong Id;
        [FieldOffset(16)] public ulong Generation;

        internal static WorldOwnerNative Initialized()
        {
            WorldOwnerNative owner = new WorldOwnerNative();
            owner.Size = ByteSize;
            owner.Version = RecordVersion;
            owner.Id = 0;
            owner.Generation = 0;
            return owner;
        }
    }

    [StructLayout(LayoutKind.Explicit, Pack = 8)]
    internal struct WorldEntityRefNative
    {
        internal const uint ByteSize = 32;
        internal const uint RecordVersion = 1;

        [FieldOffset(0)] public uint Size;
        [FieldOffset(4)] public uint Version;
        [FieldOffset(8)] public ulong Id;
        [FieldOffset(16)] public ulong Generation;
        [FieldOffset(24)] public ulong Issuance;

        internal static WorldEntityRefNative Initialized()
        {
            WorldEntityRefNative reference = new WorldEntityRefNative();
            reference.Size = ByteSize;
            reference.Version = RecordVersion;
            reference.Id = 0;
            reference.Generation = 0;
            reference.Issuance = 0;
            return reference;
        }

        internal static WorldEntityRefNative Create(ulong id, ulong generation, ulong issuance)
        {
            WorldEntityRefNative reference = Initialized();
            reference.Id = id;
            reference.Generation = generation;
            reference.Issuance = issuance;
            return reference;
        }
    }

    [StructLayout(LayoutKind.Explicit, Pack = 8)]
    internal struct WorldEntityNative
    {
        internal const uint ByteSize = 184;
        internal const uint RecordVersion = 1;
        internal const uint ViseRecordVersion = 2;
        internal const uint ViseBaseFields = 1;

        [FieldOffset(0)] public uint Size;
        [FieldOffset(4)] public uint Version;
        [FieldOffset(8)] public ulong Id;
        [FieldOffset(16)] public ulong Generation;
        [FieldOffset(24)] public ulong Issuance;
        [FieldOffset(32)] public uint Kind;
        [FieldOffset(36)] public int Status;
        [FieldOffset(40)] public ulong ModelHash;
        [FieldOffset(48)] public float PositionX;
        [FieldOffset(52)] public float PositionY;
        [FieldOffset(56)] public float PositionZ;
        [FieldOffset(60)] public float RotationX;
        [FieldOffset(64)] public float RotationY;
        [FieldOffset(68)] public float RotationZ;
        [FieldOffset(72)] public float Heading;
        [FieldOffset(76)] public float Health;
        [FieldOffset(80)] public float MaxHealth;
        [FieldOffset(84)] public uint IsDead;
        [FieldOffset(88)] public uint InVehicle;
        [FieldOffset(92)] public uint Frozen;
        [FieldOffset(96)] public ulong VehicleId;
        [FieldOffset(104)] public ulong VehicleGeneration;
        [FieldOffset(112)] public ulong VehicleIssuance;
        [FieldOffset(120)] public uint PedGender;
        [FieldOffset(124)] public uint PedIsHuman;
        [FieldOffset(128)] public ulong PedWeaponHash;
        [FieldOffset(136)] public float PedArmor;
        [FieldOffset(140)] public uint VehicleEngineRunning;
        [FieldOffset(144)] public uint VehicleIsPlane;
        [FieldOffset(148)] public uint VehicleIsHelicopter;
        [FieldOffset(152)] public uint VehicleIsBike;
        [FieldOffset(156)] public uint VehicleOccupants;
        [FieldOffset(160)] public uint VehiclePrimaryColor;
        [FieldOffset(164)] public uint VehicleSecondaryColor;
        [FieldOffset(168)] public float VehicleSpeed;
        [FieldOffset(172)] public uint ObjectIsFragment;
        [FieldOffset(176)] public uint ObjectPhysicsActive;
        [FieldOffset(180)] public uint Reserved;

        internal static WorldEntityNative Initialized(uint version = RecordVersion)
        {
            WorldEntityNative entity = new WorldEntityNative();
            entity.Size = ByteSize;
            entity.Version = version;
            entity.Id = 0;
            entity.Generation = 0;
            entity.Issuance = 0;
            entity.Kind = 0;
            entity.Status = 0;
            entity.ModelHash = 0;
            entity.PositionX = 0;
            entity.PositionY = 0;
            entity.PositionZ = 0;
            entity.RotationX = 0;
            entity.RotationY = 0;
            entity.RotationZ = 0;
            entity.Heading = 0;
            entity.Health = 0;
            entity.MaxHealth = 0;
            entity.IsDead = 0;
            entity.InVehicle = 0;
            entity.Frozen = 0;
            entity.VehicleId = 0;
            entity.VehicleGeneration = 0;
            entity.VehicleIssuance = 0;
            entity.PedGender = 0;
            entity.PedIsHuman = 0;
            entity.PedWeaponHash = 0;
            entity.PedArmor = 0;
            entity.VehicleEngineRunning = 0;
            entity.VehicleIsPlane = 0;
            entity.VehicleIsHelicopter = 0;
            entity.VehicleIsBike = 0;
            entity.VehicleOccupants = 0;
            entity.VehiclePrimaryColor = 0;
            entity.VehicleSecondaryColor = 0;
            entity.VehicleSpeed = 0;
            entity.ObjectIsFragment = 0;
            entity.ObjectPhysicsActive = 0;
            entity.Reserved = 0;
            return entity;
        }
    }

    [StructLayout(LayoutKind.Explicit, Pack = 8)]
    internal struct WorldQueryNative
    {
        internal const uint ByteSize = 24;
        internal const uint RecordVersion = 1;
        internal const uint ViseRecordVersion = 2;

        [FieldOffset(0)] public uint Size;
        [FieldOffset(4)] public uint Version;
        [FieldOffset(8)] public uint Kind;
        [FieldOffset(12)] public uint Offset;
        [FieldOffset(16)] public uint Capacity;
        [FieldOffset(20)] public uint Reserved;

        internal static WorldQueryNative Initialized(uint kind, uint offset, uint capacity)
        {
            WorldQueryNative query = new WorldQueryNative();
            query.Size = ByteSize;
            query.Version = RecordVersion;
            query.Kind = kind;
            query.Offset = offset;
            query.Capacity = capacity;
            query.Reserved = 0;
            return query;
        }
    }

    [StructLayout(LayoutKind.Explicit, Pack = 8)]
    internal struct WorldMutationNative
    {
        internal const uint ByteSize = 64;
        internal const uint RecordVersion = 1;
        internal const uint ViseRecordVersion = 2;

        [FieldOffset(0)] public uint Size;
        [FieldOffset(4)] public uint Version;
        [FieldOffset(8)] public WorldEntityRefNative Entity;
        [FieldOffset(40)] public uint Operation;
        [FieldOffset(44)] public uint Reserved;
        [FieldOffset(48)] public uint Value0;
        [FieldOffset(52)] public uint Value1;
        [FieldOffset(56)] public uint Value2;
        [FieldOffset(60)] public uint Value3;

        internal static WorldMutationNative Initialized(WorldEntityRefNative entity, uint operation)
        {
            WorldMutationNative mutation = new WorldMutationNative();
            mutation.Size = ByteSize;
            mutation.Version = RecordVersion;
            mutation.Entity = entity;
            mutation.Operation = operation;
            mutation.Reserved = 0;
            mutation.Value0 = 0;
            mutation.Value1 = 0;
            mutation.Value2 = 0;
            mutation.Value3 = 0;
            return mutation;
        }
    }

    // Exact B ABI from crates/sentinel-plugin-abi/src/world.rs:
    // extern "system" function pointers returning i32. On Windows x64
    // "system" is Winapi/StdCall here, matching the existing delegate
    // conventions in this assembly (HostNativeCallbacks,
    // HostConsoleCallbacks). The entities buffer travels as a raw
    // IntPtr to an exclusively owned allocation that never escapes
    // this class: the managed array is copied in and out inside
    // Entities below.
    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    internal delegate int WorldOpenV1Delegate(IntPtr context, ref WorldOwnerNative owner);

    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    internal delegate int WorldCloseV1Delegate(IntPtr context, ref WorldOwnerNative owner);

    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    internal delegate int WorldSnapshotV1Delegate(IntPtr context, ref WorldOwnerNative owner,
        ref WorldEntityRefNative entity, ref WorldEntityNative output);

    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    internal delegate int WorldEntitiesV1Delegate(IntPtr context, ref WorldOwnerNative owner,
        ref WorldQueryNative query, IntPtr buffer, uint bufferBytes,
        ref uint outTotal, ref uint outWritten);

    [UnmanagedFunctionPointer(CallingConvention.Winapi)]
    internal delegate int WorldMutateV1Delegate(IntPtr context, ref WorldOwnerNative owner,
        ref WorldMutationNative mutation);

    // Prefix-gated capture of the HostApiV4 world tail (offsets
    // 208..264) and the low-level forwarding adapter.
    //
    // This mirrors HostNativeCallbacks/HostConsoleCallbacks: capture
    // is gated on the advertised prefix before any world-tail byte
    // is read, the five managed delegates are rooted for this
    // instance's lifetime, and a host thunk created from a different
    // delegate type with the same signature remains callable via
    // DynamicInvoke. The native and console tails are neither
    // required nor read here: the world service is captured
    // independently of them.
    //
    // Lifetime assumptions are deliberately narrow. The caller must
    // supply a non-null hostApi whose storage is valid and readable
    // for the supplied advertisedPrefix, whose tail fields do not
    // change during capture, and whose context and callback pointers
    // stay valid for as long as an instance is used. Successful
    // capture roots the managed delegates in the fields below; it
    // claims nothing about how long the host storage itself lives,
    // and a bad pointer/access violation from invalid host storage
    // is not an ordinary catchable exception.
    //
    // The forwards perform no status, record-payload, or identity
    // interpretation beyond initializing the requested output headers (and, for
    // Entities, zeroing total/written and bounding the buffer to
    // the 65536 call-byte limit). Raw i32 statuses are returned
    // verbatim for the caller to validate and map. Exceptions from
    // Open/Close/Snapshot/Entities/Mutate are intentionally NOT
    // caught here. TryCapture is the exception: it contains every
    // ordinary exception and returns false instead.
    internal sealed class HostWorldCallbacks
    {
        internal const uint RequiredPrefixSize = 264;
        internal const uint WorldExtensionVersion = 1;
        internal const uint MaximumEntities = 4096;
        internal const uint MaximumCallBytes = 65536;
        // floor(65536 / 184): the most whole entity records that fit
        // in one call's buffer.
        internal const uint QueryPageCapacity = 356;

        private const int WorldVersionOffset = 208;
        private const int WorldSizeOffset = 212;
        private const int WorldContextOffset = 216;
        private const int OpenOffset = 224;
        private const int SnapshotOffset = 232;
        private const int EntitiesOffset = 240;
        private const int MutateOffset = 248;
        private const int CloseOffset = 256;

        private readonly IntPtr _worldContext;
        private readonly IntPtr _openFunctionPointer;
        private readonly IntPtr _snapshotFunctionPointer;
        private readonly IntPtr _entitiesFunctionPointer;
        private readonly IntPtr _mutateFunctionPointer;
        private readonly IntPtr _closeFunctionPointer;
        // Base Delegate type for the reason documented on
        // HostNativeCallbacks: a host thunk created from a different
        // delegate type with the same signature still must be
        // rootable and callable (via DynamicInvoke) rather than
        // discarded. These fields are the delegate roots.
        private readonly Delegate _openRoot;
        private readonly Delegate _snapshotRoot;
        private readonly Delegate _entitiesRoot;
        private readonly Delegate _mutateRoot;
        private readonly Delegate _closeRoot;

        private HostWorldCallbacks(IntPtr worldContext, IntPtr openFunctionPointer,
            IntPtr snapshotFunctionPointer, IntPtr entitiesFunctionPointer,
            IntPtr mutateFunctionPointer, IntPtr closeFunctionPointer,
            Delegate openRoot, Delegate snapshotRoot, Delegate entitiesRoot,
            Delegate mutateRoot, Delegate closeRoot)
        {
            _worldContext = worldContext;
            _openFunctionPointer = openFunctionPointer;
            _snapshotFunctionPointer = snapshotFunctionPointer;
            _entitiesFunctionPointer = entitiesFunctionPointer;
            _mutateFunctionPointer = mutateFunctionPointer;
            _closeFunctionPointer = closeFunctionPointer;
            _openRoot = openRoot;
            _snapshotRoot = snapshotRoot;
            _entitiesRoot = entitiesRoot;
            _mutateRoot = mutateRoot;
            _closeRoot = closeRoot;
        }

        // Captures the world tail only when the caller-supplied
        // advertised prefix proves at least 264 readable bytes. The
        // gate runs before any read of host storage tail bytes (and
        // the managed layout check reads nothing from the host at
        // all), so a 128-byte HostApiV1, 168-byte HostApiV2, or
        // 208-byte HostApiV3 host is rejected without touching
        // offsets 208..264. Version must be exactly 1 and size at
        // least 264 (a larger advertised table stays acceptable,
        // matching read_host_api_v4). The context must be nonzero
        // and all five callbacks must be present. On any failure
        // this returns false with callbacks null and no exception
        // escaping.
        internal static bool TryCapture(IntPtr hostApi, uint advertisedPrefix, out HostWorldCallbacks callbacks)
        {
            callbacks = null;
            try
            {
                if (advertisedPrefix < RequiredPrefixSize)
                {
                    return false;
                }
                if (hostApi == IntPtr.Zero)
                {
                    return false;
                }
                if (!ValidateManagedLayouts())
                {
                    return false;
                }
                uint worldVersion = unchecked((uint)Marshal.ReadInt32(hostApi, WorldVersionOffset));
                if (worldVersion != WorldExtensionVersion)
                {
                    return false;
                }
                uint worldSize = unchecked((uint)Marshal.ReadInt32(hostApi, WorldSizeOffset));
                if (worldSize < RequiredPrefixSize)
                {
                    return false;
                }
                IntPtr worldContext = Marshal.ReadIntPtr(hostApi, WorldContextOffset);
                if (worldContext == IntPtr.Zero)
                {
                    return false;
                }
                IntPtr openFunctionPointer = Marshal.ReadIntPtr(hostApi, OpenOffset);
                if (openFunctionPointer == IntPtr.Zero)
                {
                    return false;
                }
                IntPtr snapshotFunctionPointer = Marshal.ReadIntPtr(hostApi, SnapshotOffset);
                if (snapshotFunctionPointer == IntPtr.Zero)
                {
                    return false;
                }
                IntPtr entitiesFunctionPointer = Marshal.ReadIntPtr(hostApi, EntitiesOffset);
                if (entitiesFunctionPointer == IntPtr.Zero)
                {
                    return false;
                }
                IntPtr mutateFunctionPointer = Marshal.ReadIntPtr(hostApi, MutateOffset);
                if (mutateFunctionPointer == IntPtr.Zero)
                {
                    return false;
                }
                IntPtr closeFunctionPointer = Marshal.ReadIntPtr(hostApi, CloseOffset);
                if (closeFunctionPointer == IntPtr.Zero)
                {
                    return false;
                }
                Delegate openRoot = Marshal.GetDelegateForFunctionPointer(
                    openFunctionPointer, typeof(WorldOpenV1Delegate));
                Delegate snapshotRoot = Marshal.GetDelegateForFunctionPointer(
                    snapshotFunctionPointer, typeof(WorldSnapshotV1Delegate));
                Delegate entitiesRoot = Marshal.GetDelegateForFunctionPointer(
                    entitiesFunctionPointer, typeof(WorldEntitiesV1Delegate));
                Delegate mutateRoot = Marshal.GetDelegateForFunctionPointer(
                    mutateFunctionPointer, typeof(WorldMutateV1Delegate));
                Delegate closeRoot = Marshal.GetDelegateForFunctionPointer(
                    closeFunctionPointer, typeof(WorldCloseV1Delegate));
                if (openRoot == null || snapshotRoot == null || entitiesRoot == null
                    || mutateRoot == null || closeRoot == null)
                {
                    return false;
                }
                callbacks = new HostWorldCallbacks(worldContext, openFunctionPointer,
                    snapshotFunctionPointer, entitiesFunctionPointer, mutateFunctionPointer,
                    closeFunctionPointer, openRoot, snapshotRoot, entitiesRoot, mutateRoot,
                    closeRoot);
                return true;
            }
            catch (Exception)
            {
                callbacks = null;
                return false;
            }
        }

        // Forwards Open by reference. The owner output buffer is
        // initialized (size 24, version 1, zero IDs) before the host
        // is invoked; whatever the host writes is returned verbatim
        // for the caller to validate. Exceptions propagate.
        internal int Open(out WorldOwnerNative owner)
        {
            owner = WorldOwnerNative.Initialized();
            WorldOpenV1Delegate typed = _openRoot as WorldOpenV1Delegate;
            if (typed != null)
            {
                return typed(_worldContext, ref owner);
            }
            object[] args = new object[] { _worldContext, owner };
            object result = _openRoot.DynamicInvoke(args);
            owner = (WorldOwnerNative)args[1];
            return (int)result;
        }

        // Forwards Close by reference with a copy of the caller's
        // owner record. Exceptions propagate.
        internal int Close(WorldOwnerNative owner)
        {
            WorldOwnerNative ownerCopy = owner;
            WorldCloseV1Delegate typed = _closeRoot as WorldCloseV1Delegate;
            if (typed != null)
            {
                return typed(_worldContext, ref ownerCopy);
            }
            object[] args = new object[] { _worldContext, ownerCopy };
            object result = _closeRoot.DynamicInvoke(args);
            return (int)result;
        }

        // Snapshot selects the wire version through the output header.
        // The owner and reference keep their V1 headers.
        internal int Snapshot(WorldOwnerNative owner, WorldEntityRefNative entity,
            out WorldEntityNative output, uint outputVersion = WorldEntityNative.RecordVersion)
        {
            WorldOwnerNative ownerCopy = owner;
            WorldEntityRefNative entityCopy = entity;
            output = WorldEntityNative.Initialized(outputVersion);
            WorldSnapshotV1Delegate typed = _snapshotRoot as WorldSnapshotV1Delegate;
            if (typed != null)
            {
                return typed(_worldContext, ref ownerCopy, ref entityCopy, ref output);
            }
            object[] args = new object[] { _worldContext, ownerCopy, entityCopy, output };
            object result = _snapshotRoot.DynamicInvoke(args);
            output = (WorldEntityNative)args[3];
            return (int)result;
        }

        // Forwards one Entities page. Buffers larger than the
        // 65536 call-byte limit (more than 356 whole records) are
        // refused locally with Bounds and never reach the host; a
        // null buffer is InvalidArgument. An empty buffer forwards
        // a zero buffer pointer with zero bytes, exactly like a
        // zero-capacity query. Otherwise the native buffer is an
        // exclusively owned allocation initialized with a valid
        // entity header in every slot, total/written start at zero,
        // and on an Ok status up to written records are copied back
        // into the caller's array (never more than the array holds;
        // an over-claimed written count is left for the caller to
        // reject from the returned out value). The native pointer
        // itself never escapes this method. Exceptions propagate.
        internal int Entities(WorldOwnerNative owner, WorldQueryNative query,
            WorldEntityNative[] buffer, out uint total, out uint written)
        {
            total = 0;
            written = 0;
            if (buffer == null)
            {
                return (int)Sentinel.Managed.Contract.NativeCallStatus.InvalidArgument;
            }
            if (buffer.Length > QueryPageCapacity)
            {
                return (int)Sentinel.Managed.Contract.NativeCallStatus.Bounds;
            }
            // The backing allocation is always the full
            // 65536-byte call buffer when the caller supplies any
            // slots, so buffer_bytes is exact for the allocation
            // the host may write into (at most the 356 whole
            // records a query capacity can name).
            uint bufferBytes = buffer.Length == 0 ? 0 : MaximumCallBytes;
            WorldOwnerNative ownerCopy = owner;
            WorldQueryNative queryCopy = query;
            IntPtr bufferPtr = IntPtr.Zero;
            try
            {
                if (buffer.Length > 0)
                {
                    bufferPtr = Marshal.AllocHGlobal((int)bufferBytes);
                    WorldEntityNative initialized = WorldEntityNative.Initialized(queryCopy.Version);
                    for (int i = 0; i < buffer.Length; i++)
                    {
                        Marshal.StructureToPtr(initialized,
                            IntPtr.Add(bufferPtr, i * (int)WorldEntityNative.ByteSize), false);
                    }
                }
                int status;
                WorldEntitiesV1Delegate typed = _entitiesRoot as WorldEntitiesV1Delegate;
                if (typed != null)
                {
                    status = typed(_worldContext, ref ownerCopy, ref queryCopy, bufferPtr,
                        bufferBytes, ref total, ref written);
                }
                else
                {
                    object[] args = new object[] { _worldContext, ownerCopy, queryCopy,
                        bufferPtr, bufferBytes, total, written };
                    object result = _entitiesRoot.DynamicInvoke(args);
                    queryCopy = (WorldQueryNative)args[2];
                    total = (uint)args[5];
                    written = (uint)args[6];
                    status = (int)result;
                }
                if (status == (int)Sentinel.Managed.Contract.NativeCallStatus.Ok
                    && written > 0 && bufferPtr != IntPtr.Zero)
                {
                    uint toCopy = written < (uint)buffer.Length ? written : (uint)buffer.Length;
                    for (uint i = 0; i < toCopy; i++)
                    {
                        IntPtr slot = IntPtr.Add(bufferPtr,
                            (int)(i * WorldEntityNative.ByteSize));
                        buffer[i] = (WorldEntityNative)Marshal.PtrToStructure(slot,
                            typeof(WorldEntityNative));
                    }
                }
                return status;
            }
            finally
            {
                if (bufferPtr != IntPtr.Zero)
                {
                    Marshal.FreeHGlobal(bufferPtr);
                }
            }
        }

        // Forwards Mutate by reference. Exceptions propagate.
        internal int Mutate(WorldOwnerNative owner, WorldMutationNative mutation)
        {
            WorldOwnerNative ownerCopy = owner;
            WorldMutationNative mutationCopy = mutation;
            WorldMutateV1Delegate typed = _mutateRoot as WorldMutateV1Delegate;
            if (typed != null)
            {
                return typed(_worldContext, ref ownerCopy, ref mutationCopy);
            }
            object[] args = new object[] { _worldContext, ownerCopy, mutationCopy };
            object result = _mutateRoot.DynamicInvoke(args);
            return (int)result;
        }

        // Managed layouts must match the Rust records exactly on
        // this x64/net48 target before any tail byte is read.
        private static bool ValidateManagedLayouts()
        {
            return Marshal.SizeOf(typeof(WorldOwnerNative)) == 24
                && OffsetOf(typeof(WorldOwnerNative), "Size") == 0
                && OffsetOf(typeof(WorldOwnerNative), "Version") == 4
                && OffsetOf(typeof(WorldOwnerNative), "Id") == 8
                && OffsetOf(typeof(WorldOwnerNative), "Generation") == 16
                && Marshal.SizeOf(typeof(WorldEntityRefNative)) == 32
                && OffsetOf(typeof(WorldEntityRefNative), "Size") == 0
                && OffsetOf(typeof(WorldEntityRefNative), "Version") == 4
                && OffsetOf(typeof(WorldEntityRefNative), "Id") == 8
                && OffsetOf(typeof(WorldEntityRefNative), "Generation") == 16
                && OffsetOf(typeof(WorldEntityRefNative), "Issuance") == 24
                && Marshal.SizeOf(typeof(WorldEntityNative)) == 184
                && OffsetOf(typeof(WorldEntityNative), "Size") == 0
                && OffsetOf(typeof(WorldEntityNative), "Version") == 4
                && OffsetOf(typeof(WorldEntityNative), "Id") == 8
                && OffsetOf(typeof(WorldEntityNative), "Generation") == 16
                && OffsetOf(typeof(WorldEntityNative), "Issuance") == 24
                && OffsetOf(typeof(WorldEntityNative), "Kind") == 32
                && OffsetOf(typeof(WorldEntityNative), "Status") == 36
                && OffsetOf(typeof(WorldEntityNative), "ModelHash") == 40
                && OffsetOf(typeof(WorldEntityNative), "PositionX") == 48
                && OffsetOf(typeof(WorldEntityNative), "PositionY") == 52
                && OffsetOf(typeof(WorldEntityNative), "PositionZ") == 56
                && OffsetOf(typeof(WorldEntityNative), "RotationX") == 60
                && OffsetOf(typeof(WorldEntityNative), "RotationY") == 64
                && OffsetOf(typeof(WorldEntityNative), "RotationZ") == 68
                && OffsetOf(typeof(WorldEntityNative), "Heading") == 72
                && OffsetOf(typeof(WorldEntityNative), "Health") == 76
                && OffsetOf(typeof(WorldEntityNative), "MaxHealth") == 80
                && OffsetOf(typeof(WorldEntityNative), "IsDead") == 84
                && OffsetOf(typeof(WorldEntityNative), "InVehicle") == 88
                && OffsetOf(typeof(WorldEntityNative), "Frozen") == 92
                && OffsetOf(typeof(WorldEntityNative), "VehicleId") == 96
                && OffsetOf(typeof(WorldEntityNative), "VehicleGeneration") == 104
                && OffsetOf(typeof(WorldEntityNative), "VehicleIssuance") == 112
                && OffsetOf(typeof(WorldEntityNative), "PedGender") == 120
                && OffsetOf(typeof(WorldEntityNative), "PedIsHuman") == 124
                && OffsetOf(typeof(WorldEntityNative), "PedWeaponHash") == 128
                && OffsetOf(typeof(WorldEntityNative), "PedArmor") == 136
                && OffsetOf(typeof(WorldEntityNative), "VehicleEngineRunning") == 140
                && OffsetOf(typeof(WorldEntityNative), "VehicleIsPlane") == 144
                && OffsetOf(typeof(WorldEntityNative), "VehicleIsHelicopter") == 148
                && OffsetOf(typeof(WorldEntityNative), "VehicleIsBike") == 152
                && OffsetOf(typeof(WorldEntityNative), "VehicleOccupants") == 156
                && OffsetOf(typeof(WorldEntityNative), "VehiclePrimaryColor") == 160
                && OffsetOf(typeof(WorldEntityNative), "VehicleSecondaryColor") == 164
                && OffsetOf(typeof(WorldEntityNative), "VehicleSpeed") == 168
                && OffsetOf(typeof(WorldEntityNative), "ObjectIsFragment") == 172
                && OffsetOf(typeof(WorldEntityNative), "ObjectPhysicsActive") == 176
                && OffsetOf(typeof(WorldEntityNative), "Reserved") == 180
                && Marshal.SizeOf(typeof(WorldQueryNative)) == 24
                && OffsetOf(typeof(WorldQueryNative), "Size") == 0
                && OffsetOf(typeof(WorldQueryNative), "Version") == 4
                && OffsetOf(typeof(WorldQueryNative), "Kind") == 8
                && OffsetOf(typeof(WorldQueryNative), "Offset") == 12
                && OffsetOf(typeof(WorldQueryNative), "Capacity") == 16
                && OffsetOf(typeof(WorldQueryNative), "Reserved") == 20
                && Marshal.SizeOf(typeof(WorldMutationNative)) == 64
                && OffsetOf(typeof(WorldMutationNative), "Size") == 0
                && OffsetOf(typeof(WorldMutationNative), "Version") == 4
                && OffsetOf(typeof(WorldMutationNative), "Entity") == 8
                && OffsetOf(typeof(WorldMutationNative), "Operation") == 40
                && OffsetOf(typeof(WorldMutationNative), "Reserved") == 44
                && OffsetOf(typeof(WorldMutationNative), "Value0") == 48
                && OffsetOf(typeof(WorldMutationNative), "Value1") == 52
                && OffsetOf(typeof(WorldMutationNative), "Value2") == 56
                && OffsetOf(typeof(WorldMutationNative), "Value3") == 60;
        }

        private static int OffsetOf(Type type, string fieldName)
        {
            return Marshal.OffsetOf(type, fieldName).ToInt32();
        }
    }
}
