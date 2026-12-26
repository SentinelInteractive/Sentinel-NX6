// Compilation: this file + Sentinel.Managed.Bootstrap\*.cs sources, Contract DLL (x64 exe, C#5).
// Focused regressions for the HostApiV4 world tail: prefix gating in
// HostWorldCallbacks.TryCapture (128-byte V1 and 208-byte V3 hosts are
// rejected before any world-tail byte is read), malformed 264-byte
// tails, and the real HostWorldServiceAdapter over a fake native host
// implemented with managed callback delegates rooted over a hand-built
// unmanaged 264-byte table. The fake mirrors the Rust snapshot-host
// rules (owner stamping, ascending-id pages, mutation application and
// deletion) closely enough to exercise the adapter end-to-end; only
// synthetic callback data is used. One table is built from alternate
// delegate types with identical unmanaged signatures to cover the
// DynamicInvoke fallback path in the capture roots.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    public static class HostWorldAdapterTests
    {
        private static int _assertions;

        private const ulong ManagedGeneration = 5001UL;
        private const ulong WrongGeneration = 6006UL;

        private const ulong LiveIssuanceHighBit = 1UL << 63;

        public static int Main()
        {
            List<KeyValuePair<string, Action>> tests = new List<KeyValuePair<string, Action>>();
            tests.Add(T("PrefixGateRejects128And208WithoutReadingTail", PrefixGateRejects128And208WithoutReadingTail));
            tests.Add(T("Malformed264TailRejected", Malformed264TailRejected));
            tests.Add(T("ValidCaptureWithoutNativeTailAndAlternateDelegates", ValidCaptureWithoutNativeTailAndAlternateDelegates));
            tests.Add(T("OpensUniqueOwnerPerAdapter", OpensUniqueOwnerPerAdapter));
            tests.Add(T("SnapshotIdentityEchoesManagedPair", SnapshotIdentityEchoesManagedPair));
            tests.Add(T("StateFieldsExactIntAndFractional", StateFieldsExactIntAndFractional));
            tests.Add(T("PedCurrentVehicleResolvesAndStamps", PedCurrentVehicleResolvesAndStamps));
            tests.Add(T("Paging356AcrossTwoPagesStable", Paging356AcrossTwoPagesStable));
            tests.Add(T("PagingMalformedSecondPageRejectedNoPartials", PagingMalformedSecondPageRejectedNoPartials));
            tests.Add(T("InvalidWireRecordsRejectedNoPartials", InvalidWireRecordsRejectedNoPartials));
            tests.Add(T("QueryMalformedPagesRejectedNoPartials", QueryMalformedPagesRejectedNoPartials));
            tests.Add(T("WireStatusMapping", WireStatusMapping));
            tests.Add(T("ViseQueriesAndSnapshotsCarryOnlyBaseFields", ViseQueriesAndSnapshotsCarryOnlyBaseFields));
            tests.Add(T("ViseRowsRequireExactVersionAndMarker", ViseRowsRequireExactVersionAndMarker));
            tests.Add(T("ViseHeadingUsesIdenticalPollsAndPreservesStatus", ViseHeadingUsesIdenticalPollsAndPreservesStatus));
            tests.Add(T("LiveGetPlayerEntitiesViseFailClosed", LiveGetPlayerEntitiesViseFailClosed));
            tests.Add(T("LiveViseHighBitIssuanceRejected", LiveViseHighBitIssuanceRejected));
            tests.Add(T("LiveSpawnRequiresCapabilityAndRetainsLostReply", LiveSpawnRequiresCapabilityAndRetainsLostReply));
            tests.Add(T("BothTransportsActiveCloseRetriesWithoutReplayingFacade", BothTransportsActiveCloseRetriesWithoutReplayingFacade));
            tests.Add(T("LiveLifecycleSubmitPollStateDeleteCancelClose", LiveLifecycleSubmitPollStateDeleteCancelClose));
            tests.Add(T("LiveFirstPollAfterDeadlineReturnsVerifiedTimeout", LiveFirstPollAfterDeadlineReturnsVerifiedTimeout));
            tests.Add(T("LiveRetainedTimeoutKeepsOriginalOutcome", () => LiveRetainedTerminalKeepsOriginalOutcome(
                RequestStateV1.TimedOut, NativeCallStatus.TimedOut)));
            tests.Add(T("LiveRetainedFailureKeepsOriginalOutcome", () => LiveRetainedTerminalKeepsOriginalOutcome(
                RequestStateV1.Failed, NativeCallStatus.Bounds)));
            tests.Add(T("LiveCancelReadsReleasedTerminalOutcome", LiveCancelReadsReleasedTerminalOutcome));
            tests.Add(T("LiveCancelRetriesReadingReleasedTerminalOutcome", LiveCancelRetriesReadingReleasedTerminalOutcome));
            tests.Add(T("LiveCancelWithReleasedEntityReturnsCancelled", LiveCancelWithReleasedEntityReturnsCancelled));
            tests.Add(T("LiveBackendCloseSealsAdmissionBeforeCleanup", LiveBackendCloseSealsAdmissionBeforeCleanup));
            tests.Add(T("LiveBackendCloseAtEveryStagePreservesUnknownOutcomes", LiveBackendCloseAtEveryStagePreservesUnknownOutcomes));
            tests.Add(T("LiveFaultedPollKeepsCleanupPendingUntilVerified", LiveFaultedPollKeepsCleanupPendingUntilVerified));
            tests.Add(T("LocalInputValidationNoCallbacks", LocalInputValidationNoCallbacks));
            tests.Add(T("MutationMappingsAllEightWireOperations", MutationMappingsAllEightWireOperations));
            tests.Add(T("ClosedAdmissionRefusesCallbacks", ClosedAdmissionRefusesCallbacks));
            tests.Add(T("TryCloseBusyNonblockingRetryRepeated", TryCloseBusyNonblockingRetryRepeated));
            tests.Add(T("ReentrantTryCloseFromCallbackNotReady", ReentrantTryCloseFromCallbackNotReady));
            tests.Add(T("CloseFailureRetries", CloseFailureRetries));
            tests.Add(T("CreationFailureGatesOperations", CreationFailureGatesOperations));

            int failures = 0;
            foreach (KeyValuePair<string, Action> test in tests)
            {
                try
                {
                    test.Value();
                    Console.WriteLine("PASS " + test.Key);
                }
                catch (Exception ex)
                {
                    failures++;
                    Console.WriteLine("FAIL " + test.Key + ": " + ex.GetType().FullName + ": " + ex.Message);
                    Console.Error.WriteLine(ex.ToString());
                }
            }
            Console.WriteLine("HostWorldAdapterTests tests=" + tests.Count
                + " passed=" + (tests.Count - failures) + " failed=" + failures
                + " assertions=" + _assertions);
            return failures == 0 ? 0 : 1;
        }

        private static KeyValuePair<string, Action> T(string name, Action test)
        {
            return new KeyValuePair<string, Action>(name, test);
        }

        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new InvalidOperationException(message);
        }

        private static void AssertStatus(NativeCallStatus expected, NativeCallStatus actual, string what)
        {
            Assert(expected == actual, what + ": expected status " + expected + " (" + (int)expected
                + "), got " + actual + " (" + (int)actual + ")");
        }

        private static uint FloatBits(float value)
        {
            return unchecked((uint)BitConverter.ToInt32(BitConverter.GetBytes(value), 0));
        }

        private static float BitsFloat(uint bits)
        {
            return BitConverter.ToSingle(BitConverter.GetBytes(bits), 0);
        }

        private static void AssertCleanSnapshotFailure(EntitySnapshotV1 snapshot, ulong generation,
            ulong issuance, NativeCallStatus status, string what)
        {
            Assert(snapshot.Size == EntitySnapshotV1.ByteSize && snapshot.Version == EntitySnapshotV1.RecordVersion,
                what + ": failure snapshot header");
            Assert(snapshot.EntityGeneration == generation && snapshot.EntityIssuance == issuance,
                what + ": failure snapshot must echo the requested identity");
            AssertStatus(status, snapshot.Status, what);
            Assert(snapshot.Kind == EntityKindV1.None && snapshot.ModelKey == 0 && snapshot.Reserved == 0
                && snapshot.Position.X == 0 && snapshot.Position.Y == 0 && snapshot.Position.Z == 0
                && snapshot.HeadingDegrees == 0, what + ": failure snapshot must carry no payload");
        }

        private static void AssertCleanStateFailure(EntityStateV1 state, ulong generation,
            ulong issuance, NativeCallStatus status, string what)
        {
            Assert(state != null, what + ": state must not be null");
            Assert(state.Version == EntityStateV1.RecordVersion, what + ": state version");
            AssertCleanSnapshotFailure(state.Snapshot, generation, issuance, status, what);
            Assert(state.Fields == EntityFieldsV1.None, what + ": failure state must advertise no fields");
            Assert(state.RelatedVehicles != null && state.RelatedVehicles.Length == 0
                && state.Occupants != null && state.Occupants.Length == 0,
                what + ": failure state relation arrays must be non-null empty");
            Assert(state.RotationDegrees.X == 0 && state.RotationDegrees.Y == 0 && state.RotationDegrees.Z == 0
                && state.Health == 0 && state.MaxHealth == 0 && state.Handle == 0
                && state.HandleLow == 0 && state.HandleHigh == 0
                && !state.Exists && !state.IsDead && !state.IsInVehicle && !state.IsPositionFrozen
                && state.Gender == PedGenderV1.Unknown && !state.IsHuman && state.WeaponHash == 0
                && state.Armor == 0 && !state.IsEngineRunning && !state.IsPlane && !state.IsHelicopter
                && !state.IsBike && state.PrimaryColor == 0 && state.SecondaryColor == 0
                && state.Speed == 0 && !state.IsFragment,
                what + ": failure state must carry no scalar payload");
        }

        private static void AssertQueryFailure(EntityQueryV1 query, NativeCallStatus status, string what)
        {
            Assert(query != null, what + ": query must not be null");
            Assert(query.Version == EntityQueryV1.RecordVersion, what + ": query version");
            AssertStatus(status, query.Status, what);
            Assert(query.Entities != null && query.Entities.Length == 0,
                what + ": failure query must carry no partial rows");
        }

        private static void AssertField(EntityStateV1 state, EntityFieldsV1 flag, string what)
        {
            Assert((state.Fields & flag) != EntityFieldsV1.None, what + ": field " + flag + " must be advertised");
        }

        private static void AssertNoField(EntityStateV1 state, EntityFieldsV1 flag, string what)
        {
            Assert((state.Fields & flag) == EntityFieldsV1.None, what + ": field " + flag + " must not be advertised");
        }

        private static void SafeClose(HostWorldServiceAdapter adapter)
        {
            try
            {
                if (adapter != null) adapter.TryClose();
            }
            catch (Exception)
            {
            }
        }

        // ----------------------------------------------------------------
        // Synthetic wire population builders
        // ----------------------------------------------------------------

        private static WorldEntityNative MakePed(ulong id)
        {
            WorldEntityNative entity = WorldEntityNative.Initialized();
            entity.Id = id;
            entity.Kind = 1;
            entity.ModelHash = 0x1122334455667788UL;
            entity.PositionX = 1.5f; entity.PositionY = -2.5f; entity.PositionZ = 3.25f;
            entity.RotationX = 10f; entity.RotationY = 20f; entity.RotationZ = 30f;
            entity.Heading = 45.5f;
            entity.Health = 80f; entity.MaxHealth = 100f;
            entity.PedGender = 1; entity.PedIsHuman = 1;
            entity.PedWeaponHash = 0xABCDEF123456789UL;
            entity.PedArmor = 10f;
            return entity;
        }

        private static WorldEntityNative MakeVehicle(ulong id)
        {
            WorldEntityNative entity = WorldEntityNative.Initialized();
            entity.Id = id;
            entity.Kind = 2;
            entity.ModelHash = 0x2233445566778899UL;
            entity.PositionX = 4f; entity.PositionY = 5f; entity.PositionZ = 6f;
            entity.RotationX = 1f; entity.RotationY = 2f; entity.RotationZ = 3f;
            entity.Heading = 90f;
            entity.Health = 500f; entity.MaxHealth = 1000f;
            entity.VehicleEngineRunning = 1;
            entity.VehicleIsBike = 1;
            entity.VehicleOccupants = 2;
            entity.VehiclePrimaryColor = 7;
            entity.VehicleSecondaryColor = 9;
            entity.VehicleSpeed = 12.5f;
            return entity;
        }

        private static WorldEntityNative MakeObjectEntity(ulong id)
        {
            WorldEntityNative entity = WorldEntityNative.Initialized();
            entity.Id = id;
            entity.Kind = 3;
            entity.ModelHash = 0x33445566778899AAUL;
            entity.PositionX = 7f; entity.PositionY = 8f; entity.PositionZ = 9f;
            entity.Heading = 180f;
            entity.Health = 10f; entity.MaxHealth = 10f;
            entity.ObjectIsFragment = 1;
            entity.ObjectPhysicsActive = 1;
            return entity;
        }

        private static WorldEntityNative[] SmallPopulation()
        {
            return new WorldEntityNative[]
            {
                MakePed(10),
                MakeVehicle(20),
                MakeObjectEntity(30)
            };
        }

        private static WorldEntityNative[] PedPopulation(int count)
        {
            WorldEntityNative[] population = new WorldEntityNative[count];
            for (int i = 0; i < count; i++)
            {
                population[i] = MakePed((ulong)(1000 + i));
            }
            return population;
        }

        private static HostWorldServiceAdapter CreateAdapter(FakeWorldHost host, ulong managedGeneration,
            out HostWorldCallbacks callbacks)
        {
            callbacks = host.CaptureOrThrow();
            return new HostWorldServiceAdapter(managedGeneration, callbacks);
        }

        private static WorldEntityNative ViseRow(ulong id, uint kind)
        {
            WorldEntityNative row = WorldEntityNative.Initialized();
            row.Version = 2;
            row.Reserved = 1;
            row.Id = id;
            row.Kind = kind;
            row.ModelHash = 0xF1234567UL;
            row.PositionX = 1.5f;
            row.PositionY = -2.5f;
            row.PositionZ = 3.25f;
            row.RotationX = 10f;
            row.RotationY = 20f;
            row.RotationZ = 30f;
            row.Heading = 45.5f;
            row.Health = 80f;
            row.VehicleSpeed = 3.25f;
            return row;
        }

        private static void ViseQueriesAndSnapshotsCarryOnlyBaseFields()
        {
            using (FakeWorldHost host = new FakeWorldHost(new[] { ViseRow(10, 1), ViseRow(20, 2) }))
            {
                host.ViseQueries = true;
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(
                    ManagedGeneration, host.CaptureOrThrow(), true);
                try
                {
                    WorldServiceProxy parent = new WorldServiceProxy(ManagedGeneration, null, adapter);
                    ChildWorldServiceProxy child = new ChildWorldServiceProxy(new ChildLoader(), parent);
                    Assert(child.IsViseMode, "VISE mode must be visible through both proxies");

                    host.HasEntitiesStatus = true;
                    host.EntitiesStatus = -18;
                    AssertQueryFailure(child.GetEntities(EntityKindV1.Ped), NativeCallStatus.NotReady, "pending capture");
                    host.EntitiesStatus = -6;
                    AssertQueryFailure(child.GetEntities(EntityKindV1.Object), NativeCallStatus.Unsupported, "unavailable object");
                    host.HasEntitiesStatus = false;
                    EntityQueryV1 empty = child.GetEntities(EntityKindV1.Object);
                    Assert(empty.Status == NativeCallStatus.Ok && empty.Entities.Length == 0,
                        "an actual empty query must remain successful");

                    for (uint kind = 1; kind <= 2; kind++)
                    {
                        EntityQueryV1 query = child.GetEntities((EntityKindV1)kind);
                        Assert(query.Status == NativeCallStatus.Ok && query.Entities.Length == 1,
                            "one VISE row expected for kind " + kind);
                        EntitySnapshotV1 row = query.Entities[0];
                        Assert(row.Kind == (EntityKindV1)kind && row.ModelKey == 0xF1234567UL
                            && row.EntityGeneration == ManagedGeneration && row.EntityIssuance == 4999UL + kind
                            && row.HeadingDegrees == 45.5f && row.Position.X == 1.5f
                            && row.Position.Y == -2.5f && row.Position.Z == 3.25f,
                            "base snapshot values or issued identity were lost");
                        EntitySnapshotV1 snapshot = child.GetEntitySnapshot(row.EntityGeneration, row.EntityIssuance);
                        Assert(snapshot.Status == NativeCallStatus.Ok && snapshot.ModelKey == row.ModelKey
                            && snapshot.HeadingDegrees == row.HeadingDegrees, "issued VISE snapshot rejected");

                        EntityStateV1 state = child.GetEntityState(row.EntityGeneration, row.EntityIssuance);
                        Assert(state.Snapshot.Status == NativeCallStatus.Ok
                            && state.Fields == (EntityFieldsV1.Rotation | EntityFieldsV1.Exists
                                | EntityFieldsV1.Health | EntityFieldsV1.Speed)
                            && state.Health == 80 && state.Speed == 3.25f && state.Exists
                            && state.RotationDegrees.X == 10f && state.RotationDegrees.Y == 20f
                            && state.RotationDegrees.Z == 30f && state.MaxHealth == 0 && !state.IsInVehicle
                            && state.RelatedVehicles.Length == 0 && state.Occupants.Length == 0,
                            "VISE must expose only verified base fields for kind " + kind);
                    }
                    Assert(host.SnapshotCount == 4, "VISE state must not follow a vehicle relationship");
                    foreach (RecordedQuery query in host.Queries)
                    {
                        Assert(query.Size == 24 && query.Version == 2 && query.Reserved == 0,
                            "VISE query must keep the 24-byte layout and reserved zero");
                    }
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void ViseRowsRequireExactVersionAndMarker()
        {
            using (FakeWorldHost host = new FakeWorldHost(new[] { ViseRow(10, 1) }))
            {
                host.ViseQueries = true;
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(
                    ManagedGeneration, host.CaptureOrThrow(), true);
                try
                {
                    string[] tampers = { "vise-size", "vise-v1", "vise-marker-zero", "vise-marker-three",
                        "vise-model-zero", "vise-rotation-nan", "vise-health-fractional", "vise-speed-negative",
                        "vise-max-health", "vise-ped-gender", "vise-vehicle-relation" };
                    foreach (string tamper in tampers)
                    {
                        host.EntitiesTamper = tamper;
                        AssertQueryFailure(adapter.GetEntities(EntityKindV1.Ped), NativeCallStatus.BadState, tamper);
                    }
                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(ManagedGeneration, 5000UL),
                        ManagedGeneration, 5000UL, NativeCallStatus.StaleRequest, "malformed rows never issue a ref");
                    host.EntitiesTamper = null;
                    AssertStatus(NativeCallStatus.Ok, adapter.GetEntities(EntityKindV1.Ped).Status, "valid VISE row");
                    host.SnapshotTamper = "vise-marker-zero";
                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(ManagedGeneration, 5000UL),
                        ManagedGeneration, 5000UL, NativeCallStatus.BadState, "snapshot requires the VISE marker");
                }
                finally { SafeClose(adapter); }
            }

            using (FakeWorldHost host = new FakeWorldHost(new[] { ViseRow(10, 1) }))
            {
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(ManagedGeneration, host.CaptureOrThrow());
                try
                {
                    Assert(!adapter.IsViseMode, "adapter defaults to V1");
                    AssertQueryFailure(adapter.GetEntities(EntityKindV1.Ped), NativeCallStatus.BadState,
                        "V1 query must reject a V2 row");
                    Assert(host.Queries[0].Version == 1, "V1 wire query version changed");
                    AssertStatus(NativeCallStatus.Unsupported, adapter.VerifyPlayerPedHeading(ManagedGeneration, 5000UL),
                        "heading transaction in V1 mode");
                    Assert(host.MutateCount == 0, "heading transaction leaked to V1 host");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void ViseHeadingUsesIdenticalPollsAndPreservesStatus()
        {
            using (FakeWorldHost host = new FakeWorldHost(new[] { ViseRow(10, 1), ViseRow(20, 2) }))
            {
                host.ViseQueries = true;
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(
                    ManagedGeneration, host.CaptureOrThrow(), true);
                try
                {
                    WorldServiceProxy parent = new WorldServiceProxy(ManagedGeneration, null, adapter);
                    ChildWorldServiceProxy child = new ChildWorldServiceProxy(new ChildLoader(), parent);
                    AssertStatus(NativeCallStatus.StaleRequest, child.VerifyPlayerPedHeading(ManagedGeneration, 5000UL),
                        "unissued player ped");
                    AssertStatus(NativeCallStatus.Ok, child.GetEntities(EntityKindV1.None).Status, "VISE rows");
                    AssertStatus(NativeCallStatus.Unsupported, child.VerifyPlayerPedHeading(ManagedGeneration, 5001UL),
                        "issued vehicle is not a ped");
                    AssertStatus(NativeCallStatus.StaleRequest, child.VerifyPlayerPedHeading(WrongGeneration, 5000UL),
                        "foreign managed generation");
                    Assert(host.MutateCount == 0, "rejected requests reached the host");

                    int[] statuses = { -18, -18, 0, -5, -6 };
                    for (int i = 0; i < statuses.Length; i++)
                    {
                        host.HasMutateStatus = true;
                        host.MutateStatus = statuses[i];
                        Assert((int)child.VerifyPlayerPedHeading(ManagedGeneration, 5000UL) == statuses[i],
                            "heading transaction status was rewritten");
                        RecordedMutation mutation = host.LastMutation;
                        Assert(host.MutateCount == i + 1 && mutation.Size == 64 && mutation.Version == 2
                            && mutation.Operation == 9 && mutation.Reserved == 0
                            && mutation.Value0 == 0 && mutation.Value1 == 0
                            && mutation.Value2 == 0 && mutation.Value3 == 0
                            && mutation.EntitySize == 32 && mutation.EntityVersion == 1
                            && mutation.EntityId == 10 && mutation.EntityIssuance == 5000UL
                            && mutation.EntityGeneration == host.OpenedOwners[0].Generation,
                            "heading request or poll changed the fixed wire payload and issued V1 reference");
                    }
                    adapter.BeginClose();
                    AssertStatus(NativeCallStatus.BadState, child.VerifyPlayerPedHeading(ManagedGeneration, 5000UL),
                        "sealed heading transaction");
                    Assert(host.MutateCount == statuses.Length, "sealed adapter contacted host");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static WorldServiceProxy CreateLiveProxy(FakeWorldHost worldHost,
            FakeLiveFacadeHost liveHost, RejectLegacyBackend legacy, out HostWorldServiceAdapter adapter)
        {
            worldHost.ViseQueries = true;
            adapter = new HostWorldServiceAdapter(ManagedGeneration, worldHost.CaptureOrThrow(), true);
            return new WorldServiceProxy(ManagedGeneration, legacy, adapter,
                liveSpawn: new LiveAsyncSpawnBackend(ManagedGeneration, liveHost.CaptureOrThrow()));
        }

        private static RecordedLiveCall AssertLastLiveCall(FakeLiveFacadeHost liveHost, uint operation, string what)
        {
            RecordedLiveCall call = liveHost.LastCallFor(operation);
            Assert(call != null && call.WordCount == HostFacadeCallbacks.WordCount
                && call.PayloadLength == 0 && call.CtxOk, what + ": op " + operation + " shape changed");
            return call;
        }

        private static void LiveGetPlayerEntitiesViseFailClosed()
        {
            using (FakeWorldHost host = new FakeWorldHost(new[] { ViseRow(10, 1), ViseRow(20, 2) }))
            {
                host.ViseQueries = true;
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(ManagedGeneration, host.CaptureOrThrow(), true);
                try
                {
                    WorldServiceProxy proxy = new WorldServiceProxy(ManagedGeneration, null, adapter);
                    ChildWorldServiceProxy child = new ChildWorldServiceProxy(new ChildLoader(), proxy);
                    EntityQueryV1 players = child.GetPlayerEntities();
                    AssertStatus(NativeCallStatus.Ok, players.Status, "VISE unique player");
                    Assert(players.Entities.Length == 1 && players.Entities[0].Kind == EntityKindV1.Ped
                        && players.Entities[0].EntityGeneration == ManagedGeneration
                        && players.Entities[0].EntityIssuance == 5000UL
                        && players.Entities[0].ModelKey == 0xF1234567UL, "unique VISE player row changed");
                    Assert(host.Queries.Count == 1 && host.Queries[0].Version == 2 && host.Queries[0].Kind == 1,
                        "player lookup must query the VISE ped kind only");
                    EntityStateV1 state = child.GetEntityState(ManagedGeneration, players.Entities[0].EntityIssuance);
                    AssertStatus(NativeCallStatus.Ok, state.Snapshot.Status, "unique VISE player state");
                    AssertNoField(state, EntityFieldsV1.CurrentVehicle, "nearest vehicle claimed as current vehicle");
                    Assert(state.RelatedVehicles != null && state.RelatedVehicles.Length == 0, "unique player related vehicles");
                    Assert(host.MutateCount == 0, "player lookup used a heading/mutation op");
                }
                finally { SafeClose(adapter); }
            }
            using (FakeWorldHost host = new FakeWorldHost(new[] { ViseRow(20, 2) }))
            {
                host.ViseQueries = true;
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(ManagedGeneration, host.CaptureOrThrow(), true);
                try
                {
                    host.HasEntitiesStatus = true;
                    host.EntitiesStatus = (int)NativeCallStatus.NotReady;
                    AssertQueryFailure(adapter.GetPlayerEntities(), NativeCallStatus.NotReady,
                        "VISE player capture pending");
                    host.EntitiesStatus = (int)NativeCallStatus.Unsupported;
                    AssertQueryFailure(adapter.GetPlayerEntities(), NativeCallStatus.Unsupported,
                        "VISE player observation unavailable");
                    host.HasEntitiesStatus = false;
                    EntityQueryV1 empty = adapter.GetPlayerEntities();
                    Assert(empty.Status == NativeCallStatus.Ok && empty.Entities.Length == 0,
                        "available empty VISE ped query must report successful player absence");
                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(ManagedGeneration, 5000UL),
                        ManagedGeneration, 5000UL, NativeCallStatus.StaleRequest, "empty player lookup stamped a mapping");
                    Assert(host.SnapshotCount == 0 && host.MutateCount == 0, "missing player lookup reached snapshot/mutate");
                }
                finally { SafeClose(adapter); }
            }
            using (FakeWorldHost host = new FakeWorldHost(new[] { ViseRow(10, 1), ViseRow(11, 1), ViseRow(20, 2) }))
            {
                host.ViseQueries = true;
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(ManagedGeneration, host.CaptureOrThrow(), true);
                try
                {
                    AssertQueryFailure(adapter.GetPlayerEntities(), NativeCallStatus.BadState, "VISE player multiple");
                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(ManagedGeneration, 5000UL), ManagedGeneration, 5000UL, NativeCallStatus.StaleRequest, "multiple player lookup stamped a mapping");
                    Assert(host.SnapshotCount == 0 && host.MutateCount == 0, "multiple player lookup reached snapshot/mutate");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void LiveViseHighBitIssuanceRejected()
        {
            // Only the issuance word reserves bit 63 (for live tickets) in VISE.
            using (FakeWorldHost host = new FakeWorldHost(new[] { ViseRow(10, 1) }))
            {
                host.ViseQueries = true;
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(ManagedGeneration, host.CaptureOrThrow(), true);
                try
                {
                    AssertStatus(NativeCallStatus.Ok, adapter.GetEntities(EntityKindV1.Ped).Status, "valid VISE setup");
                    host.EntitiesTamper = "vise-issuance-high-bit";
                    AssertQueryFailure(adapter.GetEntities(EntityKindV1.Ped), NativeCallStatus.BadState, "high-bit issuance query row");
                    host.EntitiesTamper = null;
                    host.SnapshotTamper = "vise-issuance-high-bit";
                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(ManagedGeneration, 5000UL), ManagedGeneration, 5000UL, NativeCallStatus.BadState, "high-bit issuance snapshot row");
                    host.SnapshotTamper = null;
                    int snapshots = host.SnapshotCount;
                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(ManagedGeneration, LiveIssuanceHighBit | 5000UL), ManagedGeneration, LiveIssuanceHighBit | 5000UL, NativeCallStatus.StaleRequest, "V4 must not mint a high-bit issuance");
                    Assert(host.SnapshotCount == snapshots, "high-bit V4 issuance reached the host");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void LiveLifecycleSubmitPollStateDeleteCancelClose()
        {
            using (FakeWorldHost host = new FakeWorldHost(new[] { ViseRow(10, 1), ViseRow(20, 2) }))
            using (FakeLiveFacadeHost live = new FakeLiveFacadeHost())
            {
                const ulong Model = 0x1122334455667788UL;
                const ulong VehicleModel = 0x2233445566778899UL;
                RejectLegacyBackend legacy = new RejectLegacyBackend();
                HostWorldServiceAdapter adapter;
                WorldServiceProxy proxy = CreateLiveProxy(host, live, legacy, out adapter);
                try
                {
                    WorldRequestV1 accepted = proxy.SpawnPed(Model, new WorldPositionV1(1.5f, -2.5f, 3.25f), 90f, 60000);
                    ulong ticket = live.LastIssuedTicket;
                    Assert(ticket > uint.MaxValue && accepted.RequestId == ticket
                        && accepted.OwnerGeneration == ManagedGeneration && accepted.Status == NativeCallStatus.Ok
                        && accepted.EntityIssuance == 0, "live ped submit lost the 64-bit ticket or owner");
                    Assert(live.CountOp(30) == 1 && AssertLastLiveCall(live, 30, "open").Words[15] == ManagedGeneration,
                        "op30 open changed");
                    RecordedLiveCall submit = AssertLastLiveCall(live, 31, "ped submit");
                    Assert(submit.Words[0] == 1UL && submit.Words[1] == Model
                        && submit.Words[2] == FloatBits(1.5f) && submit.Words[3] == FloatBits(-2.5f)
                        && submit.Words[4] == FloatBits(3.25f) && submit.Words[5] == FloatBits(90f)
                        && submit.Words[6] == 60000UL && submit.Words[15] == ManagedGeneration,
                        "op31 ped words changed");
                    live.PendingPollsRemaining = 1;
                    WorldRequestV1 pending = proxy.Poll(ManagedGeneration, accepted.RequestId);
                    Assert(pending.State == RequestStateV1.Pending && pending.Status == NativeCallStatus.Ok && pending.ModelKey == Model && pending.EntityIssuance == 0 && (pending.Flags & WorldRequestV1.MayHaveStartedFlag) != 0, "live pending poll shape changed");
                    RecordedLiveCall poll = AssertLastLiveCall(live, 32, "ped poll");
                    Assert(poll.Words[0] == ticket && poll.Words[15] == ManagedGeneration, "op32 ticket/owner changed");
                    WorldRequestV1 vehicleAccepted = proxy.SpawnVehicle(VehicleModel, new WorldPositionV1(4f, 5f, 6f), 45f, 30000);
                    ulong vehicleTicket = live.LastIssuedTicket;
                    RecordedLiveCall vehicleSubmit = AssertLastLiveCall(live, 31, "vehicle submit");
                    Assert(vehicleAccepted.RequestId != 0 && vehicleSubmit.Words[0] == 2UL && vehicleSubmit.Words[1] == VehicleModel && vehicleSubmit.Words[5] == FloatBits(45f) && vehicleSubmit.Words[6] == 30000UL, "op31 vehicle words changed");
                    const ulong pedLow = 0x1122334455667788UL;
                    const ulong pedHigh = 0x99AABBCCDDEEFF00UL;
                    const ulong vehicleHigh = 0xfedcba9876543210UL;
                    live.ReadyHandleLow = 0;
                    live.ReadyHandleHigh = vehicleHigh;
                    WorldRequestV1 vehicleReady = proxy.Poll(ManagedGeneration, vehicleAccepted.RequestId);
                    Assert(vehicleReady.State == RequestStateV1.Ready && vehicleReady.EntityIssuance == (LiveIssuanceHighBit | vehicleTicket), "vehicle ready issuance changed");
                    EntityStateV1 vehicleState = proxy.GetEntityState(ManagedGeneration, vehicleReady.EntityIssuance);
                    Assert(vehicleState.Snapshot.Status == NativeCallStatus.Ok && vehicleState.HandleLow == 0
                        && vehicleState.HandleHigh == vehicleHigh && vehicleState.Handle == 0,
                        "a high-only full handle must remain valid");
                    live.ReadyHandleLow = pedLow;
                    live.ReadyHandleHigh = pedHigh;
                    WorldRequestV1 ready = proxy.Poll(ManagedGeneration, accepted.RequestId);
                    Assert(ready.State == RequestStateV1.Ready && ready.Status == NativeCallStatus.Ok && ready.EntityGeneration == ManagedGeneration && ready.EntityIssuance == (LiveIssuanceHighBit | ticket) && ready.ModelKey == Model, "ped ready receipt changed state=" + ready.State + " status=" + ready.Status + " generation=" + ready.EntityGeneration + " issuance=" + ready.EntityIssuance + " want=" + (LiveIssuanceHighBit | ticket) + " model=" + ready.ModelKey);
                    int pollsAfterReady = live.CountOp(32);
                    live.PollStatus = (int)NativeCallStatus.NotReady;
                    AssertCleanStateFailure(proxy.GetEntityState(ManagedGeneration, ready.EntityIssuance),
                        ManagedGeneration, ready.EntityIssuance, NativeCallStatus.NotReady, "live refresh pending");
                    live.PollStatus = 0;
                    EntitySnapshotV1 snapshot = proxy.GetEntitySnapshot(ManagedGeneration, ready.EntityIssuance);
                    Assert(snapshot.Status == NativeCallStatus.Ok && snapshot.Kind == EntityKindV1.Ped
                        && snapshot.ModelKey == Model && snapshot.Position.X == 2f && snapshot.Position.Y == -3f
                        && snapshot.Position.Z == 4f && snapshot.HeadingDegrees == 123.5f, "live snapshot readback changed");
                    live.ReadyX = 25f;
                    live.ReadyHealth = 160;
                    live.ReadyHeading = 135f;
                    EntityStateV1 state = proxy.GetEntityState(ManagedGeneration, ready.EntityIssuance);
                    AssertStatus(NativeCallStatus.Ok, state.Snapshot.Status, "live refreshed state");
                    Assert(state.Fields == (EntityFieldsV1.Exists | EntityFieldsV1.Health | EntityFieldsV1.FullHandle)
                        && state.Exists && state.Health == 160 && state.Snapshot.Position.X == 25f
                        && state.Snapshot.HeadingDegrees == 135f && state.Handle == 0
                        && state.HandleLow == pedLow && state.HandleHigh == pedHigh,
                        "live refresh lost moved position, readback values or full handle");
                    Assert(live.CountOp(32) == pollsAfterReady + 3, "snapshot and state must each request an op32 observation");
                    state.HandleLow = 1;
                    state.HandleHigh = 2;
                    state.Health = 1;
                    state.Snapshot.ModelKey = 0;
                    EntityStateV1 copy = proxy.GetEntityState(ManagedGeneration, ready.EntityIssuance);
                    Assert(!object.ReferenceEquals(state, copy) && copy.Health == 160
                        && copy.HandleLow == pedLow && copy.HandleHigh == pedHigh && copy.Snapshot.ModelKey == Model,
                        "mutating a returned state affected the issued identity or readback");
                    live.ReadyHandleHigh ^= 1UL;
                    AssertCleanStateFailure(proxy.GetEntityState(ManagedGeneration, ready.EntityIssuance),
                        ManagedGeneration, ready.EntityIssuance, NativeCallStatus.BadState, "replacement title handle");
                    int pollsBeforeReceiptReplay = live.CountOp(32);
                    WorldRequestV1 replay = proxy.Poll(ManagedGeneration, ticket);
                    Assert(replay.State == RequestStateV1.Ready && replay.EntityIssuance == ready.EntityIssuance
                        && live.CountOp(32) == pollsBeforeReceiptReplay,
                        "failed state refresh must preserve the terminal spawn receipt");
                    live.ReadyHandleHigh = pedHigh;
                    AssertStatus(NativeCallStatus.Ok, proxy.GetEntityState(ManagedGeneration, ready.EntityIssuance).Snapshot.Status,
                        "a rejected refresh must not replace the issued handle");
                    live.ReadyHealth = -1;
                    AssertCleanStateFailure(proxy.GetEntityState(ManagedGeneration, ready.EntityIssuance),
                        ManagedGeneration, ready.EntityIssuance, NativeCallStatus.BadState, "negative readback health");
                    live.ReadyHealth = 160;
                    int pollsBeforeForeign = live.CountOp(32);
                    AssertCleanStateFailure(proxy.GetEntityState(WrongGeneration, ready.EntityIssuance), WrongGeneration, ready.EntityIssuance, NativeCallStatus.StaleRequest, "live state foreign owner");
                    Assert(live.CountOp(32) == pollsBeforeForeign, "foreign state entered op32");
                    AssertStatus(NativeCallStatus.StaleRequest, proxy.DeleteEntity(WrongGeneration, ready.EntityIssuance, 1000), "live delete foreign");
                    AssertStatus(NativeCallStatus.InvalidArgument, proxy.DeleteEntity(ManagedGeneration, ready.EntityIssuance, 0), "live delete zero timeout");
                    Assert(live.CountOp(34) == 0, "rejected delete entered op34");
                    live.DeleteNotReadyRemaining = 1;
                    AssertStatus(NativeCallStatus.NotReady, proxy.DeleteEntity(ManagedGeneration, ready.EntityIssuance, 1000), "live delete pending");
                    RecordedLiveCall deleteCall = AssertLastLiveCall(live, 34, "delete pending");
                    Assert(deleteCall.Words[0] == ticket && deleteCall.Words[15] == ManagedGeneration, "op34 ticket/owner changed");
                    AssertCleanStateFailure(proxy.GetEntityState(ManagedGeneration, ready.EntityIssuance), ManagedGeneration, ready.EntityIssuance, NativeCallStatus.NotReady, "state during outstanding delete");
                    live.DeleteStatus = (int)NativeCallStatus.StaleRequest;
                    AssertStatus(NativeCallStatus.Fault,
                        proxy.DeleteEntity(ManagedGeneration, ready.EntityIssuance, 1000), "ambiguous stale delete reply");
                    live.DeleteStatus = 0;
                    AssertStatus(NativeCallStatus.Ok, proxy.DeleteEntity(ManagedGeneration, ready.EntityIssuance, 1000), "live delete verified");
                    AssertStatus(NativeCallStatus.StaleRequest, proxy.DeleteEntity(ManagedGeneration, ready.EntityIssuance, 1000), "live delete replay");
                    Assert(live.CountOp(34) == 3, "delete op34 count changed");
                    AssertCleanStateFailure(proxy.GetEntityState(ManagedGeneration, ready.EntityIssuance), ManagedGeneration, ready.EntityIssuance, NativeCallStatus.StaleRequest, "state after delete");
                    WorldRequestV1 accepted2 = proxy.SpawnPed(Model, new WorldPositionV1(1.5f, -2.5f, 3.25f), 90f, 60000);
                    ulong ticket2 = live.LastIssuedTicket;
                    live.PendingPollsRemaining = 1;
                    WorldRequestV1 pending2 = proxy.Poll(ManagedGeneration, accepted2.RequestId);
                    Assert(pending2.State == RequestStateV1.Pending && pending2.ModelKey == Model && (pending2.Flags & WorldRequestV1.MayHaveStartedFlag) != 0, "second pending poll changed");
                    live.CancelNotReadyRemaining = 1;
                    WorldRequestV1 cancelled = proxy.Cancel(ManagedGeneration, accepted2.RequestId);
                    RecordedLiveCall cancelCall = AssertLastLiveCall(live, 33, "cancel");
                    Assert(cancelCall.Words[0] == ticket2 && cancelCall.Words[15] == ManagedGeneration && live.CountOp(33) == 1, "op33 ticket/owner/count changed");
                    Assert(cancelled.State == RequestStateV1.Cancelled && cancelled.Status == NativeCallStatus.Cancelled && cancelled.EntityIssuance == 0 && (cancelled.Flags & WorldRequestV1.MayHaveStartedFlag) != 0, "cancel lost retained uncertainty");
                    proxy.BeginClose();
                    int submits = live.CountOp(31); int polls = live.CountOp(32); int deletes = live.CountOp(34);
                    WorldRequestV1 refused = proxy.SpawnPed(Model, new WorldPositionV1(1f, 2f, 3f), 0f, 1000);
                    Assert(refused.State == RequestStateV1.Failed && refused.Status == NativeCallStatus.BadState && refused.RequestId == 0, "closed admission submit changed");
                    AssertCleanStateFailure(proxy.GetEntityState(ManagedGeneration, vehicleReady.EntityIssuance), ManagedGeneration, vehicleReady.EntityIssuance, NativeCallStatus.BadState, "closed live state");
                    AssertStatus(NativeCallStatus.BadState, proxy.DeleteEntity(ManagedGeneration, vehicleReady.EntityIssuance, 1000), "closed live delete");
                    Assert(live.CountOp(31) == submits && live.CountOp(32) == polls && live.CountOp(34) == deletes, "closed admission entered ops 31/32/34");
                    live.CloseNotReadyRemaining = 1;
                    AssertStatus(NativeCallStatus.NotReady, proxy.TryClose(), "live close pending");
                    Assert(AssertLastLiveCall(live, 35, "close pending").Words[15] == ManagedGeneration && live.CountOp(35) == 1, "op35 owner/count changed");
                    AssertStatus(NativeCallStatus.NotReady, proxy.ConfirmHostOwnerClosed(),
                        "legacy acknowledgement must preserve pending live cleanup");
                    AssertStatus(NativeCallStatus.Ok, proxy.TryClose(), "live close verified");
                    AssertStatus(NativeCallStatus.Ok, proxy.ConfirmHostOwnerClosed(), "live owner close confirmed");
                    AssertStatus(NativeCallStatus.Ok, proxy.TryClose(), "live close repeated");
                    Assert(live.CountOp(35) == 2 && host.CloseCount == 1, "close must retry op35 once and close the world owner once");
                    Assert(legacy.Calls == 0 && host.MutateCount == 0 && host.SnapshotCount == 0, "lifecycle used legacy or V4 snapshot/mutate");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static WorldRequestV1 SubmitFacadePed(LiveAsyncSpawnBackend backend)
        {
            return backend.Submit(new AsyncSpawnSubmission
            {
                Operation = AsyncSpawnOperation.Ped,
                ModelKey = 0x1122334455667788UL,
                Position = new WorldPositionV1(1.5f, -2.5f, 3.25f),
                HeadingDegrees = 90f,
                TimeoutMilliseconds = 1000
            }).Snapshot;
        }

        private static void AssertFacadeCompletion(AsyncSpawnObservation result, WorldRequestV1 accepted,
            RequestStateV1 state, NativeCallStatus status, string what)
        {
            AssertStatus(status, result.Snapshot.Status, what);
            Assert(result.Quiescent && result.Snapshot.State == state, what + ": terminal state and quiescence");
            Assert(result.Snapshot.RequestId == accepted.RequestId
                && result.Snapshot.OwnerGeneration == accepted.OwnerGeneration
                && result.Snapshot.ModelKey == accepted.ModelKey, what + ": request identity");
            Assert(result.Snapshot.EntityGeneration == 0 && result.Snapshot.EntityIssuance == 0
                && result.Snapshot.Flags == WorldRequestV1.MayHaveStartedFlag, what + ": terminal payload");
        }

        private static void LiveFirstPollAfterDeadlineReturnsVerifiedTimeout()
        {
            using (FakeWorldHost host = new FakeWorldHost(new[] { ViseRow(10, 1) }))
            using (FakeLiveFacadeHost live = new FakeLiveFacadeHost())
            {
                RejectLegacyBackend legacy = new RejectLegacyBackend();
                HostWorldServiceAdapter adapter;
                WorldServiceProxy proxy = CreateLiveProxy(host, live, legacy, out adapter);
                try
                {
                    WorldRequestV1 accepted = proxy.SpawnPed(0x1122334455667788UL,
                        new WorldPositionV1(1.5f, -2.5f, 3.25f), 90f, 60000);
                    Assert(accepted.State == RequestStateV1.Pending && accepted.RequestId != 0,
                        "submit returns the pending ticket before the native deadline expires");
                    // The native clock has crossed its deadline and already verified cleanup.
                    live.SetTerminalReceipt(RequestStateV1.TimedOut, NativeCallStatus.TimedOut, false);
                    WorldRequestV1 result = proxy.Poll(ManagedGeneration, accepted.RequestId);
                    AssertStatus(NativeCallStatus.TimedOut, result.Status, "first managed poll after native deadline");
                    Assert(result.State == RequestStateV1.TimedOut && result.RequestId == accepted.RequestId
                        && result.OwnerGeneration == ManagedGeneration && result.ModelKey == accepted.ModelKey
                        && result.EntityGeneration == 0 && result.EntityIssuance == 0
                        && result.Flags == WorldRequestV1.MayHaveStartedFlag, "verified timeout payload");
                    Assert(proxy.Poll(ManagedGeneration, accepted.RequestId).State == RequestStateV1.TimedOut
                        && live.CountOp(32) == 1 && live.CountOp(33) == 0,
                        "verified timeout is replayed without another native poll or cancel");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void LiveRetainedTerminalKeepsOriginalOutcome(RequestStateV1 state, NativeCallStatus status)
        {
            using (FakeLiveFacadeHost live = new FakeLiveFacadeHost())
            {
                LiveAsyncSpawnBackend backend = new LiveAsyncSpawnBackend(ManagedGeneration, live.CaptureOrThrow());
                WorldRequestV1 accepted = SubmitFacadePed(backend);
                live.SetTerminalReceipt(state, status, true);
                AsyncSpawnObservation pending = backend.Poll(accepted.RequestId);
                Assert(!pending.Quiescent && pending.Snapshot.State == RequestStateV1.Pending
                    && pending.Snapshot.Status == NativeCallStatus.Ok
                    && pending.Snapshot.Flags == WorldRequestV1.MayHaveStartedFlag,
                    "a retained terminal receipt must keep polling until cleanup is confirmed");

                live.CancelNotReadyRemaining = 1;
                AsyncSpawnObservation draining = backend.Poll(accepted.RequestId);
                Assert(!draining.Quiescent && draining.Snapshot.State == RequestStateV1.Pending
                    && live.CountOp(33) == 1, "pending cancel is not cleanup proof");
                live.PollStatus = (int)NativeCallStatus.Fault;
                AssertFacadeCompletion(backend.Poll(accepted.RequestId), accepted,
                    state, status, "retained native outcome after verified cleanup");
                AssertFacadeCompletion(backend.Poll(accepted.RequestId), accepted,
                    state, status, "replayed native outcome");
                Assert(live.CountOp(32) == 1 && live.CountOp(33) == 2,
                    "cleanup uses the already validated terminal outcome");
            }
        }

        private static void LiveCancelReadsReleasedTerminalOutcome()
        {
            using (FakeLiveFacadeHost live = new FakeLiveFacadeHost())
            {
                LiveAsyncSpawnBackend backend = new LiveAsyncSpawnBackend(ManagedGeneration, live.CaptureOrThrow());
                WorldRequestV1 accepted = SubmitFacadePed(backend);
                live.SetTerminalReceipt(RequestStateV1.TimedOut, NativeCallStatus.TimedOut, false);
                AssertFacadeCompletion(backend.Cancel(accepted.RequestId), accepted,
                    RequestStateV1.TimedOut, NativeCallStatus.TimedOut, "cancel acknowledgement for a native timeout");
                Assert(live.CountOp(33) == 1 && live.CountOp(32) == 1,
                    "cancel reads the released receipt for its original outcome");
            }
        }

        private static void LiveCancelRetriesReadingReleasedTerminalOutcome()
        {
            using (FakeLiveFacadeHost live = new FakeLiveFacadeHost())
            {
                LiveAsyncSpawnBackend backend = new LiveAsyncSpawnBackend(ManagedGeneration, live.CaptureOrThrow());
                WorldRequestV1 accepted = SubmitFacadePed(backend);
                live.SetTerminalReceipt(RequestStateV1.TimedOut, NativeCallStatus.TimedOut, false);
                live.PollStatus = (int)NativeCallStatus.Fault;
                AsyncSpawnObservation pending = backend.Cancel(accepted.RequestId);
                Assert(!pending.Quiescent && pending.Snapshot.State == RequestStateV1.Pending,
                    "failed receipt read after cleanup must keep the original outcome pending");
                live.PollStatus = 0;
                AssertFacadeCompletion(backend.Poll(accepted.RequestId), accepted,
                    RequestStateV1.TimedOut, NativeCallStatus.TimedOut, "retried released terminal receipt");
                Assert(live.CountOp(33) == 1 && live.CountOp(32) == 2,
                    "receipt read retry must not repeat acknowledged cleanup");
            }
        }

        private static void LiveCancelWithReleasedEntityReturnsCancelled()
        {
            using (FakeLiveFacadeHost live = new FakeLiveFacadeHost())
            {
                LiveAsyncSpawnBackend backend = new LiveAsyncSpawnBackend(ManagedGeneration, live.CaptureOrThrow());
                WorldRequestV1 accepted = SubmitFacadePed(backend);
                live.CancelDeletesEntity = true;
                AssertFacadeCompletion(backend.Cancel(accepted.RequestId), accepted,
                    RequestStateV1.Cancelled, NativeCallStatus.Cancelled, "cancel deleted a raced entity");
                Assert(live.CountOp(33) == 1 && live.CountOp(32) == 1,
                    "stale receipt is accepted only after verified cancel cleanup");
            }
        }

        private static void LiveFaultedPollKeepsCleanupPendingUntilVerified()
        {
            using (FakeLiveFacadeHost live = new FakeLiveFacadeHost())
            {
                LiveAsyncSpawnBackend backend = new LiveAsyncSpawnBackend(ManagedGeneration, live.CaptureOrThrow());
                WorldRequestV1 accepted = SubmitFacadePed(backend);
                live.PollStatus = (int)NativeCallStatus.Fault;
                AsyncSpawnObservation pending = backend.Poll(accepted.RequestId);
                Assert(!pending.Quiescent && pending.Snapshot.State == RequestStateV1.Pending
                    && pending.Snapshot.Flags == WorldRequestV1.MayHaveStartedFlag,
                    "faulted receipt keeps work pending and reports uncertainty");
                live.CancelNotReadyRemaining = 1;
                pending = backend.Poll(accepted.RequestId);
                Assert(!pending.Quiescent && pending.Snapshot.State == RequestStateV1.Pending,
                    "fault recovery still requires verified cleanup");
                live.PollStatus = 0;
                live.SetTerminalReceipt(RequestStateV1.Failed, NativeCallStatus.Bounds, false, false);
                AssertFacadeCompletion(backend.Poll(accepted.RequestId), accepted,
                    RequestStateV1.Failed, NativeCallStatus.Bounds, "released failure after a lost poll reply");
                Assert(live.CountOp(33) == 2 && live.CountOp(32) == 2,
                    "fault recovery retries cleanup and reads the released native outcome");
            }
        }

        private static void LiveBackendCloseSealsAdmissionBeforeCleanup()
        {
            using (FakeLiveFacadeHost live = new FakeLiveFacadeHost())
            {
                var backend = new LiveAsyncSpawnBackend(ManagedGeneration, live.CaptureOrThrow());
                SubmitFacadePed(backend);
                live.CloseNotReadyRemaining = 1;
                AssertStatus(NativeCallStatus.NotReady, backend.Close(), "pending owner close");
                Assert(!backend.IsAvailable, "close left backend admission available while cleanup is pending");
                AssertStatus(NativeCallStatus.Unsupported, SubmitFacadePed(backend).Status, "submission after close intent");
                Assert(live.CountOp(31) == 1, "closed backend accepted another owned ticket");
                AssertStatus(NativeCallStatus.Ok, backend.Close(), "close retry");
                AssertStatus(NativeCallStatus.Ok, backend.Close(), "duplicate close");
                Assert(live.CountOp(35) == 2, "acknowledged close was repeated");
            }
        }

        private static void LiveBackendCloseAtEveryStagePreservesUnknownOutcomes()
        {
            for (int stage = 0; stage < 5; stage++)
            using (FakeLiveFacadeHost live = new FakeLiveFacadeHost())
            {
                var backend = new LiveAsyncSpawnBackend(ManagedGeneration, live.CaptureOrThrow());
                WorldRequestV1 request = SubmitFacadePed(backend);
                if (stage == 1) { live.PendingPollsRemaining = 1; backend.Poll(request.RequestId); }
                if (stage == 2) { live.CancelNotReadyRemaining = 1; backend.Cancel(request.RequestId); }
                if (stage == 3) backend.Poll(request.RequestId);
                if (stage == 4) { live.PollStatus = (int)NativeCallStatus.Fault; backend.Poll(request.RequestId); }
                live.CloseStatus = (int)NativeCallStatus.Fault;
                AssertStatus(NativeCallStatus.Fault, backend.Close(), "faulted close at stage " + stage);
                Assert(!backend.IsAvailable, "faulted close reopened admission at stage " + stage);
                live.CloseStatus = 0;
                AssertStatus(NativeCallStatus.Ok, backend.Close(), "retry owner cleanup at stage " + stage);
                AssertStatus(NativeCallStatus.Ok, backend.Close(), "idempotent close at stage " + stage);
                Assert(live.CountOp(35) == 2 && live.CountOp(31) == 1 && live.CountOp(34) == 0,
                    "close duplicated submission or fabricated a delete identity");
                AssertStatus(NativeCallStatus.StaleRequest, backend.Poll(request.RequestId).Snapshot.Status,
                    "closed backend exposes no cached entity");
            }
        }

        private static void LiveSpawnRequiresCapabilityAndRetainsLostReply()
        {
            const ulong model = 0x1122334455667788UL;
            WorldPositionV1 position = new WorldPositionV1(1.5f, -2.5f, 3.25f);
            using (FakeWorldHost host = new FakeWorldHost(new[] { ViseRow(10, 1) }))
            using (FakeLiveFacadeHost live = new FakeLiveFacadeHost())
            {
                host.ViseQueries = true;
                RejectLegacyBackend legacy = new RejectLegacyBackend();
                using (HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(
                    ManagedGeneration, host.CaptureOrThrow(), true))
                {
                    WorldServiceProxy missingTail = new WorldServiceProxy(ManagedGeneration, legacy, adapter);
                    AssertStatus(NativeCallStatus.Unsupported,
                        missingTail.SpawnPed(model, position, 90f, 60000).Status, "missing V5 tail");

                    WorldServiceProxy liveProxy = new WorldServiceProxy(ManagedGeneration, legacy,
                        adapter, liveSpawn: new LiveAsyncSpawnBackend(ManagedGeneration, live.CaptureOrThrow()));
                    ResidentFacadeCallbackProxy rawFacade = new ResidentFacadeCallbackProxy(
                        live.CaptureOrThrow(), ManagedGeneration);
                    ulong[] result;
                    AssertStatus(NativeCallStatus.InvalidArgument, (NativeCallStatus)rawFacade.Invoke(31,
                        new ulong[HostFacadeCallbacks.WordCount], null, out result), "direct child spawn operation");
                    live.OpenStatus = (int)NativeCallStatus.InvalidArgument;
                    AssertStatus(NativeCallStatus.Unsupported,
                        liveProxy.SpawnPed(model, position, 90f, 60000).Status, "older V5 host");
                    Assert(live.CountOp(31) == 0, "missing capability admitted a submit");

                    live.OpenStatus = 0;
                    live.LoseSubmitReply = true;
                    WorldRequestV1 lost = liveProxy.SpawnPed(model, position, 90f, 60000);
                    Assert(lost.Status == NativeCallStatus.Fault && lost.RequestId == 0
                        && (lost.Flags & WorldRequestV1.MayHaveStartedFlag) != 0,
                        "lost submit reply must retain uncertainty");
                    AssertStatus(NativeCallStatus.Fault,
                        liveProxy.SpawnPed(model, position, 90f, 60000).Status, "ambiguous submit retry");
                    Assert(live.CountOp(31) == 1 && legacy.Calls == 0, "ambiguous submit was repeated");
                    live.CloseNotReadyRemaining = 1;
                    AssertStatus(NativeCallStatus.NotReady, liveProxy.TryClose(), "lost submit close pending");
                    AssertStatus(NativeCallStatus.Ok, liveProxy.TryClose(), "lost submit close verified");
                }
            }
        }

        private static void BothTransportsActiveCloseRetriesWithoutReplayingFacade()
        {
            const ulong model = 0x1122334455667788UL;
            const ulong v6Model = 0xFEDCBA9876543210UL;
            using (FakeWorldHost host = new FakeWorldHost(new[] { ViseRow(10, 1) }))
            using (FakeLiveFacadeHost live = new FakeLiveFacadeHost())
            using (FakeV6SpawnHost v6 = new FakeV6SpawnHost())
            {
                host.ViseQueries = true;
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(
                    ManagedGeneration, host.CaptureOrThrow(), true);
                try
                {
                    HostSpawnWorldService liveWorld = new HostSpawnWorldService(v6.CaptureOrThrow());
                    AssertStatus(NativeCallStatus.Ok, liveWorld.Availability, "V6 shadow creation");
                    RejectLegacyBackend legacy = new RejectLegacyBackend();
                    WorldServiceProxy proxy = new WorldServiceProxy(ManagedGeneration, legacy,
                        adapter, liveWorld,
                        liveSpawn: new LiveAsyncSpawnBackend(ManagedGeneration, live.CaptureOrThrow()));

                    IWorldServiceV1 selected;
                    AssertStatus(NativeCallStatus.Ok, proxy.GetLiveWorld(out selected),
                        "both transports live world");
                    Assert(object.ReferenceEquals(selected, liveWorld),
                        "GetLiveWorld must hand out the V6 service");

                    WorldRequestV1 facadeAccepted = proxy.SpawnPed(model,
                        new WorldPositionV1(1.5f, -2.5f, 3.25f), 90f, 60000);
                    Assert(facadeAccepted.Status == NativeCallStatus.Ok
                        && facadeAccepted.State == RequestStateV1.Pending
                        && facadeAccepted.RequestId != 0
                        && facadeAccepted.OwnerGeneration == ManagedGeneration,
                        "facade route did not admit while V6 was active");
                    Assert(live.CountOp(30) == 1 && live.CountOp(31) == 1,
                        "facade admission must open once and submit once");

                    // The V6 fake player stands at (10,20,30) heading 0, so
                    // the absolute target converts to a -2 X offset.
                    WorldRequestV1 v6Accepted = selected.SpawnPed(v6Model,
                        new WorldPositionV1(8f, 20f, 30f), 0f, 500);
                    Assert(v6Accepted.Status == NativeCallStatus.Ok
                        && v6Accepted.State == RequestStateV1.Pending
                        && v6Accepted.RequestId != 0
                        && v6Accepted.OwnerGeneration == FakeV6SpawnHost.OwnerGeneration,
                        "V6 route did not admit while facade was active");
                    Assert(v6.SubmitCount == 1, "V6 admission must submit once");
                    WorldRequestV1 v6Pending = selected.Poll(
                        v6Accepted.OwnerGeneration, v6Accepted.RequestId);
                    Assert(v6Pending.State == RequestStateV1.Pending
                        && v6Pending.Status == NativeCallStatus.Ok
                        && v6Pending.RequestId == v6Accepted.RequestId,
                        "V6 route lost its pending ticket");

                    v6.CloseReplies.Enqueue(NativeCallStatus.Fault);
                    v6.CloseReplies.Enqueue(NativeCallStatus.NotReady);
                    live.CloseNotReadyRemaining = 1;
                    AssertStatus(NativeCallStatus.NotReady, proxy.TryClose(),
                        "the facade still needs cleanup after a V6 close fault");
                    Assert(v6.CloseAttemptCount == 1 && v6.CloseSuccessCount == 0,
                        "first close must attempt V6 close once without acknowledging");
                    Assert(live.CountOp(35) == 1,
                        "facade SpawnClose must still be attempted after a V6 fault");
                    Assert(host.CloseCount == 1,
                        "VISE host close must still be attempted after a V6 fault");
                    IWorldServiceV1 sealedService;
                    AssertStatus(NativeCallStatus.BadState, proxy.GetLiveWorld(out sealedService),
                        "GetLiveWorld once sealed");
                    Assert(sealedService == null, "sealed GetLiveWorld must hand out no service");

                    AssertStatus(NativeCallStatus.NotReady, proxy.ConfirmHostOwnerClosed(),
                        "legacy acknowledgement while both spawn owners remain open");
                    Assert(v6.CloseAttemptCount == 1 && live.CountOp(35) == 1,
                        "legacy acknowledgement attempted spawn close callbacks");

                    AssertStatus(NativeCallStatus.NotReady, proxy.TryClose(),
                        "retry while only V6 close is pending");
                    Assert(v6.CloseAttemptCount == 2 && v6.CloseSuccessCount == 0
                        && live.CountOp(35) == 2 && host.CloseCount == 1,
                        "retry must close the facade while retaining the pending V6 owner");

                    AssertStatus(NativeCallStatus.Ok, proxy.TryClose(),
                        "retry close once V6 acknowledges");
                    Assert(v6.CloseAttemptCount == 3 && v6.CloseSuccessCount == 1,
                        "retry must re-attempt the V6 close until it acknowledges");
                    Assert(live.CountOp(35) == 2, "retry replayed an acknowledged facade close");
                    Assert(host.CloseCount == 1, "retry must not replay VISE host close");
                    Assert(live.CountOp(31) == 1 && v6.SubmitCount == 1,
                        "close retries must not replay a spawn submit");
                    Assert(legacy.Calls == 0, "both-transport lifecycle used the legacy backend");

                    AssertStatus(NativeCallStatus.BadState, proxy.GetLiveWorld(out sealedService),
                        "GetLiveWorld after completed close");
                    Assert(sealedService == null, "completed close must hand out no service");
                    AssertStatus(NativeCallStatus.Ok, proxy.ConfirmHostOwnerClosed(),
                        "acknowledgement after all owners close");
                    AssertStatus(NativeCallStatus.Ok, proxy.TryClose(), "repeated close");
                    Assert(live.CountOp(35) == 2 && host.CloseCount == 1
                        && v6.CloseAttemptCount == 3,
                        "repeated close replayed a native close");
                }
                finally { SafeClose(adapter); }
            }
        }

        // ----------------------------------------------------------------
        // Capture tests
        // ----------------------------------------------------------------

        private static void PrefixGateRejects128And208WithoutReadingTail()
        {
            Assert(HostWorldCallbacks.RequiredPrefixSize == 264, "required prefix must be exactly 264");
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldCallbacks callbacks;
                Assert(!HostWorldCallbacks.TryCapture(host.Table, 128, out callbacks) && callbacks == null,
                    "128-byte V1 advertisement must be rejected at the prefix gate despite a valid tail");
                Assert(!HostWorldCallbacks.TryCapture(host.Table, 208, out callbacks) && callbacks == null,
                    "208-byte V3 advertisement must be rejected at the prefix gate despite a valid tail");
                Assert(!HostWorldCallbacks.TryCapture(host.Table, 263, out callbacks) && callbacks == null,
                    "263-byte advertisement must be rejected");
                Assert(!HostWorldCallbacks.TryCapture(host.Table, 0, out callbacks) && callbacks == null,
                    "zero advertisement must be rejected");
                Assert(!HostWorldCallbacks.TryCapture(IntPtr.Zero, 264, out callbacks) && callbacks == null,
                    "null host must be rejected");

                // Allocations sized exactly like the old hosts: a correct
                // gate returns before touching offsets 208..264 at all.
                IntPtr small208 = Marshal.AllocHGlobal(208);
                IntPtr small128 = Marshal.AllocHGlobal(128);
                try
                {
                    Marshal.Copy(new byte[208], 0, small208, 208);
                    Marshal.WriteInt32(small208, 0, 1);
                    Marshal.WriteInt32(small208, 4, 208);
                    Assert(!HostWorldCallbacks.TryCapture(small208, 208, out callbacks) && callbacks == null,
                        "exactly-208-byte storage must be rejected by the gate alone");
                    Marshal.Copy(new byte[128], 0, small128, 128);
                    Marshal.WriteInt32(small128, 0, 1);
                    Marshal.WriteInt32(small128, 4, 128);
                    Assert(!HostWorldCallbacks.TryCapture(small128, 128, out callbacks) && callbacks == null,
                        "exactly-128-byte storage must be rejected by the gate alone");
                }
                finally
                {
                    Marshal.FreeHGlobal(small208);
                    Marshal.FreeHGlobal(small128);
                }
                Assert(host.OpenCount == 0 && host.SnapshotCount == 0 && host.EntitiesCount == 0
                    && host.MutateCount == 0 && host.CloseCount == 0,
                    "rejected captures must not invoke any callback");
            }
        }

        private static void Malformed264TailRejected()
        {
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                IntPtr table = host.Table;
                HostWorldCallbacks callbacks;
                uint[] badVersions = new uint[] { 0, 2, 0xFFFFFFFF };
                for (int i = 0; i < badVersions.Length; i++)
                {
                    Marshal.WriteInt32(table, 208, unchecked((int)badVersions[i]));
                    Assert(!HostWorldCallbacks.TryCapture(table, 264, out callbacks) && callbacks == null,
                        "world_version " + badVersions[i] + " must be rejected");
                    host.WriteValidWorldTail();
                }
                uint[] badSizes = new uint[] { 0, 1, 263 };
                for (int i = 0; i < badSizes.Length; i++)
                {
                    Marshal.WriteInt32(table, 212, unchecked((int)badSizes[i]));
                    Assert(!HostWorldCallbacks.TryCapture(table, 264, out callbacks) && callbacks == null,
                        "world_size " + badSizes[i] + " must be rejected");
                    host.WriteValidWorldTail();
                }
                Marshal.WriteIntPtr(table, 216, IntPtr.Zero);
                Assert(!HostWorldCallbacks.TryCapture(table, 264, out callbacks) && callbacks == null,
                    "null world context must be rejected");
                host.WriteValidWorldTail();

                int[] callbackOffsets = new int[] { 224, 232, 240, 248, 256 };
                string[] names = new string[] { "open", "snapshot", "entities", "mutate", "close" };
                for (int i = 0; i < callbackOffsets.Length; i++)
                {
                    Marshal.WriteIntPtr(table, callbackOffsets[i], IntPtr.Zero);
                    Assert(!HostWorldCallbacks.TryCapture(table, 264, out callbacks) && callbacks == null,
                        "missing " + names[i] + " callback must be rejected");
                    host.WriteValidWorldTail();
                }
                Assert(HostWorldCallbacks.TryCapture(table, 264, out callbacks) && callbacks != null,
                    "restored valid 264-byte tail must capture");
                Assert(host.OpenCount == 0 && host.CloseCount == 0,
                    "malformed captures must not invoke any callback");
            }
        }

        private static void ValidCaptureWithoutNativeTailAndAlternateDelegates()
        {
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                IntPtr table = host.Table;
                Assert(Marshal.ReadInt32(table, 128) == 0 && Marshal.ReadInt32(table, 132) == 0
                    && Marshal.ReadIntPtr(table, 136) == IntPtr.Zero
                    && Marshal.ReadIntPtr(table, 144) == IntPtr.Zero
                    && Marshal.ReadIntPtr(table, 152) == IntPtr.Zero
                    && Marshal.ReadIntPtr(table, 160) == IntPtr.Zero,
                    "native tail must stay zero in this fixture");
                Assert(Marshal.ReadInt32(table, 168) == 0 && Marshal.ReadIntPtr(table, 184) == IntPtr.Zero,
                    "console tail must stay zero in this fixture");
                HostWorldCallbacks callbacks;
                Assert(HostWorldCallbacks.TryCapture(table, 264, out callbacks) && callbacks != null,
                    "world-only tail with no native/console callbacks must capture");
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(ManagedGeneration, callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok, adapter.CreationStatus, "world-only adapter creation");
                    Assert(host.LastContext == host.ContextBlock,
                        "open must receive the captured world context pointer");
                }
                finally { SafeClose(adapter); }
            }

            // Same host behaviour reached through alternate delegate types
            // with identical unmanaged signatures: capture rooting must
            // still produce a callable adapter (typed wrapper or the
            // DynamicInvoke fallback).
            using (FakeWorldHost host = new FakeWorldHost(true, SmallPopulation()))
            {
                HostWorldCallbacks callbacks;
                Assert(HostWorldCallbacks.TryCapture(host.Table, 264, out callbacks) && callbacks != null,
                    "alternate-delegate table must capture");
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(ManagedGeneration, callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok, adapter.CreationStatus, "alternate-delegate creation");
                    EntityQueryV1 query = adapter.GetEntities(EntityKindV1.None);
                    AssertStatus(NativeCallStatus.Ok, query.Status, "alternate-delegate enumeration");
                    Assert(query.Entities.Length == 3, "alternate-delegate enumeration rows");
                    EntitySnapshotV1 snapshot = adapter.GetEntitySnapshot(ManagedGeneration,
                        query.Entities[0].EntityIssuance);
                    AssertStatus(NativeCallStatus.Ok, snapshot.Status, "alternate-delegate snapshot");
                    Assert(snapshot.Kind == EntityKindV1.Ped, "alternate-delegate snapshot kind");
                    Assert(host.LastContext == host.ContextBlock,
                        "alternate-delegate calls must receive the captured context");
                }
                finally { SafeClose(adapter); }
            }
        }

        // ----------------------------------------------------------------
        // Adapter behaviour tests
        // ----------------------------------------------------------------

        private static void OpensUniqueOwnerPerAdapter()
        {
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldCallbacks callbacks = host.CaptureOrThrow();
                HostWorldServiceAdapter adapterA = new HostWorldServiceAdapter(41001UL, callbacks);
                HostWorldServiceAdapter adapterB = new HostWorldServiceAdapter(42002UL, callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok, adapterA.CreationStatus, "adapter A creation");
                    AssertStatus(NativeCallStatus.Ok, adapterB.CreationStatus, "adapter B creation");
                    Assert(host.OpenCount == 2, "each adapter must open exactly one owner");
                    Assert(host.OpenedOwners.Count == 2, "two owners must be registered");
                    RecordedOwner ownerA = host.OpenedOwners[0];
                    RecordedOwner ownerB = host.OpenedOwners[1];
                    Assert(ownerA.Id != ownerB.Id && ownerA.Generation != ownerB.Generation,
                        "owners must be unique per adapter");

                    EntityQueryV1 queryA = adapterA.GetEntities(EntityKindV1.None);
                    AssertStatus(NativeCallStatus.Ok, queryA.Status, "adapter A enumeration");
                    Assert(host.LastEntitiesOwnerId == ownerA.Id, "adapter A must enumerate its own owner");
                    Assert(queryA.Entities[0].EntityGeneration == 41001UL,
                        "managed snapshots must carry the adapter managed generation, not the wire owner generation");

                    EntityQueryV1 queryB = adapterB.GetEntities(EntityKindV1.None);
                    AssertStatus(NativeCallStatus.Ok, queryB.Status, "adapter B enumeration");
                    Assert(host.LastEntitiesOwnerId == ownerB.Id, "adapter B must enumerate its own owner");
                    Assert(queryB.Entities[0].EntityGeneration == 42002UL,
                        "adapter B snapshots must carry its own managed generation");

                    int snapshotCalls = host.SnapshotCount;
                    EntitySnapshotV1 cross = adapterA.GetEntitySnapshot(42002UL,
                        queryB.Entities[0].EntityIssuance);
                    AssertCleanSnapshotFailure(cross, 42002UL, queryB.Entities[0].EntityIssuance,
                        NativeCallStatus.StaleRequest, "cross-adapter identity");
                    Assert(host.SnapshotCount == snapshotCalls,
                        "foreign generation must be refused without a host call");

                    EntitySnapshotV1 own = adapterA.GetEntitySnapshot(41001UL,
                        queryA.Entities[0].EntityIssuance);
                    AssertStatus(NativeCallStatus.Ok, own.Status, "adapter A own snapshot");
                    Assert(host.LastSnapshotOwnerId == ownerA.Id, "adapter A snapshot must use owner A");
                    Assert(host.LastSnapshotRefGeneration == ownerA.Generation,
                        "wire reference must carry the wire owner generation internally");

                    AssertStatus(NativeCallStatus.Ok, adapterA.TryClose(), "adapter A close");
                    Assert(host.CloseCount == 1 && host.LastCloseOwnerId == ownerA.Id
                        && host.LastCloseOwnerGeneration == ownerA.Generation,
                        "closing A must close only owner A with its exact identity");

                    EntitySnapshotV1 stillB = adapterB.GetEntitySnapshot(42002UL,
                        queryB.Entities[1].EntityIssuance);
                    AssertStatus(NativeCallStatus.Ok, stillB.Status,
                        "adapter B must keep working after A closed");
                    Assert(host.LastSnapshotOwnerId == ownerB.Id, "adapter B snapshot must use owner B");
                }
                finally
                {
                    SafeClose(adapterA);
                    SafeClose(adapterB);
                }
            }
        }

        private static void SnapshotIdentityEchoesManagedPair()
        {
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok, adapter.CreationStatus, "creation");

                    // No mapping is minted by a single-entity call: an
                    // issuance the adapter has never enumerated is stale
                    // locally, with no host snapshot call.
                    EntitySnapshotV1 early = adapter.GetEntitySnapshot(ManagedGeneration, 5000UL);
                    AssertCleanSnapshotFailure(early, ManagedGeneration, 5000UL,
                        NativeCallStatus.StaleRequest, "unanenumerated snapshot");
                    Assert(host.SnapshotCount == 0, "unanenumerated snapshot must not call the host");

                    EntityQueryV1 query = adapter.GetEntities(EntityKindV1.None);
                    AssertStatus(NativeCallStatus.Ok, query.Status, "enumeration");
                    Assert(query.Entities.Length == 3, "enumeration row count");
                    Assert(query.Entities[0].Kind == EntityKindV1.Ped
                        && query.Entities[1].Kind == EntityKindV1.Vehicle
                        && query.Entities[2].Kind == EntityKindV1.Object,
                        "enumeration must return ascending-id kinds");
                    for (int i = 0; i < 3; i++)
                    {
                        EntitySnapshotV1 row = query.Entities[i];
                        Assert(row.Size == EntitySnapshotV1.ByteSize
                            && row.Version == EntitySnapshotV1.RecordVersion
                            && row.EntityGeneration == ManagedGeneration
                            && row.EntityIssuance == (ulong)(5000 + i)
                            && row.Status == NativeCallStatus.Ok && row.Reserved == 0,
                            "enumerated row " + i + " identity/header");
                    }
                    Assert(query.Entities[0].ModelKey == 0x1122334455667788UL
                        && query.Entities[0].Position.X == 1.5f && query.Entities[0].Position.Y == -2.5f
                        && query.Entities[0].Position.Z == 3.25f && query.Entities[0].HeadingDegrees == 45.5f,
                        "enumerated ped payload mapping");

                    RecordedOwner owner = host.OpenedOwners[0];
                    EntitySnapshotV1 snapshot = adapter.GetEntitySnapshot(ManagedGeneration, 5000UL);
                    AssertStatus(NativeCallStatus.Ok, snapshot.Status, "ped snapshot");
                    Assert(snapshot.EntityGeneration == ManagedGeneration && snapshot.EntityIssuance == 5000UL
                        && snapshot.Kind == EntityKindV1.Ped && snapshot.ModelKey == 0x1122334455667788UL
                        && snapshot.Position.X == 1.5f && snapshot.Position.Y == -2.5f
                        && snapshot.Position.Z == 3.25f && snapshot.HeadingDegrees == 45.5f,
                        "snapshot must echo the managed identity pair with the wire payload");
                    Assert(host.LastSnapshotRefId == 10UL
                        && host.LastSnapshotRefGeneration == owner.Generation
                        && host.LastSnapshotRefIssuance == 5000UL,
                        "wire reference must be the exact stamped triple");

                    EntitySnapshotV1 vehicle = adapter.GetEntitySnapshot(ManagedGeneration, 5001UL);
                    AssertStatus(NativeCallStatus.Ok, vehicle.Status, "vehicle snapshot");
                    Assert(vehicle.Kind == EntityKindV1.Vehicle
                        && vehicle.ModelKey == 0x2233445566778899UL && vehicle.HeadingDegrees == 90f,
                        "vehicle snapshot payload");
                    EntitySnapshotV1 obj = adapter.GetEntitySnapshot(ManagedGeneration, 5002UL);
                    AssertStatus(NativeCallStatus.Ok, obj.Status, "object snapshot");
                    Assert(obj.Kind == EntityKindV1.Object, "object snapshot kind");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void StateFieldsExactIntAndFractional()
        {
            WorldEntityNative ped = MakePed(10);
            WorldEntityNative fractionalPed = MakePed(11);
            fractionalPed.Health = 80.5f; fractionalPed.MaxHealth = 100.25f; fractionalPed.PedArmor = 10.5f;
            WorldEntityNative negativePed = MakePed(12);
            negativePed.Health = -5f;
            WorldEntityNative vehicle = MakeVehicle(20);
            WorldEntityNative negativeSpeedVehicle = MakeVehicle(21);
            negativeSpeedVehicle.VehicleSpeed = -1.5f;
            WorldEntityNative obj = MakeObjectEntity(30);
            WorldEntityNative[] population = new WorldEntityNative[]
            {
                ped, fractionalPed, negativePed, vehicle, negativeSpeedVehicle, obj
            };
            using (FakeWorldHost host = new FakeWorldHost(population))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    EntityQueryV1 query = adapter.GetEntities(EntityKindV1.None);
                    AssertStatus(NativeCallStatus.Ok, query.Status, "enumeration");
                    Assert(query.Entities.Length == 6, "enumeration rows");

                    EntityStateV1 state = adapter.GetEntityState(ManagedGeneration, 5000UL);
                    AssertStatus(NativeCallStatus.Ok, state.Snapshot.Status, "exact ped state");
                    Assert(state.Snapshot.Kind == EntityKindV1.Ped
                        && state.Snapshot.EntityGeneration == ManagedGeneration
                        && state.Snapshot.EntityIssuance == 5000UL, "exact ped state identity");
                    AssertField(state, EntityFieldsV1.Rotation, "exact ped");
                    AssertField(state, EntityFieldsV1.Exists, "exact ped");
                    AssertField(state, EntityFieldsV1.Health, "exact ped");
                    AssertField(state, EntityFieldsV1.MaxHealth, "exact ped");
                    AssertField(state, EntityFieldsV1.IsDead, "exact ped");
                    AssertField(state, EntityFieldsV1.IsInVehicle, "exact ped");
                    AssertField(state, EntityFieldsV1.CurrentVehicle, "exact ped");
                    AssertField(state, EntityFieldsV1.IsPositionFrozen, "exact ped");
                    AssertField(state, EntityFieldsV1.Gender, "exact ped");
                    AssertField(state, EntityFieldsV1.IsHuman, "exact ped");
                    AssertField(state, EntityFieldsV1.WeaponHash, "exact ped");
                    AssertField(state, EntityFieldsV1.Armor, "exact ped");
                    AssertNoField(state, EntityFieldsV1.Handle, "exact ped: wire id is never a Handle");
                    AssertNoField(state, EntityFieldsV1.Occupants, "exact ped");
                    Assert(state.RotationDegrees.X == 10f && state.RotationDegrees.Y == 20f
                        && state.RotationDegrees.Z == 30f, "exact ped rotation");
                    Assert(state.Exists && !state.IsDead && !state.IsInVehicle && !state.IsPositionFrozen,
                        "exact ped booleans");
                    Assert(state.Health == 80 && state.MaxHealth == 100 && state.Armor == 10,
                        "exact integer health/armor mapping");
                    Assert(state.Gender == PedGenderV1.Male && state.IsHuman
                        && state.WeaponHash == 0xABCDEF123456789UL, "exact ped traits");
                    Assert(state.RelatedVehicles != null && state.RelatedVehicles.Length == 0
                        && state.Occupants != null && state.Occupants.Length == 0,
                        "exact ped relation arrays must be non-null empty");

                    EntityStateV1 fractional = adapter.GetEntityState(ManagedGeneration, 5001UL);
                    AssertStatus(NativeCallStatus.Ok, fractional.Snapshot.Status, "fractional ped state");
                    AssertNoField(fractional, EntityFieldsV1.Health, "fractional health must not be advertised");
                    AssertNoField(fractional, EntityFieldsV1.MaxHealth, "fractional max health must not be advertised");
                    AssertNoField(fractional, EntityFieldsV1.Armor, "fractional armor must not be advertised");
                    Assert(fractional.Health == 0 && fractional.MaxHealth == 0 && fractional.Armor == 0,
                        "unadvertised fractional fields must carry defaults");
                    AssertField(fractional, EntityFieldsV1.Rotation, "fractional ped keeps exact fields");
                    AssertField(fractional, EntityFieldsV1.Gender, "fractional ped keeps exact fields");
                    Assert(fractional.Exists && fractional.Gender == PedGenderV1.Male,
                        "fractional ped advertised values remain");

                    EntityStateV1 negative = adapter.GetEntityState(ManagedGeneration, 5002UL);
                    AssertStatus(NativeCallStatus.Ok, negative.Snapshot.Status, "negative-health ped state");
                    AssertNoField(negative, EntityFieldsV1.Health,
                        "negative health cannot map to a nonnegative int and must not be advertised");
                    Assert(negative.Health == 0, "negative health default");
                    AssertField(negative, EntityFieldsV1.MaxHealth, "negative ped keeps exact max health");

                    EntityStateV1 vehicleState = adapter.GetEntityState(ManagedGeneration, 5003UL);
                    AssertStatus(NativeCallStatus.Ok, vehicleState.Snapshot.Status, "vehicle state");
                    AssertField(vehicleState, EntityFieldsV1.IsEngineRunning, "vehicle");
                    AssertField(vehicleState, EntityFieldsV1.VehicleClass, "vehicle");
                    AssertField(vehicleState, EntityFieldsV1.Colors, "vehicle");
                    AssertField(vehicleState, EntityFieldsV1.Speed, "vehicle");
                    AssertField(vehicleState, EntityFieldsV1.Health, "vehicle");
                    AssertNoField(vehicleState, EntityFieldsV1.Occupants,
                        "vehicle occupant count has no managed identity and must not be advertised");
                    AssertNoField(vehicleState, EntityFieldsV1.Gender, "vehicle");
                    Assert(vehicleState.IsEngineRunning && !vehicleState.IsPlane
                        && !vehicleState.IsHelicopter && vehicleState.IsBike, "vehicle class booleans");
                    Assert(vehicleState.PrimaryColor == 7 && vehicleState.SecondaryColor == 9
                        && vehicleState.Speed == 12.5f, "vehicle colors/speed");
                    Assert(vehicleState.Health == 500 && vehicleState.MaxHealth == 1000, "vehicle health");
                    Assert(vehicleState.Occupants != null && vehicleState.Occupants.Length == 0,
                        "vehicle occupants array must be non-null empty");

                    EntityStateV1 negativeSpeed = adapter.GetEntityState(ManagedGeneration, 5004UL);
                    AssertStatus(NativeCallStatus.Ok, negativeSpeed.Snapshot.Status, "negative-speed vehicle");
                    AssertNoField(negativeSpeed, EntityFieldsV1.Speed,
                        "negative speed must not be advertised");
                    Assert(negativeSpeed.Speed == 0, "negative speed default");

                    EntityStateV1 objectState = adapter.GetEntityState(ManagedGeneration, 5005UL);
                    AssertStatus(NativeCallStatus.Ok, objectState.Snapshot.Status, "object state");
                    AssertField(objectState, EntityFieldsV1.IsFragment, "object");
                    AssertNoField(objectState, EntityFieldsV1.Gender, "object");
                    AssertNoField(objectState, EntityFieldsV1.VehicleClass, "object");
                    Assert(objectState.IsFragment && objectState.Exists, "object values");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void PedCurrentVehicleResolvesAndStamps()
        {
            WorldEntityNative ped = MakePed(10);
            ped.InVehicle = 1;
            ped.VehicleId = 20;
            WorldEntityNative[] population = new WorldEntityNative[] { ped, MakeVehicle(20) };
            using (FakeWorldHost host = new FakeWorldHost(population))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    // Filtered enumeration stamps only the ped.
                    EntityQueryV1 peds = adapter.GetEntities(EntityKindV1.Ped);
                    AssertStatus(NativeCallStatus.Ok, peds.Status, "ped enumeration");
                    Assert(peds.Entities.Length == 1, "ped enumeration rows");

                    int snapshotCalls = host.SnapshotCount;
                    EntitySnapshotV1 pedSnapshot = adapter.GetEntitySnapshot(ManagedGeneration, 5000UL);
                    AssertStatus(NativeCallStatus.Ok, pedSnapshot.Status, "seated ped snapshot");
                    Assert(host.SnapshotCount == snapshotCalls + 1,
                        "plain snapshot must not resolve the current vehicle");
                    EntitySnapshotV1 unstamped = adapter.GetEntitySnapshot(ManagedGeneration, 5001UL);
                    AssertCleanSnapshotFailure(unstamped, ManagedGeneration, 5001UL,
                        NativeCallStatus.StaleRequest, "vehicle before state stamps it");
                    Assert(host.SnapshotCount == snapshotCalls + 1,
                        "unstamped vehicle snapshot must be refused without a host call");

                    snapshotCalls = host.SnapshotCount;
                    EntityStateV1 state = adapter.GetEntityState(ManagedGeneration, 5000UL);
                    AssertStatus(NativeCallStatus.Ok, state.Snapshot.Status, "seated ped state");
                    Assert(host.SnapshotCount == snapshotCalls + 2,
                        "state must snapshot ped then vehicle exactly once each");
                    Assert(state.IsInVehicle, "seated ped IsInVehicle");
                    AssertField(state, EntityFieldsV1.CurrentVehicle, "seated ped");
                    Assert(state.RelatedVehicles.Length == 1, "seated ped related vehicle count");
                    EntitySnapshotV1 related = state.RelatedVehicles[0];
                    Assert(related.EntityGeneration == ManagedGeneration && related.EntityIssuance == 5001UL
                        && related.Kind == EntityKindV1.Vehicle
                        && related.ModelKey == 0x2233445566778899UL,
                        "related vehicle snapshot identity and payload");

                    EntitySnapshotV1 stamped = adapter.GetEntitySnapshot(ManagedGeneration, 5001UL);
                    AssertStatus(NativeCallStatus.Ok, stamped.Status,
                        "vehicle mapping stamped by state must resolve afterwards");
                }
                finally { SafeClose(adapter); }
            }

            // A ped whose vehicle does not exist: the vehicle snapshot
            // refuses stale and the whole state is a clean failure.
            WorldEntityNative orphan = MakePed(10);
            orphan.InVehicle = 1;
            orphan.VehicleId = 999;
            using (FakeWorldHost host = new FakeWorldHost(new WorldEntityNative[] { orphan }))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok,
                        adapter.GetEntities(EntityKindV1.Ped).Status, "orphan enumeration");
                    EntityStateV1 state = adapter.GetEntityState(ManagedGeneration, 5000UL);
                    AssertCleanStateFailure(state, ManagedGeneration, 5000UL,
                        NativeCallStatus.StaleRequest, "ped with missing vehicle");
                }
                finally { SafeClose(adapter); }
            }

            // A vehicle snapshot of the wrong kind rejects the state.
            WorldEntityNative seated = MakePed(10);
            seated.InVehicle = 1;
            seated.VehicleId = 20;
            using (FakeWorldHost host = new FakeWorldHost(
                new WorldEntityNative[] { seated, MakeVehicle(20) }))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok,
                        adapter.GetEntities(EntityKindV1.Ped).Status, "wrong-kind enumeration");
                    host.SnapshotTamper = "vehicle-kind-ped";
                    EntityStateV1 state = adapter.GetEntityState(ManagedGeneration, 5000UL);
                    AssertCleanStateFailure(state, ManagedGeneration, 5000UL,
                        NativeCallStatus.BadState, "ped with wrong-kind vehicle record");
                    host.SnapshotTamper = null;
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void Paging356AcrossTwoPagesStable()
        {
            Assert(HostWorldCallbacks.QueryPageCapacity == 356, "page capacity constant");
            Assert(HostWorldCallbacks.MaximumEntities == 4096, "maximum entities constant");
            using (FakeWorldHost host = new FakeWorldHost(PedPopulation(400)))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    EntityQueryV1 query = adapter.GetEntities(EntityKindV1.None);
                    AssertStatus(NativeCallStatus.Ok, query.Status, "400-row enumeration");
                    Assert(query.Entities.Length == 400, "400-row enumeration count");
                    Assert(host.EntitiesCount == 2, "400 rows must take exactly two pages");
                    Assert(host.Queries[0].Kind == 0 && host.Queries[0].Offset == 0
                        && host.Queries[0].Capacity == 356
                        && host.Queries[0].BufferBytes == 65536u, "first page query shape");
                    Assert(host.Queries[1].Kind == 0 && host.Queries[1].Offset == 356
                        && host.Queries[1].Capacity == 356, "second page query shape");
                    ulong previous = 0;
                    for (int i = 0; i < query.Entities.Length; i++)
                    {
                        EntitySnapshotV1 row = query.Entities[i];
                        Assert(row.EntityGeneration == ManagedGeneration
                            && row.EntityIssuance == (ulong)(5000 + i)
                            && row.Kind == EntityKindV1.Ped && row.Status == NativeCallStatus.Ok,
                            "paged row " + i + " identity stability");
                        Assert(row.EntityIssuance > previous, "paged rows must stay in stable order");
                        previous = row.EntityIssuance;
                    }

                    EntityQueryV1 again = adapter.GetEntities(EntityKindV1.Ped);
                    AssertStatus(NativeCallStatus.Ok, again.Status, "repeat ped enumeration");
                    Assert(again.Entities.Length == 400
                        && again.Entities[0].EntityIssuance == 5000UL
                        && again.Entities[399].EntityIssuance == 5399UL,
                        "repeat enumeration must be stable and complete all 400 rows");
                    Assert(host.EntitiesCount == 4, "repeat enumeration must page twice more");

                    EntityQueryV1 vehicles = adapter.GetEntities(EntityKindV1.Vehicle);
                    AssertStatus(NativeCallStatus.Ok, vehicles.Status, "filtered empty enumeration");
                    Assert(vehicles.Entities.Length == 0, "filtered empty enumeration rows");
                    Assert(host.EntitiesCount == 5 && host.Queries[4].Kind == 2
                        && host.Queries[4].Offset == 0 && host.Queries[4].Capacity == 356,
                        "filtered empty result must come from one zero-total page");
                }
                finally { SafeClose(adapter); }
            }

            using (FakeWorldHost host = new FakeWorldHost(new WorldEntityNative[0]))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    EntityQueryV1 query = adapter.GetEntities(EntityKindV1.None);
                    AssertStatus(NativeCallStatus.Ok, query.Status, "empty population enumeration");
                    Assert(query.Entities.Length == 0, "empty population rows");
                    Assert(host.EntitiesCount == 1, "empty population must take one page");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void AssertPagingTamperFails(string tamper, NativeCallStatus expected, string what)
        {
            using (FakeWorldHost host = new FakeWorldHost(PedPopulation(400)))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    host.EntitiesTamper = tamper;
                    EntityQueryV1 query = adapter.GetEntities(EntityKindV1.None);
                    AssertQueryFailure(query, expected, what);
                    Assert(host.EntitiesCount == 2,
                        what + ": both pages must be consumed before the failure is decided");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void PagingMalformedSecondPageRejectedNoPartials()
        {
            AssertPagingTamperFails("total-inconsistent-second-page",
                NativeCallStatus.BadState, "second page total change");
            AssertPagingTamperFails("missing-second-page",
                NativeCallStatus.BadState, "second page writes nothing while rows remain");
            using (FakeWorldHost host = new FakeWorldHost(PedPopulation(400)))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    host.HasEntitiesStatus = true;
                    host.EntitiesStatus = -18;
                    host.EntitiesStatusSecondPageOnly = true;
                    EntityQueryV1 query = adapter.GetEntities(EntityKindV1.None);
                    AssertQueryFailure(query, NativeCallStatus.NotReady,
                        "second page NotReady must discard the first page");
                    Assert(host.EntitiesCount == 2, "second page status call count");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void InvalidWireRecordsRejectedNoPartials()
        {
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok,
                        adapter.GetEntities(EntityKindV1.None).Status, "setup enumeration");
                    string[] tampers = new string[]
                    {
                        "bool-dead-2", "bool-frozen-2", "header-size", "header-version",
                        "kind-zero", "kind-nine", "status-field", "reserved",
                        "gender-three", "position-nan", "rotation-nan", "heading-inf",
                        "health-nan", "issuance-mismatch", "generation-mismatch",
                        "id-mismatch", "id-zero", "model-zero", "invehicle-without-vehicle"
                    };
                    for (int i = 0; i < tampers.Length; i++)
                    {
                        host.SnapshotTamper = tampers[i];
                        int before = host.SnapshotCount;
                        EntitySnapshotV1 snapshot = adapter.GetEntitySnapshot(ManagedGeneration, 5000UL);
                        AssertCleanSnapshotFailure(snapshot, ManagedGeneration, 5000UL,
                            NativeCallStatus.BadState, "tampered snapshot " + tampers[i]);
                        Assert(host.SnapshotCount == before + 1,
                            "tampered snapshot " + tampers[i] + " must reach the host once and be rejected");
                        EntityStateV1 state = adapter.GetEntityState(ManagedGeneration, 5000UL);
                        AssertCleanStateFailure(state, ManagedGeneration, 5000UL,
                            NativeCallStatus.BadState, "tampered state " + tampers[i]);
                    }
                    host.SnapshotTamper = null;
                    EntitySnapshotV1 recovered = adapter.GetEntitySnapshot(ManagedGeneration, 5000UL);
                    AssertStatus(NativeCallStatus.Ok, recovered.Status,
                        "adapter must recover after tampered records (no latched fault)");
                    Assert(recovered.Kind == EntityKindV1.Ped, "recovered snapshot payload");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void AssertQueryTamperFails(string tamper, EntityKindV1 kind,
            NativeCallStatus expected, string what)
        {
            WorldEntityNative[] population = new WorldEntityNative[]
            {
                MakePed(10), MakePed(11), MakePed(12), MakeVehicle(20)
            };
            using (FakeWorldHost host = new FakeWorldHost(population))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    host.EntitiesTamper = tamper;
                    EntityQueryV1 query = adapter.GetEntities(kind);
                    AssertQueryFailure(query, expected, what);
                    host.EntitiesTamper = null;
                    EntityQueryV1 recovered = adapter.GetEntities(kind);
                    AssertStatus(NativeCallStatus.Ok, recovered.Status, what + " recovery");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void QueryMalformedPagesRejectedNoPartials()
        {
            AssertQueryTamperFails("duplicate-second-row", EntityKindV1.Ped,
                NativeCallStatus.BadState, "duplicate row in page");
            AssertQueryTamperFails("bool-second-row", EntityKindV1.Ped,
                NativeCallStatus.BadState, "invalid bool in second row");
            AssertQueryTamperFails("header-second-row", EntityKindV1.Ped,
                NativeCallStatus.BadState, "invalid header in second row");
            AssertQueryTamperFails("wrong-kind", EntityKindV1.Ped,
                NativeCallStatus.BadState, "wrong-kind row for filter");
            AssertQueryTamperFails("reverse-page", EntityKindV1.Ped,
                NativeCallStatus.BadState, "descending ids in page");
            AssertQueryTamperFails("generation-mismatch-row", EntityKindV1.Ped,
                NativeCallStatus.BadState, "generation mismatch row");
            AssertQueryTamperFails("total-over", EntityKindV1.Ped,
                NativeCallStatus.BadState, "total above maximum");
            AssertQueryTamperFails("overclaim-written", EntityKindV1.Ped,
                NativeCallStatus.BadState, "written above page capacity");

            using (FakeWorldHost host = new FakeWorldHost(PedPopulation(400)))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok,
                        adapter.GetEntities(EntityKindV1.Ped).Status, "setup 400-row enumeration");
                    host.EntitiesTamper = "conflict-first-id";
                    EntityQueryV1 query = adapter.GetEntities(EntityKindV1.Ped);
                    AssertQueryFailure(query, NativeCallStatus.BadState,
                        "conflicting pre-existing issuance mapping");
                    host.EntitiesTamper = null;
                    EntitySnapshotV1 snapshot = adapter.GetEntitySnapshot(ManagedGeneration, 5000UL);
                    AssertStatus(NativeCallStatus.Ok, snapshot.Status,
                        "failed query must not restamp or corrupt existing mappings");
                    Assert(host.LastSnapshotRefId == 1000UL,
                        "original stamped wire id must survive the rejected query");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void WireStatusMapping()
        {
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok,
                        adapter.GetEntities(EntityKindV1.None).Status, "setup enumeration");
                    int[] raws = new int[]
                    {
                        -1, -2, -4, -5, -6, -7, -15, -17, -18, -19, -20, -21, 999, -3, 1
                    };
                    NativeCallStatus[] expected = new NativeCallStatus[]
                    {
                        NativeCallStatus.InvalidArgument, NativeCallStatus.NotFound,
                        NativeCallStatus.Bounds, NativeCallStatus.Fault,
                        NativeCallStatus.Unsupported, NativeCallStatus.BadState,
                        NativeCallStatus.BadVersion, NativeCallStatus.StaleRequest,
                        NativeCallStatus.NotReady, NativeCallStatus.LimitExceeded,
                        NativeCallStatus.SpawnBudgetExceeded, NativeCallStatus.StalledHit,
                        NativeCallStatus.BadState, NativeCallStatus.BadState,
                        NativeCallStatus.BadState
                    };
                    for (int i = 0; i < raws.Length; i++)
                    {
                        host.HasSnapshotStatus = true;
                        host.SnapshotStatus = raws[i];
                        EntitySnapshotV1 snapshot = adapter.GetEntitySnapshot(ManagedGeneration, 5000UL);
                        AssertCleanSnapshotFailure(snapshot, ManagedGeneration, 5000UL,
                            expected[i], "wire snapshot status " + raws[i]);
                    }
                    host.HasSnapshotStatus = false;

                    host.HasSnapshotStatus = true;
                    host.SnapshotStatus = -18;
                    EntityStateV1 state = adapter.GetEntityState(ManagedGeneration, 5000UL);
                    AssertCleanStateFailure(state, ManagedGeneration, 5000UL,
                        NativeCallStatus.NotReady, "wire state status -18");
                    host.HasSnapshotStatus = false;

                    host.ThrowOnSnapshot = true;
                    EntitySnapshotV1 faulted = adapter.GetEntitySnapshot(ManagedGeneration, 5000UL);
                    AssertCleanSnapshotFailure(faulted, ManagedGeneration, 5000UL,
                        NativeCallStatus.Fault, "throwing snapshot callback");
                    host.ThrowOnSnapshot = false;
                    AssertStatus(NativeCallStatus.Ok,
                        adapter.GetEntitySnapshot(ManagedGeneration, 5000UL).Status,
                        "snapshot recovery after fault");

                    host.HasEntitiesStatus = true;
                    host.EntitiesStatus = -4;
                    AssertQueryFailure(adapter.GetEntities(EntityKindV1.None),
                        NativeCallStatus.Bounds, "wire entities status -4");
                    host.HasEntitiesStatus = false;

                    EntityMutationV1 mutation = new EntityMutationV1(ManagedGeneration, 5000UL,
                        EntityMutationKindV1.SetPosition, new WorldPositionV1(1f, 2f, 3f), 0, 0, false);
                    host.HasMutateStatus = true;
                    host.MutateStatus = -17;
                    AssertStatus(NativeCallStatus.StaleRequest, adapter.MutateEntity(mutation),
                        "wire mutate status -17");
                    host.MutateStatus = 999;
                    AssertStatus(NativeCallStatus.BadState, adapter.MutateEntity(mutation),
                        "unknown wire mutate status");
                    host.HasMutateStatus = false;
                    host.ThrowOnMutate = true;
                    AssertStatus(NativeCallStatus.Fault, adapter.MutateEntity(mutation),
                        "throwing mutate callback");
                    host.ThrowOnMutate = false;
                }
                finally { SafeClose(adapter); }
            }
        }

        private static EntityMutationV1 MakeMutation(ulong generation, ulong issuance,
            EntityMutationKindV1 kind)
        {
            return new EntityMutationV1(generation, issuance, kind,
                new WorldPositionV1(1f, 2f, 3f), 0, 0, false);
        }

        private static void LocalInputValidationNoCallbacks()
        {
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok,
                        adapter.GetEntities(EntityKindV1.None).Status, "setup enumeration");

                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(0, 5000UL), 0, 5000UL,
                        NativeCallStatus.InvalidArgument, "snapshot zero generation");
                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(ManagedGeneration, 0),
                        ManagedGeneration, 0, NativeCallStatus.InvalidArgument, "snapshot zero issuance");
                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(WrongGeneration, 5000UL),
                        WrongGeneration, 5000UL, NativeCallStatus.StaleRequest, "snapshot foreign generation");
                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(ManagedGeneration, 424242UL),
                        ManagedGeneration, 424242UL, NativeCallStatus.StaleRequest,
                        "snapshot unknown issuance");
                    AssertCleanStateFailure(adapter.GetEntityState(0, 0), 0, 0,
                        NativeCallStatus.InvalidArgument, "state zero identity");
                    AssertCleanStateFailure(adapter.GetEntityState(WrongGeneration, 5000UL),
                        WrongGeneration, 5000UL, NativeCallStatus.StaleRequest, "state foreign generation");
                    AssertQueryFailure(adapter.GetEntities((EntityKindV1)99),
                        NativeCallStatus.InvalidArgument, "unknown query kind filter");
                    AssertQueryFailure(adapter.GetPlayerEntities(),
                        NativeCallStatus.Unsupported, "player query has no wire identity");
                    Assert(host.SnapshotCount == 0 && host.EntitiesCount == 1,
                        "local snapshot/query refusals must not call the host");

                    EntityMutationV1 mutation = MakeMutation(ManagedGeneration, 5000UL,
                        EntityMutationKindV1.SetPosition);
                    mutation.Version = 0;
                    AssertStatus(NativeCallStatus.InvalidArgument, adapter.MutateEntity(mutation),
                        "mutation version zero");
                    mutation = MakeMutation(ManagedGeneration, 5000UL, (EntityMutationKindV1)0);
                    AssertStatus(NativeCallStatus.InvalidArgument, adapter.MutateEntity(mutation),
                        "mutation kind zero");
                    mutation = MakeMutation(ManagedGeneration, 5000UL, (EntityMutationKindV1)99);
                    AssertStatus(NativeCallStatus.InvalidArgument, adapter.MutateEntity(mutation),
                        "mutation kind unknown");
                    mutation = MakeMutation(0, 5000UL, EntityMutationKindV1.SetPosition);
                    AssertStatus(NativeCallStatus.InvalidArgument, adapter.MutateEntity(mutation),
                        "mutation zero generation");
                    mutation = MakeMutation(ManagedGeneration, 0, EntityMutationKindV1.SetPosition);
                    AssertStatus(NativeCallStatus.InvalidArgument, adapter.MutateEntity(mutation),
                        "mutation zero issuance");
                    mutation = MakeMutation(WrongGeneration, 5000UL, EntityMutationKindV1.SetPosition);
                    AssertStatus(NativeCallStatus.StaleRequest, adapter.MutateEntity(mutation),
                        "mutation foreign generation");

                    mutation = MakeMutation(ManagedGeneration, 5000UL, EntityMutationKindV1.SetPosition);
                    mutation.Vector = new WorldPositionV1(float.NaN, 0, 0);
                    AssertStatus(NativeCallStatus.InvalidArgument, adapter.MutateEntity(mutation),
                        "mutation NaN position");
                    mutation = MakeMutation(ManagedGeneration, 5000UL, EntityMutationKindV1.SetRotation);
                    mutation.Vector = new WorldPositionV1(0, float.PositiveInfinity, 0);
                    AssertStatus(NativeCallStatus.InvalidArgument, adapter.MutateEntity(mutation),
                        "mutation infinite rotation");
                    mutation = MakeMutation(ManagedGeneration, 5000UL, EntityMutationKindV1.SetHealth);
                    mutation.Integer = -1;
                    AssertStatus(NativeCallStatus.InvalidArgument, adapter.MutateEntity(mutation),
                        "mutation negative health integer");
                    mutation = MakeMutation(ManagedGeneration, 5000UL, EntityMutationKindV1.SetModel);
                    mutation.ModelKey = 0;
                    AssertStatus(NativeCallStatus.InvalidArgument, adapter.MutateEntity(mutation),
                        "mutation zero model");
                    mutation = MakeMutation(ManagedGeneration, 5000UL, EntityMutationKindV1.TaskStandStill);
                    mutation.Integer = -5;
                    AssertStatus(NativeCallStatus.InvalidArgument, adapter.MutateEntity(mutation),
                        "mutation negative stand-still duration");

                    mutation = MakeMutation(ManagedGeneration, 424242UL, EntityMutationKindV1.SetPosition);
                    AssertStatus(NativeCallStatus.StaleRequest, adapter.MutateEntity(mutation),
                        "mutation unknown issuance");
                    mutation = MakeMutation(ManagedGeneration, 424242UL, EntityMutationKindV1.TaskWander);
                    AssertStatus(NativeCallStatus.StaleRequest, adapter.MutateEntity(mutation),
                        "task mutation resolves issuance before reporting Unsupported");
                    mutation = MakeMutation(ManagedGeneration, 5000UL, EntityMutationKindV1.TaskWander);
                    AssertStatus(NativeCallStatus.Unsupported, adapter.MutateEntity(mutation),
                        "task wander has no wire operation");
                    mutation = MakeMutation(ManagedGeneration, 5000UL, EntityMutationKindV1.TaskStandStill);
                    mutation.Integer = 1000;
                    AssertStatus(NativeCallStatus.Unsupported, adapter.MutateEntity(mutation),
                        "task stand-still has no wire operation");
                    mutation = MakeMutation(ManagedGeneration, 5000UL, EntityMutationKindV1.Kill);
                    AssertStatus(NativeCallStatus.Unsupported, adapter.MutateEntity(mutation),
                        "kill task has no wire operation and must not delete");

                    AssertStatus(NativeCallStatus.InvalidArgument,
                        adapter.DeleteEntity(ManagedGeneration, 5000UL, 0), "delete zero timeout");
                    AssertStatus(NativeCallStatus.InvalidArgument,
                        adapter.DeleteEntity(ManagedGeneration, 5000UL, 60001), "delete oversized timeout");
                    AssertStatus(NativeCallStatus.StaleRequest,
                        adapter.DeleteEntity(WrongGeneration, 5000UL, 1000), "delete foreign generation");
                    AssertStatus(NativeCallStatus.InvalidArgument,
                        adapter.DeleteEntity(ManagedGeneration, 0, 1000), "delete zero issuance");
                    AssertStatus(NativeCallStatus.StaleRequest,
                        adapter.SetColors(WrongGeneration, 5001UL, 1, 2), "colors foreign generation");
                    AssertStatus(NativeCallStatus.InvalidArgument,
                        adapter.SetColors(ManagedGeneration, 0, 1, 2), "colors zero issuance");

                    Assert(host.SnapshotCount == 0 && host.EntitiesCount == 1 && host.MutateCount == 0,
                        "every local refusal must happen without a host callback");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void AssertLastMutation(FakeWorldHost host, uint operation,
            uint value0, uint value1, uint value2, uint value3, ulong entityId, string what)
        {
            RecordedMutation mutation = host.LastMutation;
            Assert(mutation != null, what + ": a mutation must reach the host");
            Assert(mutation.Size == 64 && mutation.Version == 1 && mutation.Reserved == 0,
                what + ": wire mutation header/reserved");
            Assert(mutation.EntitySize == 32 && mutation.EntityVersion == 1,
                what + ": wire mutation entity header");
            Assert(mutation.Operation == operation, what + ": wire operation code");
            Assert(mutation.Value0 == value0 && mutation.Value1 == value1
                && mutation.Value2 == value2 && mutation.Value3 == value3,
                what + ": wire mutation values");
            Assert(mutation.EntityId == entityId
                && mutation.EntityGeneration == host.OpenedOwners[0].Generation,
                what + ": wire mutation entity identity");
        }

        private static void MutationMappingsAllEightWireOperations()
        {
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok,
                        adapter.GetEntities(EntityKindV1.None).Status, "setup enumeration");

                    EntityMutationV1 mutation = MakeMutation(ManagedGeneration, 5000UL,
                        EntityMutationKindV1.SetPosition);
                    mutation.Vector = new WorldPositionV1(1.5f, -2.5f, 3.25f);
                    AssertStatus(NativeCallStatus.Ok, adapter.MutateEntity(mutation), "set position");
                    AssertLastMutation(host, 1, FloatBits(1.5f), FloatBits(-2.5f), FloatBits(3.25f), 0,
                        10UL, "set position");
                    EntitySnapshotV1 ped = adapter.GetEntitySnapshot(ManagedGeneration, 5000UL);
                    Assert(ped.Position.X == 1.5f && ped.Position.Y == -2.5f && ped.Position.Z == 3.25f,
                        "position mutation must be applied by the host");

                    mutation = MakeMutation(ManagedGeneration, 5000UL, EntityMutationKindV1.SetRotation);
                    mutation.Vector = new WorldPositionV1(0.25f, 0.5f, 0.75f);
                    AssertStatus(NativeCallStatus.Ok, adapter.MutateEntity(mutation), "set rotation");
                    AssertLastMutation(host, 2, FloatBits(0.25f), FloatBits(0.5f), FloatBits(0.75f), 0,
                        10UL, "set rotation");
                    EntityStateV1 pedState = adapter.GetEntityState(ManagedGeneration, 5000UL);
                    Assert(pedState.RotationDegrees.X == 0.25f && pedState.RotationDegrees.Y == 0.5f
                        && pedState.RotationDegrees.Z == 0.75f, "rotation mutation must be applied");

                    mutation = MakeMutation(ManagedGeneration, 5000UL, EntityMutationKindV1.SetHealth);
                    mutation.Integer = 75;
                    AssertStatus(NativeCallStatus.Ok, adapter.MutateEntity(mutation), "set health");
                    AssertLastMutation(host, 3, FloatBits(75f), 0, 0, 0, 10UL, "set health");
                    pedState = adapter.GetEntityState(ManagedGeneration, 5000UL);
                    Assert(pedState.Health == 75, "health mutation must be applied");
                    int beforeRoundedHealth = host.MutateCount;
                    mutation.Integer = 16777217;
                    AssertStatus(NativeCallStatus.InvalidArgument, adapter.MutateEntity(mutation),
                        "health that cannot be represented exactly in the wire float");
                    Assert(host.MutateCount == beforeRoundedHealth,
                        "inexact health must not reach the host");

                    mutation = MakeMutation(ManagedGeneration, 5001UL, EntityMutationKindV1.SetModel);
                    mutation.ModelKey = 0x1122334455667788UL;
                    AssertStatus(NativeCallStatus.Ok, adapter.MutateEntity(mutation), "set model");
                    AssertLastMutation(host, 4, 0x55667788u, 0x11223344u, 0, 0, 20UL, "set model");
                    EntitySnapshotV1 vehicle = adapter.GetEntitySnapshot(ManagedGeneration, 5001UL);
                    Assert(vehicle.ModelKey == 0x1122334455667788UL, "model mutation must be applied");

                    mutation = MakeMutation(ManagedGeneration, 5001UL,
                        EntityMutationKindV1.SetEngineRunning);
                    mutation.Boolean = true;
                    AssertStatus(NativeCallStatus.Ok, adapter.MutateEntity(mutation), "set engine running");
                    AssertLastMutation(host, 5, 1, 0, 0, 0, 20UL, "set engine running");
                    EntityStateV1 vehicleState = adapter.GetEntityState(ManagedGeneration, 5001UL);
                    Assert(vehicleState.IsEngineRunning, "engine mutation must be applied");

                    AssertStatus(NativeCallStatus.Ok,
                        adapter.SetColors(ManagedGeneration, 5001UL, 11, 22), "set colors companion");
                    AssertLastMutation(host, 6, 11, 22, 0, 0, 20UL, "set colors");
                    vehicleState = adapter.GetEntityState(ManagedGeneration, 5001UL);
                    Assert(vehicleState.PrimaryColor == 11 && vehicleState.SecondaryColor == 22,
                        "colors mutation must be applied");

                    mutation = MakeMutation(ManagedGeneration, 5002UL,
                        EntityMutationKindV1.SetPhysicsActive);
                    mutation.Boolean = true;
                    AssertStatus(NativeCallStatus.Ok, adapter.MutateEntity(mutation), "set physics active");
                    AssertLastMutation(host, 7, 1, 0, 0, 0, 30UL, "set physics active");

                    int mutateCalls = host.MutateCount;
                    AssertStatus(NativeCallStatus.Ok,
                        adapter.DeleteEntity(ManagedGeneration, 5002UL, 1000), "delete object");
                    Assert(host.MutateCount == mutateCalls + 1, "delete must reach the host once");
                    AssertLastMutation(host, 8, 0, 0, 0, 0, 30UL, "delete");

                    int snapshotCalls = host.SnapshotCount;
                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(ManagedGeneration, 5002UL),
                        ManagedGeneration, 5002UL, NativeCallStatus.StaleRequest,
                        "deleted entity snapshot");
                    Assert(host.SnapshotCount == snapshotCalls,
                        "deleted mapping must be refused locally without a host call");
                    AssertStatus(NativeCallStatus.StaleRequest,
                        adapter.DeleteEntity(ManagedGeneration, 5002UL, 1000), "second delete");
                    Assert(host.MutateCount == mutateCalls + 1,
                        "second delete must not call the host again");
                    EntityQueryV1 objects = adapter.GetEntities(EntityKindV1.Object);
                    AssertStatus(NativeCallStatus.Ok, objects.Status, "objects after delete");
                    Assert(objects.Entities.Length == 0, "deleted object must be gone from the host");
                    RejectLegacyBackend legacy = new RejectLegacyBackend();
                    WorldServiceProxy proxy = new WorldServiceProxy(ManagedGeneration, legacy, adapter);
                    AssertStatus(NativeCallStatus.Unsupported, proxy.RequestModel(42, 1000).Status,
                        "V4 generation does not use legacy model acquisition");
                    AssertStatus(NativeCallStatus.Unsupported,
                        proxy.SpawnPed(42, new WorldPositionV1(), 0, 1000).Status,
                        "V4 generation cannot mint legacy ped issuances");
                    AssertStatus(NativeCallStatus.Unsupported,
                        proxy.SpawnVehicle(42, new WorldPositionV1(), 0, 1000).Status,
                        "V4 generation cannot mint legacy vehicle issuances");
                    Assert(legacy.Calls == 0, "V4 must isolate the legacy issuance namespace");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void ClosedAdmissionRefusesCallbacks()
        {
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok,
                        adapter.GetEntities(EntityKindV1.None).Status, "setup enumeration");
                    adapter.BeginClose();

                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(ManagedGeneration, 5000UL),
                        ManagedGeneration, 5000UL, NativeCallStatus.BadState, "closed snapshot");
                    AssertCleanStateFailure(adapter.GetEntityState(ManagedGeneration, 5000UL),
                        ManagedGeneration, 5000UL, NativeCallStatus.BadState, "closed state");
                    AssertQueryFailure(adapter.GetEntities(EntityKindV1.None),
                        NativeCallStatus.BadState, "closed entities");
                    AssertQueryFailure(adapter.GetPlayerEntities(),
                        NativeCallStatus.BadState, "closed player entities");
                    EntityMutationV1 mutation = MakeMutation(ManagedGeneration, 5000UL,
                        EntityMutationKindV1.SetPosition);
                    AssertStatus(NativeCallStatus.BadState, adapter.MutateEntity(mutation),
                        "closed mutate");
                    AssertStatus(NativeCallStatus.BadState,
                        adapter.SetColors(ManagedGeneration, 5001UL, 1, 2), "closed colors");
                    AssertStatus(NativeCallStatus.BadState,
                        adapter.DeleteEntity(ManagedGeneration, 5002UL, 1000), "closed delete");
                    Assert(host.SnapshotCount == 0 && host.EntitiesCount == 1 && host.MutateCount == 0
                        && host.CloseCount == 0,
                        "BeginClose admission must refuse every operation without a host callback");

                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(), "close after BeginClose");
                    Assert(host.CloseCount == 1, "close must call the host exactly once");
                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(ManagedGeneration, 5000UL),
                        ManagedGeneration, 5000UL, NativeCallStatus.BadState, "closed-after-close snapshot");
                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(), "repeated close");
                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(), "repeated close again");
                    adapter.Dispose();
                    Assert(host.CloseCount == 1, "repeated close/dispose must not call the host again");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void TryCloseBusyNonblockingRetryRepeated()
        {
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok,
                        adapter.GetEntities(EntityKindV1.None).Status, "setup enumeration");
                    host.ArmSnapshotBlock();

                    EntitySnapshotV1 blockedResult = new EntitySnapshotV1();
                    NativeCallStatus secondStatus = NativeCallStatus.Ok;
                    Exception threadError = null;
                    ManualResetEventSlim blockedDone = new ManualResetEventSlim(false);
                    ManualResetEventSlim secondDone = new ManualResetEventSlim(false);
                    ThreadStart blockedWork = delegate
                    {
                        try
                        {
                            blockedResult = adapter.GetEntitySnapshot(ManagedGeneration, 5000UL);
                        }
                        catch (Exception ex) { threadError = ex; }
                        finally { blockedDone.Set(); }
                    };
                    Thread blockedThread = new Thread(blockedWork);
                    blockedThread.Start();
                    Assert(host.SnapshotEntered.Wait(5000),
                        "blocked snapshot must enter the host callback");

                    Stopwatch watch = Stopwatch.StartNew();
                    NativeCallStatus busy = adapter.TryClose();
                    watch.Stop();
                    AssertStatus(NativeCallStatus.NotReady, busy, "busy TryClose");
                    Assert(watch.ElapsedMilliseconds < 3000,
                        "busy TryClose must be nonblocking, took " + watch.ElapsedMilliseconds + "ms");
                    Assert(host.CloseCount == 0, "busy TryClose must not call host Close");

                    ThreadStart secondWork = delegate
                    {
                        try
                        {
                            secondStatus = adapter.GetEntitySnapshot(ManagedGeneration, 5001UL).Status;
                        }
                        catch (Exception ex) { threadError = ex; }
                        finally { secondDone.Set(); }
                    };
                    Thread secondThread = new Thread(secondWork);
                    secondThread.Start();
                    Assert(secondDone.Wait(3000),
                        "post-close admission must refuse promptly instead of queueing behind the blocked call");
                    AssertStatus(NativeCallStatus.BadState, secondStatus,
                        "admission after BeginClose during active call");
                    Assert(host.SnapshotCount == 1,
                        "refused concurrent admission must not enter the host");
                    secondThread.Join(3000);

                    host.BlockSnapshot = false;
                    host.SnapshotRelease.Set();
                    Assert(blockedDone.Wait(5000), "blocked snapshot must finish after release");
                    blockedThread.Join(5000);
                    Assert(threadError == null, "worker thread error: " + threadError);
                    AssertStatus(NativeCallStatus.Ok, blockedResult.Status,
                        "call admitted before close must complete normally");

                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(), "TryClose retry after drain");
                    Assert(host.CloseCount == 1 && host.LastCloseOwnerId == host.OpenedOwners[0].Id,
                        "retry must close the exact owner once");
                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(), "repeated TryClose");
                    Assert(host.CloseCount == 1, "repeated TryClose must not call host Close again");
                    blockedDone.Dispose();
                    secondDone.Dispose();
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void ReentrantTryCloseFromCallbackNotReady()
        {
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Ok,
                        adapter.GetEntities(EntityKindV1.None).Status, "setup enumeration");
                    host.ReentrantAdapter = adapter;
                    host.ReenterTryCloseOnSnapshot = true;
                    EntitySnapshotV1 snapshot = adapter.GetEntitySnapshot(ManagedGeneration, 5000UL);
                    AssertStatus(NativeCallStatus.Ok, snapshot.Status,
                        "outer snapshot must complete despite the reentrant close attempt");
                    Assert(host.ReenterDone, "reentrant TryClose must run inside the callback");
                    AssertStatus(NativeCallStatus.NotReady, host.ReentrantTryCloseResult,
                        "reentrant TryClose");
                    Assert(host.CloseCount == 0, "reentrant TryClose must not close under the active call");
                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(),
                        "TryClose retry after the callback returns");
                    Assert(host.CloseCount == 1, "retry must close exactly once");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void CloseFailureRetries()
        {
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    host.HasCloseStatus = true;
                    host.CloseStatus = -18;
                    AssertStatus(NativeCallStatus.NotReady, adapter.TryClose(), "close NotReady");
                    Assert(host.CloseCount == 1, "failed close attempt count");
                    host.HasCloseStatus = false;
                    host.ThrowOnClose = true;
                    AssertStatus(NativeCallStatus.Fault, adapter.TryClose(), "throwing close");
                    Assert(host.CloseCount == 2, "throwing close attempt count");
                    host.ThrowOnClose = false;
                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(), "close retry succeeds");
                    Assert(host.CloseCount == 3, "successful close attempt count");
                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(), "repeated close after success");
                    Assert(host.CloseCount == 3, "no host call after successful close");
                }
                finally { SafeClose(adapter); }
            }

            // A host owner that is already gone (StaleReference) still
            // seals the adapter successfully.
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldCallbacks callbacks;
                HostWorldServiceAdapter adapter = CreateAdapter(host, ManagedGeneration, out callbacks);
                try
                {
                    host.ExpireAllOwners();
                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(),
                        "stale host owner must seal the adapter as Ok");
                    Assert(host.CloseCount == 1, "stale close attempt count");
                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(), "repeated stale close");
                    Assert(host.CloseCount == 1, "repeated stale close must not call again");
                }
                finally { SafeClose(adapter); }
            }
        }

        private static void CreationFailureGatesOperations()
        {
            // Zero managed generation: no host contact at all.
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldCallbacks callbacks = host.CaptureOrThrow();
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(0, callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.InvalidArgument, adapter.CreationStatus,
                        "zero-generation creation");
                    Assert(host.OpenCount == 0, "zero generation must not open an owner");
                    AssertQueryFailure(adapter.GetEntities(EntityKindV1.None),
                        NativeCallStatus.InvalidArgument, "zero-generation entities");
                    AssertQueryFailure(adapter.GetPlayerEntities(),
                        NativeCallStatus.InvalidArgument, "zero-generation player entities");
                    AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(999UL, 1UL), 999UL, 1UL,
                        NativeCallStatus.StaleRequest, "zero-generation foreign snapshot");
                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(), "zero-generation close");
                    Assert(host.CloseCount == 0, "zero-generation close must not call the host");
                }
                finally { SafeClose(adapter); }
            }

            // Null callbacks.
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(ManagedGeneration, null);
                try
                {
                    AssertStatus(NativeCallStatus.Unsupported, adapter.CreationStatus,
                        "null-callbacks creation");
                    Assert(host.OpenCount == 0, "null callbacks must not open an owner");
                    AssertQueryFailure(adapter.GetEntities(EntityKindV1.None),
                        NativeCallStatus.Unsupported, "null-callback entities");
                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(), "null-callback close");
                    Assert(host.CloseCount == 0, "null-callback close must not call the host");
                }
                finally { SafeClose(adapter); }
            }

            // Host refuses the open with each mapped flavour.
            int[] openRaws = new int[] { -6, 999, -18 };
            NativeCallStatus[] openExpected = new NativeCallStatus[]
            {
                NativeCallStatus.Unsupported, NativeCallStatus.BadState, NativeCallStatus.NotReady
            };
            for (int i = 0; i < openRaws.Length; i++)
            {
                using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
                {
                    host.HasOpenStatus = true;
                    host.OpenStatus = openRaws[i];
                    HostWorldCallbacks callbacks = host.CaptureOrThrow();
                    HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(ManagedGeneration, callbacks);
                    try
                    {
                        AssertStatus(openExpected[i], adapter.CreationStatus,
                            "open status " + openRaws[i] + " creation");
                        Assert(host.OpenCount == 1 && host.CloseCount == 0,
                            "refused open must not be cleaned up with a close");
                        AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(ManagedGeneration, 5000UL),
                            ManagedGeneration, 5000UL, openExpected[i], "refused-open snapshot");
                        AssertCleanStateFailure(adapter.GetEntityState(ManagedGeneration, 5000UL),
                            ManagedGeneration, 5000UL, openExpected[i], "refused-open state");
                        AssertQueryFailure(adapter.GetEntities(EntityKindV1.None),
                            openExpected[i], "refused-open entities");
                        AssertQueryFailure(adapter.GetPlayerEntities(),
                            openExpected[i], "refused-open player entities");
                        EntityMutationV1 mutation = MakeMutation(ManagedGeneration, 5000UL,
                            EntityMutationKindV1.SetPosition);
                        AssertStatus(openExpected[i], adapter.MutateEntity(mutation),
                            "refused-open mutate");
                        AssertStatus(openExpected[i],
                            adapter.SetColors(ManagedGeneration, 5000UL, 1, 2), "refused-open colors");
                        AssertStatus(openExpected[i],
                            adapter.DeleteEntity(ManagedGeneration, 5000UL, 1000), "refused-open delete");
                        Assert(host.SnapshotCount == 0 && host.EntitiesCount == 0
                            && host.MutateCount == 0, "refused-open operations must not call the host");
                        AssertStatus(NativeCallStatus.Ok, adapter.TryClose(), "refused-open close");
                        Assert(host.CloseCount == 0, "refused-open TryClose must not call host Close");
                    }
                    finally { SafeClose(adapter); }
                }
            }

            // Host reports success with a malformed owner record: the
            // adapter cleans up the returned identity when it has one.
            string[] malformed = new string[] { "zero-id", "zero-gen", "bad-size", "bad-version" };
            int[] cleanupCloses = new int[] { 0, 0, 1, 1 };
            for (int i = 0; i < malformed.Length; i++)
            {
                using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
                {
                    host.MalformOpenOwner = malformed[i];
                    HostWorldCallbacks callbacks = host.CaptureOrThrow();
                    HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(ManagedGeneration, callbacks);
                    try
                    {
                        AssertStatus(NativeCallStatus.BadState, adapter.CreationStatus,
                            "malformed owner " + malformed[i] + " creation");
                        Assert(host.CloseCount == cleanupCloses[i],
                            "malformed owner " + malformed[i] + " cleanup close count");
                        AssertCleanSnapshotFailure(adapter.GetEntitySnapshot(ManagedGeneration, 5000UL),
                            ManagedGeneration, 5000UL, NativeCallStatus.BadState,
                            "malformed owner snapshot");
                        Assert(host.SnapshotCount == 0, "malformed owner snapshot must not call the host");
                        AssertStatus(NativeCallStatus.Ok, adapter.TryClose(),
                            "malformed owner TryClose");
                        Assert(host.CloseCount == cleanupCloses[i],
                            "malformed owner TryClose must not close again");
                    }
                    finally { SafeClose(adapter); }
                }
            }

            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                host.MalformOpenOwner = "bad-size";
                host.HasCloseStatus = true;
                host.CloseStatus = -18;
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(
                    ManagedGeneration, host.CaptureOrThrow());
                try
                {
                    AssertStatus(NativeCallStatus.BadState, adapter.CreationStatus,
                        "malformed open preserves cleanup obligation");
                    Assert(host.CloseCount == 1, "initial cleanup attempted once");
                    AssertStatus(NativeCallStatus.NotReady, adapter.TryClose(),
                        "failed initial close remains retryable");
                    host.HasCloseStatus = false;
                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(),
                        "known owner cleanup eventually acknowledged");
                    Assert(host.CloseCount == 3, "close obligation retained across retries");
                }
                finally { SafeClose(adapter); }
            }

            // Throwing open, before and after writing an owner.
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                host.ThrowOnOpen = true;
                HostWorldCallbacks callbacks = host.CaptureOrThrow();
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(ManagedGeneration, callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Fault, adapter.CreationStatus, "throwing open creation");
                    Assert(host.CloseCount == 0, "throwing open without an owner must not close");
                    AssertQueryFailure(adapter.GetEntities(EntityKindV1.None),
                        NativeCallStatus.Fault, "throwing-open entities");
                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(), "throwing-open close");
                }
                finally { SafeClose(adapter); }
            }
            using (FakeWorldHost host = new FakeWorldHost(SmallPopulation()))
            {
                host.ThrowOnOpen = true;
                host.OpenThrowsAfterWrite = true;
                HostWorldCallbacks callbacks = host.CaptureOrThrow();
                HostWorldServiceAdapter adapter = new HostWorldServiceAdapter(ManagedGeneration, callbacks);
                try
                {
                    AssertStatus(NativeCallStatus.Fault, adapter.CreationStatus,
                        "open throwing after writing creation");
                    Assert(host.CloseCount == 1,
                        "adapter must best-effort close an owner the host may have registered");
                    AssertStatus(NativeCallStatus.Ok, adapter.TryClose(),
                        "open-after-write TryClose");
                    Assert(host.CloseCount == 1, "cleanup close must not repeat at TryClose");
                }
                finally { SafeClose(adapter); }
            }
        }

        // ----------------------------------------------------------------
        // Fake native host
        // ----------------------------------------------------------------

        private sealed class RejectLegacyBackend : IAsyncSpawnBackend
        {
            internal int Calls;
            private Exception Unexpected() { Calls++; return new InvalidOperationException("legacy backend entered"); }
            public bool IsAvailable { get { throw Unexpected(); } }
            public AsyncSpawnObservation Submit(AsyncSpawnSubmission value) { throw Unexpected(); }
            public ModelReadinessV1 GetModelReadiness(ulong value) { throw Unexpected(); }
            public AsyncSpawnObservation Poll(ulong value) { throw Unexpected(); }
            public AsyncSpawnObservation Cancel(ulong value) { throw Unexpected(); }
            public NativeCallStatus ReleaseModel(ulong value) { throw Unexpected(); }
            public NativeCallStatus PlaceEntity(ulong generation, ulong issuance, WorldPositionV1 position, float heading) { throw Unexpected(); }
            public NativeCallStatus DeleteEntity(ulong generation, ulong issuance, uint timeout) { throw Unexpected(); }
            public NativeCallStatus Close() { throw Unexpected(); }
        }

        private sealed class RecordedOwner
        {
            internal ulong Id;
            internal ulong Generation;
        }

        private sealed class RecordedQuery
        {
            internal uint Size;
            internal uint Version;
            internal uint Reserved;
            internal uint Kind;
            internal uint Offset;
            internal uint Capacity;
            internal uint BufferBytes;

            internal RecordedQuery(WorldQueryNative query, uint bufferBytes)
            {
                Size = query.Size;
                Version = query.Version;
                Reserved = query.Reserved;
                Kind = query.Kind;
                Offset = query.Offset;
                Capacity = query.Capacity;
                BufferBytes = bufferBytes;
            }
        }

        private sealed class RecordedMutation
        {
            internal uint Size;
            internal uint Version;
            internal uint Reserved;
            internal uint EntitySize;
            internal uint EntityVersion;
            internal ulong EntityId;
            internal ulong EntityGeneration;
            internal ulong EntityIssuance;
            internal uint Operation;
            internal uint Value0;
            internal uint Value1;
            internal uint Value2;
            internal uint Value3;
        }

        private sealed class FakeWorldHost : IDisposable
        {
            [UnmanagedFunctionPointer(CallingConvention.Winapi)]
            private delegate int AltOpenDelegate(IntPtr context, ref WorldOwnerNative owner);

            [UnmanagedFunctionPointer(CallingConvention.Winapi)]
            private delegate int AltSnapshotDelegate(IntPtr context, ref WorldOwnerNative owner,
                ref WorldEntityRefNative entity, ref WorldEntityNative output);

            [UnmanagedFunctionPointer(CallingConvention.Winapi)]
            private delegate int AltEntitiesDelegate(IntPtr context, ref WorldOwnerNative owner,
                ref WorldQueryNative query, IntPtr buffer, uint bufferBytes,
                ref uint outTotal, ref uint outWritten);

            [UnmanagedFunctionPointer(CallingConvention.Winapi)]
            private delegate int AltMutateDelegate(IntPtr context, ref WorldOwnerNative owner,
                ref WorldMutationNative mutation);

            [UnmanagedFunctionPointer(CallingConvention.Winapi)]
            private delegate int AltCloseDelegate(IntPtr context, ref WorldOwnerNative owner);

            private sealed class OwnerState
            {
                internal ulong Generation;
                internal readonly Dictionary<ulong, WorldEntityNative> ById =
                    new Dictionary<ulong, WorldEntityNative>();
                internal readonly List<ulong> OrderedIds = new List<ulong>();
            }

            private IntPtr _table;
            private readonly IntPtr _contextBlock;
            private readonly bool _alt;
            private readonly List<WorldEntityNative> _template;
            private readonly Dictionary<ulong, OwnerState> _owners =
                new Dictionary<ulong, OwnerState>();
            private ulong _nextOwnerId = 100UL;
            private ulong _nextOwnerGeneration = 9000UL;

            // Rooted delegates: these fields keep every thunk alive for
            // as long as any table built from them can be captured.
            private WorldOpenV1Delegate _openDelegate;
            private WorldSnapshotV1Delegate _snapshotDelegate;
            private WorldEntitiesV1Delegate _entitiesDelegate;
            private WorldMutateV1Delegate _mutateDelegate;
            private WorldCloseV1Delegate _closeDelegate;
            private AltOpenDelegate _altOpenDelegate;
            private AltSnapshotDelegate _altSnapshotDelegate;
            private AltEntitiesDelegate _altEntitiesDelegate;
            private AltMutateDelegate _altMutateDelegate;
            private AltCloseDelegate _altCloseDelegate;

            internal int OpenCount;
            internal int CloseCount;
            internal int SnapshotCount;
            internal int EntitiesCount;
            internal int MutateCount;
            internal IntPtr LastContext;
            internal ulong LastCloseOwnerId;
            internal ulong LastCloseOwnerGeneration;
            internal ulong LastSnapshotOwnerId;
            internal ulong LastSnapshotRefId;
            internal ulong LastSnapshotRefGeneration;
            internal ulong LastSnapshotRefIssuance;
            internal ulong LastEntitiesOwnerId;
            internal readonly List<RecordedOwner> OpenedOwners = new List<RecordedOwner>();
            internal readonly List<RecordedQuery> Queries = new List<RecordedQuery>();
            internal RecordedMutation LastMutation;

            internal bool HasOpenStatus;
            internal int OpenStatus;
            internal bool ThrowOnOpen;
            internal bool OpenThrowsAfterWrite;
            internal string MalformOpenOwner;
            internal bool HasSnapshotStatus;
            internal int SnapshotStatus;
            internal bool HasVehicleSnapshotStatus;
            internal int VehicleSnapshotStatus;
            internal bool ThrowOnSnapshot;
            internal bool HasEntitiesStatus;
            internal bool ViseQueries;
            internal int EntitiesStatus;
            internal bool EntitiesStatusSecondPageOnly;
            internal bool HasMutateStatus;
            internal int MutateStatus;
            internal bool ThrowOnMutate;
            internal bool HasCloseStatus;
            internal int CloseStatus;
            internal bool ThrowOnClose;
            internal string SnapshotTamper;
            internal string EntitiesTamper;
            internal bool BlockSnapshot;
            internal ManualResetEventSlim SnapshotEntered;
            internal ManualResetEventSlim SnapshotRelease;
            internal HostWorldServiceAdapter ReentrantAdapter;
            internal bool ReenterTryCloseOnSnapshot;
            internal bool ReenterDone;
            internal NativeCallStatus ReentrantTryCloseResult;

            internal FakeWorldHost(WorldEntityNative[] population)
                : this(false, population)
            {
            }

            internal FakeWorldHost(bool altDelegates, WorldEntityNative[] population)
            {
                _alt = altDelegates;
                _template = new List<WorldEntityNative>();
                if (population != null) _template.AddRange(population);
                _template.Sort(delegate(WorldEntityNative a, WorldEntityNative b)
                {
                    return a.Id.CompareTo(b.Id);
                });
                _table = Marshal.AllocHGlobal(264);
                _contextBlock = Marshal.AllocHGlobal(8);
                try
                {
                    Marshal.Copy(new byte[264], 0, _table, 264);
                    Marshal.WriteInt32(_table, 0, 1);
                    Marshal.WriteInt32(_table, 4, 264);
                    Marshal.WriteIntPtr(_contextBlock, 0, new IntPtr(48879));
                    _openDelegate = new WorldOpenV1Delegate(OnOpen);
                    _snapshotDelegate = new WorldSnapshotV1Delegate(OnSnapshot);
                    _entitiesDelegate = new WorldEntitiesV1Delegate(OnEntities);
                    _mutateDelegate = new WorldMutateV1Delegate(OnMutate);
                    _closeDelegate = new WorldCloseV1Delegate(OnClose);
                    _altOpenDelegate = new AltOpenDelegate(OnOpen);
                    _altSnapshotDelegate = new AltSnapshotDelegate(OnSnapshot);
                    _altEntitiesDelegate = new AltEntitiesDelegate(OnEntities);
                    _altMutateDelegate = new AltMutateDelegate(OnMutate);
                    _altCloseDelegate = new AltCloseDelegate(OnClose);
                    WriteValidWorldTail();
                }
                catch
                {
                    Dispose();
                    throw;
                }
            }

            internal IntPtr Table { get { return _table; } }
            internal IntPtr ContextBlock { get { return _contextBlock; } }

            internal void WriteValidWorldTail()
            {
                Marshal.WriteInt32(_table, 208, 1);
                Marshal.WriteInt32(_table, 212, 264);
                Marshal.WriteIntPtr(_table, 216, _contextBlock);
                if (_alt)
                {
                    Marshal.WriteIntPtr(_table, 224, Marshal.GetFunctionPointerForDelegate(_altOpenDelegate));
                    Marshal.WriteIntPtr(_table, 232, Marshal.GetFunctionPointerForDelegate(_altSnapshotDelegate));
                    Marshal.WriteIntPtr(_table, 240, Marshal.GetFunctionPointerForDelegate(_altEntitiesDelegate));
                    Marshal.WriteIntPtr(_table, 248, Marshal.GetFunctionPointerForDelegate(_altMutateDelegate));
                    Marshal.WriteIntPtr(_table, 256, Marshal.GetFunctionPointerForDelegate(_altCloseDelegate));
                }
                else
                {
                    Marshal.WriteIntPtr(_table, 224, Marshal.GetFunctionPointerForDelegate(_openDelegate));
                    Marshal.WriteIntPtr(_table, 232, Marshal.GetFunctionPointerForDelegate(_snapshotDelegate));
                    Marshal.WriteIntPtr(_table, 240, Marshal.GetFunctionPointerForDelegate(_entitiesDelegate));
                    Marshal.WriteIntPtr(_table, 248, Marshal.GetFunctionPointerForDelegate(_mutateDelegate));
                    Marshal.WriteIntPtr(_table, 256, Marshal.GetFunctionPointerForDelegate(_closeDelegate));
                }
            }

            internal HostWorldCallbacks CaptureOrThrow()
            {
                HostWorldCallbacks callbacks;
                if (!HostWorldCallbacks.TryCapture(_table, HostWorldCallbacks.RequiredPrefixSize, out callbacks))
                {
                    throw new InvalidOperationException("fake host table rejected by TryCapture");
                }
                return callbacks;
            }

            internal void ArmSnapshotBlock()
            {
                SnapshotEntered = new ManualResetEventSlim(false);
                SnapshotRelease = new ManualResetEventSlim(false);
                BlockSnapshot = true;
            }

            internal void ExpireAllOwners()
            {
                _owners.Clear();
            }

            public void Dispose()
            {
                if (_table != IntPtr.Zero)
                {
                    Marshal.FreeHGlobal(_table);
                    _table = IntPtr.Zero;
                    if (_contextBlock != IntPtr.Zero) Marshal.FreeHGlobal(_contextBlock);
                }
                if (SnapshotEntered != null) { SnapshotEntered.Dispose(); SnapshotEntered = null; }
                if (SnapshotRelease != null) { SnapshotRelease.Dispose(); SnapshotRelease = null; }
            }

            private bool ContextOk(IntPtr context)
            {
                LastContext = context;
                return context == _contextBlock;
            }

            private int ValidateOwner(WorldOwnerNative owner, out OwnerState state)
            {
                state = null;
                if (owner.Size != WorldOwnerNative.ByteSize || owner.Version != WorldOwnerNative.RecordVersion)
                {
                    return -15;
                }
                OwnerState found;
                if (!_owners.TryGetValue(owner.Id, out found) || found.Generation != owner.Generation)
                {
                    return -17;
                }
                state = found;
                return 0;
            }

            private int OnOpen(IntPtr context, ref WorldOwnerNative owner)
            {
                Interlocked.Increment(ref OpenCount);
                if (!ContextOk(context)) return -5;
                if (ThrowOnOpen && !OpenThrowsAfterWrite)
                {
                    throw new InvalidOperationException("synthetic open fault");
                }
                if (HasOpenStatus)
                {
                    owner.Size = WorldOwnerNative.ByteSize;
                    owner.Version = WorldOwnerNative.RecordVersion;
                    owner.Id = 999UL;
                    owner.Generation = 999UL;
                    return OpenStatus;
                }
                ulong ownerId = _nextOwnerId++;
                ulong generation = _nextOwnerGeneration++;
                OwnerState state = new OwnerState();
                state.Generation = generation;
                Dictionary<ulong, ulong> issuanceById = new Dictionary<ulong, ulong>();
                for (int i = 0; i < _template.Count; i++)
                {
                    issuanceById[_template[i].Id] = (ulong)(5000 + i);
                }
                for (int i = 0; i < _template.Count; i++)
                {
                    WorldEntityNative stamped = _template[i];
                    stamped.Generation = generation;
                    stamped.Issuance = issuanceById[stamped.Id];
                    if (stamped.VehicleId != 0)
                    {
                        stamped.VehicleGeneration = generation;
                        ulong vehicleIssuance;
                        stamped.VehicleIssuance = issuanceById.TryGetValue(stamped.VehicleId,
                            out vehicleIssuance) ? vehicleIssuance : 9999UL;
                    }
                    state.ById[stamped.Id] = stamped;
                    state.OrderedIds.Add(stamped.Id);
                }
                _owners[ownerId] = state;
                RecordedOwner recorded = new RecordedOwner();
                recorded.Id = ownerId;
                recorded.Generation = generation;
                OpenedOwners.Add(recorded);

                owner = WorldOwnerNative.Initialized();
                owner.Id = ownerId;
                owner.Generation = generation;
                if (MalformOpenOwner == "zero-id") owner.Id = 0;
                else if (MalformOpenOwner == "zero-gen") owner.Generation = 0;
                else if (MalformOpenOwner == "bad-size") owner.Size = 1;
                else if (MalformOpenOwner == "bad-version") owner.Version = 2;

                if (ThrowOnOpen && OpenThrowsAfterWrite)
                {
                    throw new InvalidOperationException("synthetic open fault after registering");
                }
                return 0;
            }

            private int OnSnapshot(IntPtr context, ref WorldOwnerNative owner,
                ref WorldEntityRefNative entity, ref WorldEntityNative output)
            {
                Interlocked.Increment(ref SnapshotCount);
                if (!ContextOk(context)) return -5;
                LastSnapshotOwnerId = owner.Id;
                LastSnapshotRefId = entity.Id;
                LastSnapshotRefGeneration = entity.Generation;
                LastSnapshotRefIssuance = entity.Issuance;
                OwnerState state;
                int ownerStatus = ValidateOwner(owner, out state);
                if (ownerStatus != 0) return ownerStatus;
                if (entity.Size != 32 || entity.Version != 1) return -15;
                if (output.Size != 184 || output.Version != (ViseQueries ? 2u : 1u)) return -15;
                WorldEntityNative stored;
                if (!state.ById.TryGetValue(entity.Id, out stored)) return -17;
                if (entity.Generation != state.Generation
                    || stored.Generation != entity.Generation
                    || stored.Issuance != entity.Issuance)
                {
                    return -17;
                }
                if (ReenterTryCloseOnSnapshot && !ReenterDone && ReentrantAdapter != null)
                {
                    ReenterDone = true;
                    ReentrantTryCloseResult = ReentrantAdapter.TryClose();
                }
                if (BlockSnapshot)
                {
                    SnapshotEntered.Set();
                    SnapshotRelease.Wait(10000);
                }
                if (ThrowOnSnapshot) throw new InvalidOperationException("synthetic snapshot fault");
                if (stored.Kind == 2 && HasVehicleSnapshotStatus) return VehicleSnapshotStatus;
                if (HasSnapshotStatus) return SnapshotStatus;

                WorldEntityNative result = stored;
                string tamper = SnapshotTamper;
                if (tamper == "bool-dead-2") result.IsDead = 2;
                else if (tamper == "bool-frozen-2") result.Frozen = 2;
                else if (tamper == "header-size") result.Size = 183;
                else if (tamper == "header-version") result.Version = 2;
                else if (tamper == "kind-zero") result.Kind = 0;
                else if (tamper == "kind-nine") result.Kind = 9;
                else if (tamper == "status-field") result.Status = -2;
                else if (tamper == "reserved") result.Reserved = 1;
                else if (tamper == "gender-three") result.PedGender = 3;
                else if (tamper == "position-nan") result.PositionX = float.NaN;
                else if (tamper == "rotation-nan") result.RotationX = float.NaN;
                else if (tamper == "heading-inf") result.Heading = float.PositiveInfinity;
                else if (tamper == "health-nan") result.Health = float.NaN;
                else if (tamper == "issuance-mismatch") result.Issuance++;
                else if (tamper == "generation-mismatch") result.Generation++;
                else if (tamper == "id-mismatch") result.Id++;
                else if (tamper == "id-zero") result.Id = 0;
                else if (tamper == "model-zero") result.ModelHash = 0;
                else if (tamper == "invehicle-without-vehicle") result.InVehicle = 1;
                else if (tamper == "vehicle-kind-ped" && result.Kind == 2) result.Kind = 1;
                TamperViseRow(ref result, tamper);
                output = result;
                return 0;
            }

            private int OnEntities(IntPtr context, ref WorldOwnerNative owner,
                ref WorldQueryNative query, IntPtr buffer, uint bufferBytes,
                ref uint outTotal, ref uint outWritten)
            {
                Interlocked.Increment(ref EntitiesCount);
                if (!ContextOk(context)) return -5;
                LastEntitiesOwnerId = owner.Id;
                Queries.Add(new RecordedQuery(query, bufferBytes));
                OwnerState state;
                int ownerStatus = ValidateOwner(owner, out state);
                if (ownerStatus != 0) return ownerStatus;
                if (query.Size != 24 || query.Version != (ViseQueries ? 2u : 1u) || query.Reserved != 0)
                {
                    return -15;
                }
                if (query.Capacity > 356 || bufferBytes > 65536
                    || bufferBytes < query.Capacity * WorldEntityNative.ByteSize)
                {
                    return -4;
                }
                if (query.Capacity != 0 && (Marshal.ReadInt32(buffer) != 184
                    || Marshal.ReadInt32(buffer, 4) != (ViseQueries ? 2 : 1)))
                {
                    return -15;
                }
                if (HasEntitiesStatus
                    && (!EntitiesStatusSecondPageOnly || query.Offset > 0))
                {
                    return EntitiesStatus;
                }

                List<WorldEntityNative> filtered = new List<WorldEntityNative>();
                for (int i = 0; i < state.OrderedIds.Count; i++)
                {
                    WorldEntityNative stored = state.ById[state.OrderedIds[i]];
                    if (query.Kind == 0 || stored.Kind == query.Kind) filtered.Add(stored);
                }
                List<WorldEntityNative> page = new List<WorldEntityNative>();
                if (query.Offset <= (uint)filtered.Count)
                {
                    for (uint index = query.Offset; index < (uint)filtered.Count
                        && page.Count < query.Capacity; index++)
                    {
                        page.Add(filtered[(int)index]);
                    }
                }
                string tamper = EntitiesTamper;
                if (tamper == "missing-second-page" && query.Offset > 0) page.Clear();
                if (tamper == "reverse-page") page.Reverse();

                uint total = (uint)filtered.Count;
                if (tamper == "total-over") total = 4097;
                else if (tamper == "total-inconsistent-second-page" && query.Offset > 0) total++;

                for (int i = 0; i < page.Count; i++)
                {
                    WorldEntityNative row = page[i];
                    if (tamper == "duplicate-second-row" && i == 1) row = page[0];
                    else if (tamper == "bool-second-row" && i == 1) row.IsDead = 2;
                    else if (tamper == "header-second-row" && i == 1) row.Size = 0;
                    else if (tamper == "wrong-kind") row.Kind = row.Kind == 1 ? 2u : 1u;
                    else if (tamper == "generation-mismatch-row") row.Generation++;
                    else if (tamper == "conflict-first-id" && i == 0) row.Id = 9UL;
                    TamperViseRow(ref row, tamper);
                    Marshal.StructureToPtr(row,
                        IntPtr.Add(buffer, i * (int)WorldEntityNative.ByteSize), false);
                }
                outTotal = total;
                outWritten = tamper == "overclaim-written"
                    ? query.Capacity + 1 : (uint)page.Count;
                return 0;
            }

            private static void TamperViseRow(ref WorldEntityNative row, string tamper)
            {
                if (tamper == "vise-size") row.Size = 183;
                else if (tamper == "vise-v1") row.Version = 1;
                else if (tamper == "vise-marker-zero") row.Reserved = 0;
                else if (tamper == "vise-marker-three") row.Reserved = 3;
                else if (tamper == "vise-model-zero") row.ModelHash = 0;
                else if (tamper == "vise-rotation-nan") row.RotationY = float.NaN;
                else if (tamper == "vise-health-fractional") row.Health = 80.5f;
                else if (tamper == "vise-speed-negative") row.VehicleSpeed = -1f;
                else if (tamper == "vise-max-health") row.MaxHealth = 100f;
                else if (tamper == "vise-ped-gender") row.PedGender = 1;
                else if (tamper == "vise-vehicle-relation") row.VehicleId = 20;
                else if (tamper == "vise-issuance-high-bit") row.Issuance |= 1UL << 63;
            }

            private int OnMutate(IntPtr context, ref WorldOwnerNative owner,
                ref WorldMutationNative mutation)
            {
                Interlocked.Increment(ref MutateCount);
                if (!ContextOk(context)) return -5;
                RecordedMutation recorded = new RecordedMutation();
                recorded.Size = mutation.Size;
                recorded.Version = mutation.Version;
                recorded.Reserved = mutation.Reserved;
                recorded.EntitySize = mutation.Entity.Size;
                recorded.EntityVersion = mutation.Entity.Version;
                recorded.EntityId = mutation.Entity.Id;
                recorded.EntityGeneration = mutation.Entity.Generation;
                recorded.EntityIssuance = mutation.Entity.Issuance;
                recorded.Operation = mutation.Operation;
                recorded.Value0 = mutation.Value0;
                recorded.Value1 = mutation.Value1;
                recorded.Value2 = mutation.Value2;
                recorded.Value3 = mutation.Value3;
                LastMutation = recorded;

                OwnerState state;
                int ownerStatus = ValidateOwner(owner, out state);
                if (ownerStatus != 0) return ownerStatus;
                WorldEntityNative stored;
                if (!state.ById.TryGetValue(mutation.Entity.Id, out stored)) return -17;
                if (mutation.Entity.Generation != state.Generation
                    || stored.Generation != mutation.Entity.Generation
                    || stored.Issuance != mutation.Entity.Issuance)
                {
                    return -17;
                }
                if (ThrowOnMutate) throw new InvalidOperationException("synthetic mutate fault");
                if (HasMutateStatus) return MutateStatus;

                if (mutation.Operation == 8)
                {
                    state.ById.Remove(stored.Id);
                    state.OrderedIds.Remove(stored.Id);
                    if (stored.Kind == 2)
                    {
                        for (int i = 0; i < state.OrderedIds.Count; i++)
                        {
                            ulong pedId = state.OrderedIds[i];
                            WorldEntityNative ped = state.ById[pedId];
                            if (ped.Kind == 1 && ped.VehicleId == stored.Id)
                            {
                                ped.InVehicle = 0;
                                ped.VehicleId = 0;
                                ped.VehicleGeneration = 0;
                                ped.VehicleIssuance = 0;
                                state.ById[pedId] = ped;
                            }
                        }
                    }
                    return 0;
                }
                if (mutation.Operation == 1)
                {
                    stored.PositionX = BitsFloat(mutation.Value0);
                    stored.PositionY = BitsFloat(mutation.Value1);
                    stored.PositionZ = BitsFloat(mutation.Value2);
                }
                else if (mutation.Operation == 2)
                {
                    stored.RotationX = BitsFloat(mutation.Value0);
                    stored.RotationY = BitsFloat(mutation.Value1);
                    stored.RotationZ = BitsFloat(mutation.Value2);
                }
                else if (mutation.Operation == 3) stored.Health = BitsFloat(mutation.Value0);
                else if (mutation.Operation == 4)
                {
                    stored.ModelHash = mutation.Value0 | ((ulong)mutation.Value1 << 32);
                }
                else if (mutation.Operation == 5) stored.VehicleEngineRunning = mutation.Value0;
                else if (mutation.Operation == 6)
                {
                    stored.VehiclePrimaryColor = mutation.Value0;
                    stored.VehicleSecondaryColor = mutation.Value1;
                }
                else if (mutation.Operation == 7) stored.ObjectPhysicsActive = mutation.Value0;
                state.ById[stored.Id] = stored;
                return 0;
            }

            private int OnClose(IntPtr context, ref WorldOwnerNative owner)
            {
                Interlocked.Increment(ref CloseCount);
                if (!ContextOk(context)) return -5;
                LastCloseOwnerId = owner.Id;
                LastCloseOwnerGeneration = owner.Generation;
                if (ThrowOnClose) throw new InvalidOperationException("synthetic close fault");
                if (HasCloseStatus) return CloseStatus;
                OwnerState state;
                int ownerStatus = ValidateOwner(owner, out state);
                if (ownerStatus != 0) return ownerStatus;
                _owners.Remove(owner.Id);
                return 0;
            }
        }

        private sealed class RecordedLiveCall
        {
            internal uint WordCount;
            internal uint PayloadLength;
            internal ulong[] Words;
            internal bool CtxOk;
        }

        // Fake V5 facade host (ops 30..35) on a separate 288-byte block.
        // Output words are written only on an Ok transport status; op32
        // always echoes kind/model and zeroes [6..12] unless Ready.
        private sealed class FakeLiveFacadeHost : IDisposable
        {
            private sealed class LiveTicket
            {
                internal ulong Id;
                internal ulong Model;
                internal ulong Owner;
                internal uint Kind;
                internal bool CancelQuiescent;
                internal bool Deleted;
            }

            private readonly object _gate = new object();
            private readonly IntPtr _block;
            private readonly IntPtr _ctxBlock;
            private readonly FacadeCallbackV1Delegate _delegate;
            private readonly Dictionary<ulong, LiveTicket> _tickets = new Dictionary<ulong, LiveTicket>();
            private readonly RecordedLiveCall[] _last = new RecordedLiveCall[36];
            private readonly int[] _counts = new int[36];
            private readonly HashSet<ulong> _openedOwners = new HashSet<ulong>();
            private ulong _nextTicket = 0x100000000UL;
            private RequestStateV1? _terminalState;
            private NativeCallStatus _terminalStatus;
            private ulong _terminalFlags;
            internal int PendingPollsRemaining, CancelNotReadyRemaining, DeleteNotReadyRemaining, CloseNotReadyRemaining;
            internal int OpenStatus, PollStatus, DeleteStatus, CloseStatus;
            internal bool LoseSubmitReply, CancelDeletesEntity;
            internal ulong LastIssuedTicket;
            internal ulong ReadyHandleLow = 0x1122334455667788UL, ReadyHandleHigh = 0x99AABBCCDDEEFF00UL;
            internal int ReadyHealth = 173;
            internal float ReadyX = 2f, ReadyY = -3f, ReadyZ = 4f, ReadyHeading = 123.5f;
            internal FakeLiveFacadeHost()
            {
                _block = Marshal.AllocHGlobal(288);
                _ctxBlock = Marshal.AllocHGlobal(8);
                try
                {
                    Marshal.Copy(new byte[288], 0, _block, 288);
                    _delegate = new FacadeCallbackV1Delegate(OnFacade);
                    Marshal.WriteInt32(_block, 264, 1);
                    Marshal.WriteInt32(_block, 268, 288);
                    Marshal.WriteIntPtr(_block, 272, _ctxBlock);
                    Marshal.WriteIntPtr(_block, 280, Marshal.GetFunctionPointerForDelegate(_delegate));
                }
                catch { Dispose(); throw; }
            }
            internal HostFacadeCallbacks CaptureOrThrow()
            {
                HostFacadeCallbacks callbacks;
                if (!HostFacadeCallbacks.TryCapture(_block, HostFacadeCallbacks.RequiredPrefixSize, out callbacks))
                    throw new InvalidOperationException("live fake rejected by TryCapture");
                return callbacks;
            }
            internal int CountOp(uint operation) { lock (_gate) { return _counts[operation]; } }
            internal RecordedLiveCall LastCallFor(uint operation) { lock (_gate) { return _last[operation]; } }
            internal void SetTerminalReceipt(RequestStateV1 state, NativeCallStatus status, bool retained,
                bool started = true)
            {
                _terminalState = state;
                _terminalStatus = status;
                _terminalFlags = (started ? 1UL : 0) | (retained ? 2UL : 0);
            }
            public void Dispose()
            {
                if (_block != IntPtr.Zero) Marshal.FreeHGlobal(_block);
                if (_ctxBlock != IntPtr.Zero) Marshal.FreeHGlobal(_ctxBlock);
                GC.KeepAlive(_delegate);
            }
            private static ulong SignExtended(int status) { return unchecked((ulong)(long)status); }
            private int OnFacade(IntPtr context, uint operation, IntPtr words, uint wordCount, IntPtr payload, uint payloadLength)
            {
                if (wordCount != 16 || payload != IntPtr.Zero || payloadLength != 0)
                    return (int)NativeCallStatus.InvalidArgument;
                ulong[] input = new ulong[16];
                for (int i = 0; i < input.Length; i++)
                    input[i] = unchecked((ulong)Marshal.ReadInt64(words, i * sizeof(ulong)));
                ulong[] output = new ulong[16];
                int status;
                lock (_gate)
                {
                    if (operation >= _counts.Length) return (int)NativeCallStatus.Unsupported;
                    _counts[operation]++;
                    _last[operation] = new RecordedLiveCall { WordCount = wordCount,
                        PayloadLength = payloadLength, CtxOk = context == _ctxBlock, Words = input };
                    if (context != _ctxBlock) return (int)NativeCallStatus.Fault;
                    status = DispatchLocked(operation, input, output);
                }
                if (status == (int)NativeCallStatus.Ok)
                {
                    for (int i = 0; i < output.Length; i++)
                        Marshal.WriteInt64(words, i * sizeof(ulong), unchecked((long)output[i]));
                }
                return status;
            }
            private bool TryFindTicket(ulong[] input, out LiveTicket ticket)
            {
                ticket = null;
                LiveTicket found;
                if (!_openedOwners.Contains(input[15]) || !_tickets.TryGetValue(input[0], out found)
                    || found.Owner != input[15]) return false;
                ticket = found;
                return true;
            }
            private int DispatchLocked(uint operation, ulong[] input, ulong[] output)
            {
                output[15] = input[15];
                switch (operation)
                {
                    case 30:
                        if (OpenStatus != 0) return OpenStatus;
                        _openedOwners.Add(input[15]);
                        output[0] = 1UL;
                        return 0;
                    case 31:
                        if (!_openedOwners.Contains(input[15])) return (int)NativeCallStatus.StaleRequest;
                        LastIssuedTicket = ++_nextTicket;
                        LiveTicket ticket = new LiveTicket { Id = LastIssuedTicket,
                            Kind = (uint)input[0], Model = input[1], Owner = input[15] };
                        _tickets.Add(ticket.Id, ticket);
                        output[0] = ticket.Id;
                        return LoseSubmitReply ? (int)NativeCallStatus.Fault : 0;
                    case 32:
                        if (PollStatus != 0) return PollStatus;
                        LiveTicket found;
                        if (!TryFindTicket(input, out found)) return (int)NativeCallStatus.StaleRequest;
                        output[0] = found.Id;
                        output[3] = 1;
                        output[4] = found.Kind;
                        output[5] = found.Model;
                        if (found.Deleted) return (int)NativeCallStatus.StaleRequest;
                        if (_terminalState.HasValue)
                        {
                            output[1] = (ulong)_terminalState.Value;
                            output[2] = SignExtended((int)_terminalStatus);
                            output[3] = found.CancelQuiescent ? _terminalFlags & ~2UL : _terminalFlags;
                        }
                        else if (found.CancelQuiescent)
                        {
                            output[1] = 5;
                            output[2] = SignExtended((int)NativeCallStatus.Cancelled);
                        }
                        else if (PendingPollsRemaining > 0)
                        {
                            PendingPollsRemaining--;
                            output[1] = 1;
                            output[3] = 3;
                        }
                        else
                        {
                            output[1] = 2;
                            output[6] = FloatBits(ReadyX);
                            output[7] = FloatBits(ReadyY);
                            output[8] = FloatBits(ReadyZ);
                            output[9] = SignExtended(ReadyHealth);
                            output[10] = ReadyHandleLow;
                            output[11] = ReadyHandleHigh;
                            output[12] = FloatBits(ReadyHeading);
                        }
                        return 0;
                    case 33:
                        LiveTicket cancel;
                        if (!TryFindTicket(input, out cancel)) return (int)NativeCallStatus.StaleRequest;
                        if (CancelNotReadyRemaining > 0) { CancelNotReadyRemaining--; return (int)NativeCallStatus.NotReady; }
                        cancel.CancelQuiescent = true;
                        cancel.Deleted = CancelDeletesEntity;
                        return 0;
                    case 34:
                        LiveTicket delete;
                        if (!TryFindTicket(input, out delete)) return (int)NativeCallStatus.StaleRequest;
                        if (DeleteNotReadyRemaining > 0) { DeleteNotReadyRemaining--; return (int)NativeCallStatus.NotReady; }
                        if (DeleteStatus != 0) return DeleteStatus;
                        delete.Deleted = true;
                        return 0;
                    case 35:
                        if (CloseStatus != 0) return CloseStatus;
                        if (!_openedOwners.Contains(input[15])) return 0;
                        if (CloseNotReadyRemaining > 0) { CloseNotReadyRemaining--; return (int)NativeCallStatus.NotReady; }
                        _openedOwners.Remove(input[15]);
                        return 0;
                    default: return (int)NativeCallStatus.Unsupported;
                }
            }
        }

        private sealed class FakeV6SpawnHost : IDisposable
        {
            internal const ulong OwnerId = 44UL;
            internal const ulong OwnerGeneration = 77UL;

            private const ulong PlayerId = ulong.MaxValue;
            private const ulong PlayerIssuanceValue = 90UL;
            private const ulong PlayerModel = 15UL;
            private const ulong PlayerHandleLow = 0x80378E08930AD740UL;

            private readonly IntPtr _table;
            private readonly Dictionary<ulong, SpawnRequestNative> _submissions =
                new Dictionary<ulong, SpawnRequestNative>();
            private readonly SpawnOpenV1Delegate _openDelegate;
            private readonly SpawnSubmitV1Delegate _submitDelegate;
            private readonly SpawnPollV1Delegate _pollDelegate;
            private readonly SpawnDeleteV1Delegate _deleteDelegate;
            private readonly SpawnCloseV1Delegate _closeDelegate;
            private ulong _nextTicket = 100UL;
            private bool _opened;

            internal int SubmitCount;
            internal int CloseAttemptCount;
            internal int CloseSuccessCount;
            internal readonly Queue<NativeCallStatus> CloseReplies = new Queue<NativeCallStatus>();

            internal FakeV6SpawnHost()
            {
                _table = Marshal.AllocHGlobal(336);
                try
                {
                    Marshal.Copy(new byte[336], 0, _table, 336);
                    Marshal.WriteInt32(_table, 0, 1);
                    Marshal.WriteInt32(_table, 4, 336);
                    Marshal.WriteIntPtr(_table, 16, _table);
                    Marshal.WriteInt32(_table, 288, 1);
                    Marshal.WriteInt32(_table, 292, 336);
                    _openDelegate = new SpawnOpenV1Delegate(OnOpen);
                    _submitDelegate = new SpawnSubmitV1Delegate(OnSubmit);
                    _pollDelegate = new SpawnPollV1Delegate(OnPoll);
                    _deleteDelegate = new SpawnDeleteV1Delegate(OnDelete);
                    _closeDelegate = new SpawnCloseV1Delegate(OnClose);
                    Marshal.WriteIntPtr(_table, 296, Marshal.GetFunctionPointerForDelegate(_openDelegate));
                    Marshal.WriteIntPtr(_table, 304, Marshal.GetFunctionPointerForDelegate(_submitDelegate));
                    Marshal.WriteIntPtr(_table, 312, Marshal.GetFunctionPointerForDelegate(_pollDelegate));
                    Marshal.WriteIntPtr(_table, 320, Marshal.GetFunctionPointerForDelegate(_deleteDelegate));
                    Marshal.WriteIntPtr(_table, 328, Marshal.GetFunctionPointerForDelegate(_closeDelegate));
                }
                catch
                {
                    Dispose();
                    throw;
                }
            }

            internal HostSpawnCallbacks CaptureOrThrow()
            {
                HostSpawnCallbacks callbacks;
                if (!HostSpawnCallbacks.TryCapture(_table, HostSpawnCallbacks.RequiredPrefixSize, out callbacks))
                    throw new InvalidOperationException("V6 fake rejected by TryCapture");
                return callbacks;
            }

            public void Dispose()
            {
                if (_table != IntPtr.Zero) Marshal.FreeHGlobal(_table);
                GC.KeepAlive(_openDelegate);
                GC.KeepAlive(_submitDelegate);
                GC.KeepAlive(_pollDelegate);
                GC.KeepAlive(_deleteDelegate);
                GC.KeepAlive(_closeDelegate);
            }

            private bool Owns(IntPtr context, WorldOwnerNative owner)
            {
                return _opened && context == _table && owner.Id == OwnerId
                    && owner.Generation == OwnerGeneration;
            }

            private int OnOpen(IntPtr context, ref WorldOwnerNative owner)
            {
                if (_opened || context != _table || owner.Size != WorldOwnerNative.ByteSize
                    || owner.Version != WorldOwnerNative.RecordVersion)
                    return (int)NativeCallStatus.BadState;
                _opened = true;
                owner.Id = OwnerId;
                owner.Generation = OwnerGeneration;
                return (int)NativeCallStatus.Ok;
            }

            private int OnSubmit(IntPtr context, ref WorldOwnerNative owner,
                ref SpawnRequestNative request, ref SpawnResultNative result)
            {
                if (!Owns(context, owner) || request.Size != SpawnRequestNative.ByteSize
                    || request.Version != 1 || request.Reserved != 0
                    || result.Size != SpawnResultNative.ByteSize || result.Version != 1
                    || request.TimeoutMilliseconds == 0)
                    return (int)NativeCallStatus.BadState;
                SubmitCount++;
                ulong ticket = ++_nextTicket;
                _submissions.Add(ticket, request);
                result.Ticket = ticket;
                result.Kind = request.Kind;
                result.Model = request.Model;
                result.Status = (int)NativeCallStatus.NotReady;
                result.DeleteStatus = 0;
                result.Flags = 0;
                return (int)NativeCallStatus.Ok;
            }

            private int OnPoll(IntPtr context, ref WorldOwnerNative owner, uint operation,
                ulong id, ref SpawnResultNative result)
            {
                if (!Owns(context, owner) || result.Size != SpawnResultNative.ByteSize
                    || result.Version != 1)
                    return (int)NativeCallStatus.BadState;
                if (operation == HostSpawnCallbacks.PollPlayer && id == 0)
                {
                    result.Ticket = 0;
                    result.Kind = (uint)EntityKindV1.Ped;
                    result.Model = PlayerModel;
                    result.Status = (int)NativeCallStatus.Ok;
                    result.DeleteStatus = 0;
                    result.Flags = 0;
                    result.Entity = WorldEntityRefNative.Create(
                        PlayerId, owner.Generation, PlayerIssuanceValue);
                    result.HandleLow = PlayerHandleLow;
                    result.HandleHigh = 0;
                    result.Health = 250;
                    result.Position = new WorldPositionV1(10f, 20f, 30f);
                    result.Reserved = 0;
                    return (int)NativeCallStatus.Ok;
                }
                if (operation != HostSpawnCallbacks.PollTicket)
                    return (int)NativeCallStatus.StaleRequest;
                SpawnRequestNative request;
                if (!_submissions.TryGetValue(id, out request))
                    return (int)NativeCallStatus.StaleRequest;
                result.Ticket = id;
                result.Kind = request.Kind;
                result.Model = request.Model;
                result.Status = (int)NativeCallStatus.NotReady;
                result.DeleteStatus = 0;
                result.Flags = 0;
                return (int)NativeCallStatus.Ok;
            }

            private int OnDelete(IntPtr context, ref WorldOwnerNative owner,
                ref WorldEntityRefNative entity, uint timeoutMilliseconds)
            {
                if (!Owns(context, owner)) return (int)NativeCallStatus.StaleRequest;
                return (int)NativeCallStatus.NotReady;
            }

            private int OnClose(IntPtr context, ref WorldOwnerNative owner)
            {
                CloseAttemptCount++;
                if (!Owns(context, owner)) return (int)NativeCallStatus.StaleRequest;
                if (CloseReplies.Count > 0) return (int)CloseReplies.Dequeue();
                _opened = false;
                CloseSuccessCount++;
                return (int)NativeCallStatus.Ok;
            }
        }
    }
}
