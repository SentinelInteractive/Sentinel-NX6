// Standalone source group: this file + PluginApi sources and selected Rage facade files; Contract reference.
// Static binding is exercised through the real IManagedProgramV1 adapters.
using System;
using System.Collections.Generic;
using System.Reflection;
using Sentinel;
using Sentinel.Managed.Contract;

namespace Sentinel.Tests
{
    public sealed class RageWorldTests
    {
        private static readonly ModelKey TestModel = new ModelKey(0xFEDCBA9876543210UL);
        private static readonly WorldPosition TestPosition = new WorldPosition(83.25f, -17.5f, 0.125f);
        private static int _assertions;

        public static int Main()
        {
            _assertions = 0;
            KeyValuePair<string, Action>[] tests = {
                T("CompanionCallbacks", CompanionCallbacks),
                T("LiveCompanionStages", LiveCompanionStages),
                T("CompanionLifecycle", CompanionLifecycle),
                T("OutsideCallbackAndAbsentServiceAreUnsupported", OutsideCallbackAndAbsentServiceAreUnsupported),
                T("EnumerationsAreExplicitlyUnsupported", EnumerationsAreExplicitlyUnsupported),
                T("LifecycleCallbacksBindTheirCurrentWorld", LifecycleCallbacksBindTheirCurrentWorld),
                T("ModelAndTypedSpawnsPreserveCopiedArguments", ModelAndTypedSpawnsPreserveCopiedArguments),
                T("CreateAliasesPreserveAsyncLifecycleAndCopiedArguments", CreateAliasesPreserveAsyncLifecycleAndCopiedArguments),
                T("CreateAliasesRejectInvalidSubmissions", CreateAliasesRejectInvalidSubmissions),
                T("CreateAliasesPreserveCancellationAndMalformedFailures", CreateAliasesPreserveCancellationAndMalformedFailures),
                T("ExplicitLiveCreationUsesOneWorldForResultsAndDeletion", ExplicitLiveCreationUsesOneWorldForResultsAndDeletion),
                T("LiveCreationRefusalNeverFallsBackToSynthetic", LiveCreationRefusalNeverFallsBackToSynthetic),
                T("InvalidSubmissionsNeverEnterService", InvalidSubmissionsNeverEnterService),
                T("CancellationPreservesTerminalFailure", CancellationPreservesTerminalFailure),
                T("MalformedHostSnapshotsCannotProduceEntities", MalformedHostSnapshotsCannotProduceEntities),
                T("ForeignContextsCannotDeleteOrRetargetEntities", ForeignContextsCannotDeleteOrRetargetEntities),
                T("DeletionRequiresLifecycleAndPreservesTombstones", DeletionRequiresLifecycleAndPreservesTombstones),
                T("DeleteAliasPreservesLifecycleFailuresAndTombstones", DeleteAliasPreservesLifecycleFailuresAndTombstones),
                T("EntitySnapshotsAreCopiedAndSeparateFromSpawnMetadata", EntitySnapshotsAreCopiedAndSeparateFromSpawnMetadata),
                T("EntityPropertiesReadCurrentCopiedSnapshots", EntityPropertiesReadCurrentCopiedSnapshots),
                T("EntityPropertiesPreserveBackendFailureStatuses", EntityPropertiesPreserveBackendFailureStatuses),
                T("EntitySnapshotsRejectMismatchedTypedKinds", EntitySnapshotsRejectMismatchedTypedKinds),
                T("MalformedEntitySnapshotsFailClosed", MalformedEntitySnapshotsFailClosed),
                T("EntitySnapshotsRejectForeignWorldAndPostDelete", EntitySnapshotsRejectForeignWorldAndPostDelete),
                T("UnsupportedEntityStateNeverInfersLiveValues", UnsupportedEntityStateNeverInfersLiveValues),
                T("SpawnSnapshotIsImmutableSubmissionMetadata", SpawnSnapshotIsImmutableSubmissionMetadata),
                T("EntityStateSuccessReadsEveryField", EntityStateSuccessReadsEveryField),
                T("EntityStateAcceptsNonVehicleSpeedOnlyInViseMode", EntityStateAcceptsNonVehicleSpeedOnlyInViseMode),
                T("ViseFullTitleHandlePreservesBothWordsWithoutLegacyTruncation", ViseFullTitleHandlePreservesBothWordsWithoutLegacyTruncation),
                T("EntityStateMissingFieldsAreUnsupported", EntityStateMissingFieldsAreUnsupported),
                T("EntityStateFailuresPreserveStatusAndMalformedFailClosed", EntityStateFailuresPreserveStatusAndMalformedFailClosed),
                T("EntityStateWrongKindFailsClosed", EntityStateWrongKindFailsClosed),
                T("EntityMutationsForwardCopiedValuesWithoutRetries", EntityMutationsForwardCopiedValuesWithoutRetries),
                T("EntityMutationsRejectInvalidArgumentsLocally", EntityMutationsRejectInvalidArgumentsLocally),
                T("EntityMembersWrongWorldStaleAndNoCallbackUnsupported", EntityMembersWrongWorldStaleAndNoCallbackUnsupported),
                T("EntityStateAbsentServiceIsUnsupported", EntityStateAbsentServiceIsUnsupported),
                T("WorldQueriesReturnTypedWrappers", WorldQueriesReturnTypedWrappers),
                T("WorldQueriesEmptySuccessReturnsEmptyOrNull", WorldQueriesEmptySuccessReturnsEmptyOrNull),
                T("WorldNearAndClosestSelectNearestWithinRadius", WorldNearAndClosestSelectNearestWithinRadius),
                T("WorldPlayerQueriesSelectMatchingKindOrNull", WorldPlayerQueriesSelectMatchingKindOrNull),
                T("WorldQueriesPreserveFailuresAndRejectMalformed", WorldQueriesPreserveFailuresAndRejectMalformed),
                T("WorldNearQueriesRejectInvalidArgumentsLocally", WorldNearQueriesRejectInvalidArgumentsLocally),
                T("WorldNearClosestPlayerWithoutSupportAreUnsupported", WorldNearClosestPlayerWithoutSupportAreUnsupported),
                T("QueryWrappersRespectOwnershipAndDeletion", QueryWrappersRespectOwnershipAndDeletion),
                T("CopiedResultsUnaffectedByLaterServiceMutation", CopiedResultsUnaffectedByLaterServiceMutation),
                T("EntityPositionFallsBackToEntityStateSnapshot", EntityPositionFallsBackToEntityStateSnapshot)
            };
            int failures = 0;
            foreach (KeyValuePair<string, Action> test in tests)
            {
                int assertionsBefore = _assertions;
                try
                {
                    test.Value();
                    Console.WriteLine("PASS " + test.Key + " ASSERTIONS=" + (_assertions - assertionsBefore));
                }
                catch (Exception ex)
                {
                    failures++;
                    Console.WriteLine("FAIL " + test.Key + " ASSERTIONS=" + (_assertions - assertionsBefore)
                        + ": " + ex.Message);
                    Console.Error.WriteLine(ex);
                }
            }
            Console.WriteLine("TESTS=" + tests.Length + " PASSED=" + (tests.Length - failures)
                + " FAILURES=" + failures + " ASSERTIONS=" + _assertions);
            Console.WriteLine(failures == 0 ? "ALL PASS" : "FAILURES=" + failures);
            return failures == 0 ? 0 : 1;
        }

        private static void OutsideCallbackAndAbsentServiceAreUnsupported()
        {
            AssertUnsupportedWorld();
            Probe plugin = new Probe();
            plugin.Load = AssertUnsupportedWorld;
            plugin.Tick = AssertUnsupportedWorld;
            plugin.Unload = AssertUnsupportedWorld;
            IManagedProgramV1 host = plugin;
            host.OnLoad(new PluginContextV1(null, null));
            Assert(Sentinel.ManagedRuntimeContext.CurrentContext == null, "load binding escaped its callback");
            host.OnTick(new TickV1(1, 0.01, 0));
            Assert(Sentinel.ManagedRuntimeContext.CurrentContext == null, "tick binding escaped its callback");
            host.OnUnload();
            Assert(Sentinel.ManagedRuntimeContext.CurrentContext == null, "unload binding escaped its callback");
            AssertUnsupportedWorld();
        }

        private static void LifecycleCallbacksBindTheirCurrentWorld()
        {
            FakeLifecycleService fake = new FakeLifecycleService();
            Probe plugin = new Probe();
            Rage.Ped ped = null;
            plugin.Load = delegate
            {
                Assert(Rage.World.RequestModel(TestModel).Status == NativeCallStatus.Ok
                    && fake.ModelSubmits == 1, "load callback did not bind its world service");
            };
            plugin.Tick = delegate
            {
                Assert(Rage.World.GetModelReadiness(TestModel).IsReady, "tick callback did not bind its world service");
                ped = ReadyPed();
            };
            plugin.Unload = delegate
            {
                Assert(Rage.World.DeleteEntity(ped) == NativeCallStatus.Ok && fake.DeleteCalls == 1,
                    "unload callback did not retain its originating world");
            };
            IManagedProgramV1 host = plugin;
            host.OnLoad(new PluginContextV1(null, null, fake));
            Assert(Sentinel.ManagedRuntimeContext.CurrentContext == null, "load binding leaked");
            host.OnTick(new TickV1(1, 0.01, 0));
            Assert(Sentinel.ManagedRuntimeContext.CurrentContext == null, "tick binding leaked");
            host.OnUnload();
            Assert(Sentinel.ManagedRuntimeContext.CurrentContext == null, "unload binding leaked");
        }

        private static void AssertUnsupportedWorld()
        {
            ModelRequest model = Rage.World.RequestModel(TestModel);
            Assert(model.State == RequestState.Failed && model.Status == NativeCallStatus.Unsupported,
                "missing world service did not fail model request as Unsupported");
            ModelReadiness readiness = Rage.World.GetModelReadiness(TestModel);
            Assert(!readiness.IsReady && readiness.Status == NativeCallStatus.Unsupported,
                "missing world service reported readiness");
            Rage.EntitySpawnRequest<Rage.Ped> pedRequest = Rage.World.SpawnPed(TestModel, TestPosition, 271.75f);
            Rage.EntitySpawnRequest<Rage.Vehicle> vehicleRequest = Rage.World.SpawnVehicle(TestModel, TestPosition, 271.75f);
            Rage.Ped ped;
            Rage.Vehicle vehicle;
            Assert(pedRequest.State == RequestState.Failed && pedRequest.Status == NativeCallStatus.Unsupported
                && pedRequest.IsTerminal && !pedRequest.TryGetEntity(out ped) && ped == null,
                "missing world service fabricated a ped");
            Assert(vehicleRequest.State == RequestState.Failed && vehicleRequest.Status == NativeCallStatus.Unsupported
                && !vehicleRequest.TryGetEntity(out vehicle) && vehicle == null,
                "missing world service fabricated a vehicle");
            Rage.EntitySpawnRequest<Rage.Ped> createdPed = Rage.World.CreatePed(TestModel, TestPosition, 271.75f);
            Rage.EntitySpawnRequest<Rage.Vehicle> createdVehicle = Rage.World.CreateVehicle(TestModel, TestPosition, 271.75f);
            Assert(createdPed.State == RequestState.Failed && createdPed.Status == NativeCallStatus.Unsupported
                && createdPed.IsTerminal && !createdPed.TryGetEntity(out ped) && ped == null,
                "missing world service fabricated a ped through CreatePed");
            Assert(createdVehicle.State == RequestState.Failed && createdVehicle.Status == NativeCallStatus.Unsupported
                && createdVehicle.IsTerminal && !createdVehicle.TryGetEntity(out vehicle) && vehicle == null,
                "missing world service fabricated a vehicle through CreateVehicle");
            Assert(Rage.World.Delete(null) == NativeCallStatus.InvalidArgument,
                "unbound Delete alias skipped null validation");
            AssertUnsupportedEnumerations();
        }

        private static void EnumerationsAreExplicitlyUnsupported()
        {
            AssertUnsupportedEnumerations();
            InWorld(null, AssertUnsupportedEnumerations);
            FakeWorldService worldOnly = new FakeWorldService();
            InWorld(worldOnly, delegate
            {
                AssertUnsupportedEnumerations();
                Assert(worldOnly.TotalCalls == 0, "enumeration entered a world service without enumeration support");
            });
            FakeSnapshotService snapshots = new FakeSnapshotService();
            InWorld(snapshots, delegate
            {
                Rage.Ped ped = ReadyPed();
                int calls = snapshots.TotalCalls;
                AssertUnsupportedEnumerations();
                Assert(snapshots.TotalCalls == calls,
                    "a known spawn or snapshot service was treated as an enumeration backend");
                Assert(ped.Reference.IsValid, "enumeration fixture lost its host-issued reference");
            });
        }

        private static void AssertUnsupportedEnumerations()
        {
            AssertNativeFailure(delegate { Rage.World.GetAllEntities(); },
                NativeCallStatus.Unsupported, "World.GetAllEntities");
            AssertNativeFailure(delegate { Rage.World.GetAllPeds(); },
                NativeCallStatus.Unsupported, "World.GetAllPeds");
            AssertNativeFailure(delegate { Rage.World.GetAllVehicles(); },
                NativeCallStatus.Unsupported, "World.GetAllVehicles");
            AssertNativeFailure(delegate { Rage.World.GetAllObjects(); },
                NativeCallStatus.Unsupported, "World.GetAllObjects");
        }

        private static void ModelAndTypedSpawnsPreserveCopiedArguments()
        {
            FakeLifecycleService fake = new FakeLifecycleService();
            InWorld(fake, delegate
            {
                ModelRequest model = Rage.World.RequestModel(TestModel, 1234u);
                Assert(model.Model.Value == 0xFEDCBA9876543210UL && fake.LastModel == 0xFEDCBA9876543210UL
                    && fake.LastTimeout == 1234u, "model identifier narrowed or timeout changed");
                Assert(model.Poll() == RequestState.Pending && model.Poll() == RequestState.Ready && model.IsReady,
                    "model request lifecycle changed");
                ModelReadiness readiness = Rage.World.GetModelReadiness(TestModel);
                Assert(readiness.Model == TestModel && readiness.IsReady && readiness.Status == NativeCallStatus.Ok,
                    "synthetic readiness was lost");

                Rage.EntitySpawnRequest<Rage.Ped> pedRequest = Rage.World.SpawnPed(TestModel, TestPosition, 271.75f, 2345u);
                Assert(fake.PedSubmits == 1 && fake.VehicleSubmits == 0 && fake.LastTimeout == 2345u,
                    "ped request routed incorrectly");
                AssertCopiedSpawn(fake);
                Rage.Ped ped;
                Assert(!pedRequest.TryGetEntity(out ped) && ped == null, "Requested spawn exposed a ped");
                Assert(pedRequest.Poll() == RequestState.Pending && !pedRequest.TryGetEntity(out ped),
                    "Pending spawn exposed a ped");
                Assert(pedRequest.Poll() == RequestState.Ready && pedRequest.TryGetEntity(out ped)
                    && ped.Reference.IsValid && pedRequest.MayHaveStarted, "Ready spawn did not expose a ped");
                Assert(object.ReferenceEquals(pedRequest.SpawnSnapshot, ped.SpawnSnapshot)
                    && pedRequest.Model.Value == 0xFEDCBA9876543210UL,
                    "Ready entity lost its copied request snapshot");
                Rage.Ped samePed;
                Assert(pedRequest.TryGetEntity(out samePed) && object.ReferenceEquals(ped, samePed),
                    "one request produced different wrappers");
                int polls = fake.PollCalls;
                int cancels = fake.CancelCalls;
                Assert(pedRequest.Poll() == RequestState.Ready && pedRequest.Cancel() == RequestState.Ready
                    && fake.PollCalls == polls && fake.CancelCalls == cancels,
                    "terminal wrapper changed the existing request caching");

                Rage.EntitySpawnRequest<Rage.Vehicle> vehicleRequest = Rage.World.SpawnVehicle(TestModel, TestPosition, 271.75f);
                Assert(fake.VehicleSubmits == 1 && fake.LastTimeout == Sentinel.World.DefaultTimeoutMilliseconds,
                    "vehicle request routed incorrectly");
                AssertCopiedSpawn(fake);
                Assert(vehicleRequest.Poll() == RequestState.Pending && vehicleRequest.Poll() == RequestState.Ready,
                    "vehicle request lifecycle changed");
                Rage.Vehicle vehicle;
                Assert(vehicleRequest.TryGetEntity(out vehicle) && vehicle.Reference.IsValid
                    && vehicle.Reference != ped.Reference, "typed vehicle result lost its issuance");
                Assert(Rage.World.DeleteEntity(ped, 3456u) == NativeCallStatus.Ok
                    && fake.LastDeleteTimeout == 3456u
                    && fake.LastDeletedGeneration == FakeWorldService.EntityGeneration
                    && fake.LastDeletedIssuance == 1UL,
                    "deletion did not forward the original opaque reference pair");
                Assert(Rage.World.DeleteEntity(vehicle) == NativeCallStatus.Ok && fake.LastDeletedIssuance == 2UL,
                    "vehicle deletion used the wrong opaque reference");
            });
        }

        private static void CreateAliasesPreserveAsyncLifecycleAndCopiedArguments()
        {
            FakeLifecycleService fake = new FakeLifecycleService();
            InWorld(fake, delegate
            {
                Rage.EntitySpawnRequest<Rage.Ped> request = Rage.World.CreatePed(TestModel, TestPosition, 271.75f, 2345u);
                Assert(fake.PedSubmits == 1 && fake.VehicleSubmits == 0 && fake.LastTimeout == 2345u
                    && fake.PollCalls == 0, "CreatePed did not submit exactly one asynchronous ped request");
                AssertCopiedSpawn(fake);
                Assert(request.Model.Value == 0xFEDCBA9876543210UL && request.State == RequestState.Requested
                    && request.Status == NativeCallStatus.Ok && !request.IsTerminal && !request.MayHaveStarted,
                    "CreatePed changed the initial request state or model");
                Assert(request.SpawnSnapshot.Model.Value == 0xFEDCBA9876543210UL
                    && request.SpawnSnapshot.Position.X == 83.25f && request.SpawnSnapshot.Position.Y == -17.5f
                    && request.SpawnSnapshot.Position.Z == 0.125f && request.SpawnSnapshot.HeadingDegrees == 271.75f,
                    "CreatePed lost its copied submission metadata");
                Rage.Ped ped;
                Assert(!request.TryGetEntity(out ped) && ped == null, "CreatePed fabricated an entity before polling");
                Assert(request.Poll() == RequestState.Pending && !request.TryGetEntity(out ped),
                    "CreatePed fabricated an entity while Pending");
                Assert(request.Poll() == RequestState.Ready && request.TryGetEntity(out ped)
                    && ped.Reference.IsValid && request.MayHaveStarted && request.IsTerminal,
                    "CreatePed did not expose the validated Ready entity");
                Rage.Ped samePed;
                int polls = fake.PollCalls;
                Assert(request.TryGetEntity(out samePed) && object.ReferenceEquals(ped, samePed)
                    && object.ReferenceEquals(ped.SpawnSnapshot, request.SpawnSnapshot)
                    && request.Poll() == RequestState.Ready && request.Cancel() == RequestState.Ready
                    && fake.PollCalls == polls && fake.CancelCalls == 0,
                    "CreatePed bypassed cached wrapper or terminal request behavior");

                Rage.EntitySpawnRequest<Rage.Vehicle> vehicleRequest = Rage.World.CreateVehicle(
                    TestModel, TestPosition, 271.75f, 3456u);
                Assert(fake.PedSubmits == 1 && fake.VehicleSubmits == 1 && fake.LastTimeout == 3456u
                    && fake.PollCalls == polls, "CreateVehicle did not preserve asynchronous routing or timeout");
                AssertCopiedSpawn(fake);
                Rage.Vehicle vehicle = null;
                Assert(vehicleRequest.Model.Value == 0xFEDCBA9876543210UL
                    && vehicleRequest.State == RequestState.Requested && !vehicleRequest.IsTerminal
                    && !vehicleRequest.MayHaveStarted && !vehicleRequest.TryGetEntity(out vehicle) && vehicle == null,
                    "CreateVehicle fabricated an entity at submission");
                Assert(vehicleRequest.Poll() == RequestState.Pending && !vehicleRequest.TryGetEntity(out vehicle),
                    "CreateVehicle fabricated an entity while Pending");
                Assert(vehicleRequest.Poll() == RequestState.Ready && vehicleRequest.TryGetEntity(out vehicle)
                    && vehicle.Reference.IsValid && vehicle.Reference != ped.Reference
                    && vehicleRequest.IsTerminal && vehicleRequest.MayHaveStarted
                    && object.ReferenceEquals(vehicle.SpawnSnapshot, vehicleRequest.SpawnSnapshot),
                    "CreateVehicle lost its typed entity or copied submission metadata");
                Rage.Vehicle sameVehicle;
                polls = fake.PollCalls;
                Assert(vehicleRequest.TryGetEntity(out sameVehicle) && object.ReferenceEquals(vehicle, sameVehicle)
                    && vehicleRequest.Poll() == RequestState.Ready && vehicleRequest.Cancel() == RequestState.Ready
                    && fake.PollCalls == polls && fake.CancelCalls == 0,
                    "CreateVehicle bypassed cached wrapper or terminal request behavior");

                Rage.EntitySpawnRequest<Rage.Ped> defaultPed = Rage.World.CreatePed(TestModel, TestPosition, 271.75f);
                Assert(fake.PedSubmits == 2 && fake.LastTimeout == 5000u && defaultPed.State == RequestState.Requested,
                    "CreatePed changed the existing default timeout");
                Rage.EntitySpawnRequest<Rage.Vehicle> defaultVehicle = Rage.World.CreateVehicle(TestModel, TestPosition, 271.75f);
                Assert(fake.VehicleSubmits == 2 && fake.LastTimeout == 5000u && defaultVehicle.State == RequestState.Requested,
                    "CreateVehicle changed the existing default timeout");
            });
        }

        private static void CreateAliasesRejectInvalidSubmissions()
        {
            FakeWorldService fake = new FakeWorldService();
            InWorld(fake, delegate
            {
                Assert(Rage.World.CreatePed(new ModelKey(0), TestPosition, 0).Status == NativeCallStatus.InvalidArgument,
                    "CreatePed accepted a zero model");
                Assert(Rage.World.CreateVehicle(new ModelKey(0), TestPosition, 0).Status == NativeCallStatus.InvalidArgument,
                    "CreateVehicle accepted a zero model");
                Assert(Rage.World.CreatePed(TestModel, new WorldPosition(float.NaN, 0, 0), 0).Status
                    == NativeCallStatus.InvalidArgument, "CreatePed accepted a non-finite position");
                Assert(Rage.World.CreateVehicle(TestModel, new WorldPosition(0, float.PositiveInfinity, 0), 0).Status
                    == NativeCallStatus.InvalidArgument, "CreateVehicle accepted a non-finite position");
                Assert(Rage.World.CreatePed(TestModel, TestPosition, float.NaN).Status == NativeCallStatus.InvalidArgument,
                    "CreatePed accepted a non-finite heading");
                Assert(Rage.World.CreateVehicle(TestModel, TestPosition, float.NegativeInfinity).Status
                    == NativeCallStatus.InvalidArgument, "CreateVehicle accepted a non-finite heading");
                Assert(Rage.World.CreatePed(TestModel, TestPosition, 0, 0).Status == NativeCallStatus.InvalidArgument,
                    "CreatePed accepted a zero timeout");
                Assert(Rage.World.CreateVehicle(TestModel, TestPosition, 0, 0).Status == NativeCallStatus.InvalidArgument,
                    "CreateVehicle accepted a zero timeout");
                Assert(Rage.World.CreatePed(TestModel, TestPosition, 0, 60001u).Status == NativeCallStatus.InvalidArgument,
                    "CreatePed accepted an oversized timeout");
                Assert(Rage.World.CreateVehicle(TestModel, TestPosition, 0, 60001u).Status == NativeCallStatus.InvalidArgument,
                    "CreateVehicle accepted an oversized timeout");
                Assert(fake.TotalCalls == 0, "an invalid Create alias submission entered the host service");
            });
        }

        private static void CreateAliasesPreserveCancellationAndMalformedFailures()
        {
            FakeWorldService cancelled = new FakeWorldService();
            InWorld(cancelled, delegate
            {
                Rage.EntitySpawnRequest<Rage.Ped> pedRequest = Rage.World.CreatePed(TestModel, TestPosition, 0);
                Rage.EntitySpawnRequest<Rage.Vehicle> vehicleRequest = Rage.World.CreateVehicle(TestModel, TestPosition, 0);
                Rage.Ped ped;
                Rage.Vehicle vehicle;
                Assert(pedRequest.Cancel() == RequestState.Cancelled && pedRequest.Status == NativeCallStatus.Cancelled
                    && pedRequest.IsTerminal && pedRequest.MayHaveStarted && !pedRequest.TryGetEntity(out ped) && ped == null,
                    "CreatePed changed cancellation or fabricated a cancelled entity");
                Assert(vehicleRequest.Cancel() == RequestState.Cancelled && vehicleRequest.Status == NativeCallStatus.Cancelled
                    && vehicleRequest.IsTerminal && vehicleRequest.MayHaveStarted
                    && !vehicleRequest.TryGetEntity(out vehicle) && vehicle == null,
                    "CreateVehicle changed cancellation or fabricated a cancelled entity");
                Assert(pedRequest.Poll() == RequestState.Cancelled && pedRequest.Cancel() == RequestState.Cancelled
                    && vehicleRequest.Poll() == RequestState.Cancelled && vehicleRequest.Cancel() == RequestState.Cancelled
                    && cancelled.CancelCalls == 2 && cancelled.PollCalls == 0,
                    "a cancelled Create alias retried the host service");
            });

            string[] modes = { "bad-size", "bad-version", "wrong-model", "unknown-status", "unknown-state",
                "reserved", "unknown-flags", "half-request", "entity-on-requested", "wrong-owner",
                "wrong-request", "zero-entity", "half-entity", "ready-error" };
            foreach (string mode in modes)
            {
                FakeWorldService fake = new FakeWorldService();
                fake.Malformed = mode;
                InWorld(fake, delegate
                {
                    Rage.EntitySpawnRequest<Rage.Ped> pedRequest = Rage.World.CreatePed(TestModel, TestPosition, 0);
                    Rage.EntitySpawnRequest<Rage.Vehicle> vehicleRequest = Rage.World.CreateVehicle(TestModel, TestPosition, 0);
                    if (!pedRequest.IsTerminal) pedRequest.Poll();
                    if (!pedRequest.IsTerminal) pedRequest.Poll();
                    if (!vehicleRequest.IsTerminal) vehicleRequest.Poll();
                    if (!vehicleRequest.IsTerminal) vehicleRequest.Poll();
                    Rage.Ped ped;
                    Rage.Vehicle vehicle;
                    Assert(pedRequest.State == RequestState.Failed && pedRequest.Status == NativeCallStatus.BadState
                        && pedRequest.IsTerminal && !pedRequest.TryGetEntity(out ped) && ped == null,
                        mode + " CreatePed escaped host request validation");
                    Assert(vehicleRequest.State == RequestState.Failed && vehicleRequest.Status == NativeCallStatus.BadState
                        && vehicleRequest.IsTerminal && !vehicleRequest.TryGetEntity(out vehicle) && vehicle == null,
                        mode + " CreateVehicle escaped host request validation");
                    int calls = fake.TotalCalls;
                    pedRequest.Poll();
                    pedRequest.Cancel();
                    vehicleRequest.Poll();
                    vehicleRequest.Cancel();
                    Assert(fake.TotalCalls == calls, mode + " malformed Create alias failure was not terminal");
                });
            }
        }

        private static void ExplicitLiveCreationUsesOneWorldForResultsAndDeletion()
        {
            FakeEntityWorldService live = new FakeEntityWorldService();
            FakeLiveWorldProvider bound = new FakeLiveWorldProvider { Live = live };
            live.StatesByIssuance[1] = MakeState(1, EntityKindV1.Ped);
            live.StatesByIssuance[2] = MakeState(2, EntityKindV1.Vehicle);
            live.StatesByIssuance[2].Handle = 8181;
            live.StatesByIssuance[2].Health = 73;
            live.PlayerQuery = new EntityQueryV1(NativeCallStatus.Ok, new[] { MakeRow(72,
                EntityKindV1.Ped, new WorldPositionV1(8f, 9f, 10f)) });

            InWorld(bound, delegate
            {
                Rage.EntitySpawnRequest<Rage.Ped> syntheticRequest = Rage.World.CreatePed(TestModel, TestPosition, 271.75f);
                Rage.Ped synthetic = null;
                Assert(syntheticRequest.Poll() == RequestState.Pending && syntheticRequest.Poll() == RequestState.Ready
                    && syntheticRequest.TryGetEntity(out synthetic), "default creation did not resolve a synthetic ped");
                Assert(bound.PedSubmits == 1 && bound.Discoveries == 0,
                    "default creation discovered or entered the live world");

                Assert(Rage.World.RequestModel(Rage.WorldMode.Live, TestModel, 0).Status == NativeCallStatus.InvalidArgument
                    && bound.Discoveries == 0, "invalid model timeout entered discovery");
                Assert(Rage.World.GetModelReadiness(Rage.WorldMode.Live, new ModelKey(0)).Status == NativeCallStatus.InvalidArgument
                    && bound.Discoveries == 0, "invalid readiness lookup entered discovery");
                Assert(Rage.World.RequestModel(Rage.WorldMode.Live, TestModel, 1234).Status == NativeCallStatus.Ok
                    && live.LastTimeout == 1234 && live.ModelSubmits == 1 && bound.ModelSubmits == 0,
                    "live model request lost timeout or reached synthetic service");
                Assert(Rage.World.GetModelReadiness(Rage.WorldMode.Live, TestModel).IsReady && live.ReadinessCalls == 1,
                    "live readiness missing");
                Rage.EntitySpawnRequest<Rage.Ped> pedRequest = Rage.World.CreatePed(
                    Rage.WorldMode.Live, TestModel, TestPosition, 271.75f, 2345);
                AssertCopiedSpawn(live);
                Assert(live.LastTimeout == 2345 && live.PedSubmits == 1 && live.PollCalls == 0,
                    "live ped submission changed the copied arguments or polled synchronously");
                Rage.EntitySpawnRequest<Rage.Vehicle> vehicleRequest = Rage.World.CreateVehicle(
                    Rage.WorldMode.Live, TestModel, TestPosition, 271.75f);
                AssertCopiedSpawn(live);
                Assert(live.VehicleSubmits == 1 && live.LastTimeout == 5000
                    && bound.PedSubmits == 1 && bound.VehicleSubmits == 0,
                    "live vehicle submission selected the wrong service or timeout");

                Rage.Ped ped;
                Rage.Vehicle vehicle;
                Assert(!pedRequest.TryGetEntity(out ped) && !vehicleRequest.TryGetEntity(out vehicle),
                    "a live request produced an entity before completion");
                Assert(pedRequest.Poll() == RequestState.Pending && pedRequest.Poll() == RequestState.Ready,
                    "ped polling lost the live owner");
                Assert(vehicleRequest.Poll() == RequestState.Pending && vehicleRequest.Poll() == RequestState.Ready,
                    "vehicle polling lost the live owner");
                Assert(pedRequest.TryGetEntity(out ped) && ped.Reference == synthetic.Reference,
                    "the test requires coincident live and synthetic issuance pairs");
                Assert(vehicleRequest.TryGetEntity(out vehicle), "live vehicle did not produce a wrapper");
                Assert(ped.Handle == 4242 && ped.Health == 187 && ped.Model.Value == 0x2222333344445555UL
                    && ped.Position.X == 1f && ped.SpawnSnapshot.Position.X == 83.25f,
                    "ped properties did not read observed values independently of submission metadata");
                EntityStateV1 vehicleState = Rage.World.GetEntityState(vehicle);
                Assert(vehicleState.Snapshot.Kind == EntityKindV1.Vehicle && vehicleState.Handle == 8181
                    && vehicleState.Health == 73 && vehicle.Model.Value == 0x2222333344445555UL
                    && vehicle.Position.Z == 3f && live.SnapshotCalls == 0,
                    "live vehicle readback did not use the entity-state companion");
                live.StatesByIssuance[2].Fields &= ~EntityFieldsV1.Handle;
                AssertNativeFailure(delegate { int ignored = vehicle.Handle; },
                    NativeCallStatus.Unsupported, "Entity.Handle");

                Rage.Ped player = Rage.World.GetPlayerPed(Rage.WorldMode.Live);
                Assert(player != null && player.SpawnSnapshot == null && live.PlayerCalls == 1,
                    "live player lookup did not use the same world's copied relationship");

                InWorld(bound, delegate
                {
                    Rage.World.GetPlayerPed(Rage.WorldMode.Live);
                    Assert(Rage.World.GetEntity(ped).Status == NativeCallStatus.StaleRequest
                        && Rage.World.Delete(vehicle) == NativeCallStatus.StaleRequest,
                        "a second context sharing the companion inherited live entity authority");
                });

                Assert(Rage.World.Delete(ped) == NativeCallStatus.Ok && live.DeleteCalls == 1
                    && live.LastDeletedIssuance == 1 && bound.DeleteCalls == 0,
                    "live deletion did not use the original live issuance");
                Assert(Rage.World.GetEntityState(ped).Snapshot.Status == NativeCallStatus.StaleRequest
                    && Rage.World.Delete(ped) == NativeCallStatus.StaleRequest && live.DeleteCalls == 1,
                    "confirmed live deletion did not tombstone the live entity");
                Assert(Rage.World.Delete(synthetic) == NativeCallStatus.Ok && bound.DeleteCalls == 1,
                    "a live tombstone affected a synthetic issuance with identical values");
            });
        }

        private static void LiveCreationRefusalNeverFallsBackToSynthetic()
        {
            Assert(Rage.World.CreateVehicle(Rage.WorldMode.Live, TestModel, TestPosition, 0).Status
                == NativeCallStatus.Unsupported, "unbound live creation produced a request");
            FakeWorldService synthetic = new FakeWorldService();
            InWorld(synthetic, delegate
            {
                Assert(Rage.World.RequestModel(Rage.WorldMode.Live, TestModel).Status == NativeCallStatus.Unsupported
                    && Rage.World.GetModelReadiness(Rage.WorldMode.Live, TestModel).Status == NativeCallStatus.Unsupported
                    && synthetic.ModelSubmits == 0, "missing live model service fell back to synthetic");
                Assert(Rage.World.CreatePed(Rage.WorldMode.Live, TestModel, TestPosition, 0).Status
                    == NativeCallStatus.Unsupported && synthetic.PedSubmits == 0,
                    "missing live companion fell back to a synthetic spawn");
            });

            FakeLiveWorldProvider bound = new FakeLiveWorldProvider { Status = NativeCallStatus.NotReady };
            InWorld(bound, delegate
            {
                Assert(Rage.World.CreatePed(Rage.WorldMode.Live, new ModelKey(0), TestPosition, 0).Status
                    == NativeCallStatus.InvalidArgument && bound.Discoveries == 0,
                    "invalid live input entered discovery");
                Assert(Rage.World.CreateVehicle((Rage.WorldMode)99, TestModel, TestPosition, 0).Status
                    == NativeCallStatus.InvalidArgument && bound.Discoveries == 0,
                    "unknown mode entered a world service");
                Assert(Rage.World.CreatePed(Rage.WorldMode.Live, TestModel, TestPosition, 0).Status
                    == NativeCallStatus.NotReady && bound.PedSubmits == 0,
                    "pending live capability was rewritten or fell back");

                bound.Status = NativeCallStatus.Ok;
                bound.Live = new FakeWorldService();
                Assert(Rage.World.CreateVehicle(Rage.WorldMode.Live, TestModel, TestPosition, 0).Status
                    == NativeCallStatus.BadState && bound.VehicleSubmits == 0,
                    "live service without entity readback and lifecycle was accepted");
                bound.ThrowOnDiscovery = true;
                Rage.EntitySpawnRequest<Rage.Vehicle> refused = Rage.World.CreateVehicle(
                    Rage.WorldMode.Live, TestModel, TestPosition, 0);
                Assert(refused.Status == NativeCallStatus.Fault && !refused.MayHaveStarted,
                    "read-only live discovery fault claimed the spawn could have started");
            });
        }

        private static void InvalidSubmissionsNeverEnterService()
        {
            FakeLifecycleService fake = new FakeLifecycleService();
            InWorld(fake, delegate
            {
                Assert(Rage.World.RequestModel(new ModelKey(0)).Status == NativeCallStatus.InvalidArgument,
                    "zero model was accepted");
                Assert(Rage.World.RequestModel(TestModel, 0).Status == NativeCallStatus.InvalidArgument,
                    "zero timeout was accepted");
                Assert(Rage.World.GetModelReadiness(new ModelKey(0)).Status == NativeCallStatus.InvalidArgument,
                    "invalid readiness model reached service");
                Assert(Rage.World.SpawnPed(TestModel, new WorldPosition(float.NaN, 0, 0), 0).Status
                    == NativeCallStatus.InvalidArgument, "non-finite position was accepted");
                Assert(Rage.World.SpawnVehicle(TestModel, TestPosition, float.PositiveInfinity).Status
                    == NativeCallStatus.InvalidArgument, "non-finite heading was accepted");
                Assert(Rage.World.SpawnPed(TestModel, TestPosition, 0, 60001u).Status
                    == NativeCallStatus.InvalidArgument, "oversized timeout was accepted");
                Assert(fake.TotalCalls == 0, "invalid submission entered host service");
                Assert(Rage.World.DeleteEntity(null) == NativeCallStatus.InvalidArgument,
                    "null entity deletion was accepted");
            });
        }

        private static void CancellationPreservesTerminalFailure()
        {
            FakeWorldService fake = new FakeWorldService();
            InWorld(fake, delegate
            {
                Rage.EntitySpawnRequest<Rage.Vehicle> request = Rage.World.SpawnVehicle(TestModel, TestPosition, 0);
                Assert(request.Cancel() == RequestState.Cancelled && request.Status == NativeCallStatus.Cancelled
                    && request.IsTerminal && request.MayHaveStarted, "cancelled result was not forwarded");
                Rage.Vehicle vehicle;
                Assert(!request.TryGetEntity(out vehicle) && vehicle == null, "cancelled spawn exposed an entity");
                Assert(request.Poll() == RequestState.Cancelled && request.Cancel() == RequestState.Cancelled
                    && fake.CancelCalls == 1 && fake.PollCalls == 0, "cancelled request retried host service");
            });
        }

        private static void MalformedHostSnapshotsCannotProduceEntities()
        {
            string[] modes = { "bad-size", "bad-version", "wrong-model", "unknown-status", "unknown-state",
                "reserved", "unknown-flags", "half-request", "entity-on-requested", "wrong-owner",
                "wrong-request", "zero-entity", "half-entity", "ready-error" };
            foreach (string mode in modes)
            {
                FakeWorldService fake = new FakeWorldService();
                fake.Malformed = mode;
                InWorld(fake, delegate
                {
                    Rage.EntitySpawnRequest<Rage.Ped> request = Rage.World.SpawnPed(TestModel, TestPosition, 0);
                    if (!request.IsTerminal) request.Poll();
                    if (!request.IsTerminal) request.Poll();
                    Rage.Ped ped;
                    Assert(request.State == RequestState.Failed && request.Status == NativeCallStatus.BadState
                        && request.IsTerminal && !request.TryGetEntity(out ped) && ped == null,
                        mode + " host snapshot produced an entity or escaped validation");
                    int calls = fake.TotalCalls;
                    request.Poll();
                    request.Cancel();
                    Assert(fake.TotalCalls == calls, mode + " failure did not remain terminal");
                });
            }

            string[] readinessModes = { "readiness-size", "readiness-version", "readiness-model",
                "readiness-value", "readiness-error", "readiness-status" };
            foreach (string mode in readinessModes)
            {
                FakeWorldService fake = new FakeWorldService();
                fake.Malformed = mode;
                InWorld(fake, delegate
                {
                    ModelReadiness readiness = Rage.World.GetModelReadiness(TestModel);
                    Assert(!readiness.IsReady && readiness.Status == NativeCallStatus.BadState,
                        mode + " escaped readiness validation");
                });
            }
        }

        private static void ForeignContextsCannotDeleteOrRetargetEntities()
        {
            FakeLifecycleService original = new FakeLifecycleService();
            Probe owner = new Probe();
            Rage.EntitySpawnRequest<Rage.Ped> request = null;
            owner.Load = delegate { request = Rage.World.SpawnPed(TestModel, TestPosition, 0); };
            IManagedProgramV1 host = owner;
            FakeLifecycleService foreign = new FakeLifecycleService();
            Rage.Ped ped = null;
            try
            {
                host.OnLoad(new PluginContextV1(null, null, original));
                InWorld(foreign, delegate
                {
                    Assert(request.Poll() == RequestState.Pending && request.Poll() == RequestState.Ready
                        && request.TryGetEntity(out ped), "captured request could not complete");
                    Assert(original.PollCalls == 2 && foreign.TotalCalls == 0,
                        "request was retargeted to the current foreign world");
                    Assert(Rage.World.DeleteEntity(ped) == NativeCallStatus.StaleRequest
                        && original.DeleteCalls == 0 && foreign.DeleteCalls == 0,
                        "foreign context entered either lifecycle service");
                });
                Assert(Rage.World.DeleteEntity(ped) == NativeCallStatus.Unsupported && original.DeleteCalls == 0,
                    "unbound deletion entered its captured service");
                InWorld(original, delegate
                {
                    Assert(Rage.World.DeleteEntity(ped) == NativeCallStatus.StaleRequest && original.DeleteCalls == 0,
                        "a separate context sharing the service bypassed world ownership");
                });
                owner.Tick = delegate
                {
                    Assert(Rage.World.DeleteEntity(ped) == NativeCallStatus.Ok && original.DeleteCalls == 1
                        && foreign.DeleteCalls == 0, "original owner could not delete its wrapper");
                };
                host.OnTick(new TickV1(1, 0.01, 0));
            }
            finally
            {
                host.OnUnload();
            }
        }

        private static void DeletionRequiresLifecycleAndPreservesTombstones()
        {
            FakeWorldService noLifecycle = new FakeWorldService();
            InWorld(noLifecycle, delegate
            {
                Rage.Ped ped = ReadyPed();
                Assert(Rage.World.DeleteEntity(ped) == NativeCallStatus.Unsupported,
                    "world without lifecycle reported deletion success");
            });
            FakeLifecycleService fake = new FakeLifecycleService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                Assert(Rage.World.DeleteEntity(ped, 0) == NativeCallStatus.InvalidArgument
                    && Rage.World.DeleteEntity(ped, 60001u) == NativeCallStatus.InvalidArgument
                    && fake.DeleteCalls == 0, "invalid deletion timeout reached the host");
                fake.DeleteStatus = NativeCallStatus.TimedOut;
                Assert(Rage.World.DeleteEntity(ped) == NativeCallStatus.TimedOut && fake.DeleteCalls == 1,
                    "uncertain deletion status was rewritten");
                fake.DeleteStatus = (NativeCallStatus)12345;
                Assert(Rage.World.DeleteEntity(ped) == NativeCallStatus.BadState && fake.DeleteCalls == 2,
                    "unknown deletion status was accepted");
                fake.DeleteStatus = NativeCallStatus.Ok;
                Assert(Rage.World.DeleteEntity(ped) == NativeCallStatus.Ok && fake.DeleteCalls == 3,
                    "uncertain deletion created a premature tombstone");
                Assert(Rage.World.DeleteEntity(ped) == NativeCallStatus.StaleRequest && fake.DeleteCalls == 3,
                    "confirmed deletion replay reentered host service");
                Assert(Rage.World.DeleteEntity(ped, 0) == NativeCallStatus.InvalidArgument && fake.DeleteCalls == 3,
                    "tombstone bypassed timeout validation");
            });
        }

        private static void DeleteAliasPreservesLifecycleFailuresAndTombstones()
        {
            FakeWorldService noLifecycle = new FakeWorldService();
            InWorld(noLifecycle, delegate
            {
                Rage.Ped ped = ReadyPed();
                Assert(Rage.World.Delete(ped) == NativeCallStatus.Unsupported,
                    "Delete alias reported success without an explicit lifecycle backend");
            });
            FakeLifecycleService fake = new FakeLifecycleService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                Assert(Rage.World.Delete(ped, 1234u) == NativeCallStatus.Ok
                    && fake.DeleteCalls == 1 && fake.LastDeleteTimeout == 1234u
                    && fake.LastDeletedGeneration == FakeWorldService.EntityGeneration
                    && fake.LastDeletedIssuance == 1UL,
                    "Delete alias did not forward the opaque identity and timeout");
                Assert(Rage.World.Delete(ped) == NativeCallStatus.StaleRequest && fake.DeleteCalls == 1,
                    "Delete alias did not preserve the confirmed deletion tombstone");

                Rage.Ped other = ReadyPed();
                fake.DeleteStatus = NativeCallStatus.TimedOut;
                Assert(Rage.World.Delete(other) == NativeCallStatus.TimedOut && fake.DeleteCalls == 2,
                    "Delete alias rewrote an uncertain lifecycle status");
                fake.DeleteStatus = (NativeCallStatus)12345;
                Assert(Rage.World.Delete(other) == NativeCallStatus.BadState && fake.DeleteCalls == 3,
                    "Delete alias accepted an unknown lifecycle status");
                fake.DeleteStatus = NativeCallStatus.Ok;
                Assert(Rage.World.Delete(other) == NativeCallStatus.Ok && fake.DeleteCalls == 4
                    && Rage.World.Delete(other) == NativeCallStatus.StaleRequest && fake.DeleteCalls == 4,
                    "Delete alias did not create a tombstone after confirmed deletion");
                Assert(Rage.World.Delete(other, 0) == NativeCallStatus.InvalidArgument && fake.DeleteCalls == 4,
                    "Delete alias bypassed timeout validation");
            });

            FakeLifecycleService original = new FakeLifecycleService();
            FakeLifecycleService foreign = new FakeLifecycleService();
            Rage.Ped captured = null;
            Probe owner = new Probe();
            Rage.EntitySpawnRequest<Rage.Ped> request = null;
            owner.Load = delegate { request = Rage.World.CreatePed(TestModel, TestPosition, 0); };
            IManagedProgramV1 host = owner;
            try
            {
                host.OnLoad(new PluginContextV1(null, null, original));
                InWorld(foreign, delegate
                {
                    Assert(request.Poll() == RequestState.Pending && request.Poll() == RequestState.Ready
                        && request.TryGetEntity(out captured), "Delete alias foreign fixture did not produce a ped");
                    Assert(Rage.World.Delete(captured) == NativeCallStatus.StaleRequest
                        && original.DeleteCalls == 0 && foreign.DeleteCalls == 0,
                        "Delete alias entered a foreign lifecycle backend");
                });
                Assert(Rage.World.Delete(captured) == NativeCallStatus.Unsupported && original.DeleteCalls == 0,
                    "unbound Delete alias entered its captured backend");
            }
            finally
            {
                host.OnUnload();
            }
        }

        private static void EntitySnapshotsAreCopiedAndSeparateFromSpawnMetadata()
        {
            FakeWorldService noSnapshotService = new FakeWorldService();
            InWorld(noSnapshotService, delegate
            {
                Rage.Ped unsupportedPed = ReadyPed();
                EntitySnapshotV1 unsupported = Rage.World.GetEntity(unsupportedPed);
                Assert(unsupported.Status == NativeCallStatus.Unsupported,
                    "missing snapshot companion did not return Unsupported");
                EntitySnapshotV1 missing;
                Assert(!Rage.World.TryGetEntitySnapshot(unsupportedPed, out missing)
                    && missing.Status == NativeCallStatus.Unsupported,
                    "missing snapshot companion produced a snapshot");
                Assert(noSnapshotService.SnapshotCalls == 0,
                    "missing snapshot companion was entered");
            });

            FakeSnapshotService fake = new FakeSnapshotService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                fake.Snapshot = new EntitySnapshotV1(FakeWorldService.EntityGeneration, 1,
                    NativeCallStatus.Ok, EntityKindV1.Ped, 0x0123456789ABCDEFUL,
                    new WorldPositionV1(900.5f, -7.25f, 19.75f), 144.5f);

                EntitySnapshotV1 snapshot = Rage.World.GetEntity(ped);
                Assert(snapshot.Status == NativeCallStatus.Ok
                    && snapshot.EntityGeneration == FakeWorldService.EntityGeneration
                    && snapshot.EntityIssuance == 1
                    && snapshot.Kind == EntityKindV1.Ped
                    && snapshot.ModelKey == 0x0123456789ABCDEFUL
                    && snapshot.Position.X == 900.5f && snapshot.Position.Y == -7.25f
                    && snapshot.Position.Z == 19.75f && snapshot.HeadingDegrees == 144.5f,
                    "copied entity snapshot was lost or changed");
                Assert(fake.SnapshotCalls == 1 && fake.LastSnapshotGeneration == FakeWorldService.EntityGeneration
                    && fake.LastSnapshotIssuance == 1,
                    "snapshot service did not receive the original opaque identity pair");

                EntitySnapshotV1 tried;
                Assert(Rage.World.TryGetEntitySnapshot(ped, out tried) && tried.Status == NativeCallStatus.Ok
                    && tried.Position.X == 900.5f,
                    "TryGetEntitySnapshot did not return a successful copy");
                EntitySnapshotV1 sentinelSnapshot;
                Assert(Sentinel.ManagedRuntimeContext.CurrentContext.World.TryGetEntitySnapshot(
                    ped.Reference, out sentinelSnapshot) && sentinelSnapshot.Status == NativeCallStatus.Ok
                    && sentinelSnapshot.Position.X == 900.5f,
                    "Sentinel.World did not expose the validated entity snapshot");

                EntitySnapshotV1 changedCopy = snapshot;
                changedCopy.Position.X = -1000;
                Assert(fake.Snapshot.Position.X == 900.5f,
                    "modifying a returned value changed the synthetic source snapshot");
                Assert(ped.SpawnSnapshot.Model == TestModel && ped.SpawnSnapshot.Position.X == 83.25f
                    && ped.SpawnSnapshot.HeadingDegrees == 271.75f
                    && snapshot.Position.X != ped.SpawnSnapshot.Position.X,
                    "live snapshot was confused with spawn submission metadata");
            });
        }

        private static void EntityPropertiesReadCurrentCopiedSnapshots()
        {
            FakeSnapshotService fake = new FakeSnapshotService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                fake.Snapshot = new EntitySnapshotV1(FakeWorldService.EntityGeneration, 1,
                    NativeCallStatus.Ok, EntityKindV1.Ped, 0x1111222233334444UL,
                    new WorldPositionV1(901.5f, -8.25f, 17.75f), 145.5f);
                WorldPosition position = ped.Position;
                Assert(position.X == 901.5f && position.Y == -8.25f && position.Z == 17.75f,
                    "Entity.Position did not read the current copied service snapshot");
                Assert(ped.Model.Value == 0x1111222233334444UL,
                    "Entity.Model did not read the current copied service snapshot");
                Assert(fake.SnapshotCalls == 2 && fake.LastSnapshotGeneration == FakeWorldService.EntityGeneration
                    && fake.LastSnapshotIssuance == 1,
                    "Entity properties did not query the original opaque identity for each read");

                fake.Snapshot = new EntitySnapshotV1(FakeWorldService.EntityGeneration, 1,
                    NativeCallStatus.Ok, EntityKindV1.Ped, 0x5555666677778888UL,
                    new WorldPositionV1(-30.5f, 0.25f, 902.75f), -89.5f);
                position = ped.Position;
                Assert(position.X == -30.5f && position.Y == 0.25f && position.Z == 902.75f
                    && ped.Model.Value == 0x5555666677778888UL,
                    "Entity properties fell back to cached spawn data instead of a new service snapshot");
                Assert(fake.SnapshotCalls == 4, "Entity properties cached an earlier service snapshot");
                Assert(ped.SpawnSnapshot.Position.X == 83.25f && ped.SpawnSnapshot.Model == TestModel,
                    "reading current properties rewrote immutable spawn metadata");
            });
        }

        private static void EntityPropertiesPreserveBackendFailureStatuses()
        {
            NativeCallStatus[] statuses = { NativeCallStatus.Unsupported, NativeCallStatus.NotFound,
                NativeCallStatus.TimedOut, NativeCallStatus.StaleRequest, NativeCallStatus.Fault };
            foreach (NativeCallStatus status in statuses)
            {
                FakeSnapshotService fake = new FakeSnapshotService();
                InWorld(fake, delegate
                {
                    Rage.Ped ped = ReadyPed();
                    fake.Snapshot = new EntitySnapshotV1(FakeWorldService.EntityGeneration, 1, status);
                    AssertNativeFailure(delegate { WorldPosition ignored = ped.Position; }, status, "Entity.Position");
                    AssertNativeFailure(delegate { ModelKey ignored = ped.Model; }, status, "Entity.Model");
                    Assert(fake.SnapshotCalls == 2, status + " snapshot failure was cached or skipped");
                    Assert(ped.SpawnSnapshot.Position.X == 83.25f && ped.SpawnSnapshot.Model == TestModel,
                        status + " snapshot failure silently fell back to spawn metadata");
                });
            }

            FakeWorldService absent = new FakeWorldService();
            InWorld(absent, delegate
            {
                Rage.Ped ped = ReadyPed();
                AssertNativeFailure(delegate { WorldPosition ignored = ped.Position; },
                    NativeCallStatus.Unsupported, "Entity.Position");
                AssertNativeFailure(delegate { ModelKey ignored = ped.Model; },
                    NativeCallStatus.Unsupported, "Entity.Model");
                Assert(absent.SnapshotCalls == 0,
                    "Entity properties without a snapshot backend entered or fabricated a service");
            });
        }

        private static void EntitySnapshotsRejectMismatchedTypedKinds()
        {
            FakeSnapshotService fake = new FakeSnapshotService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                Rage.EntitySpawnRequest<Rage.Vehicle> request = Rage.World.CreateVehicle(TestModel, TestPosition, 0);
                Assert(request.Poll() == RequestState.Pending && request.Poll() == RequestState.Ready,
                    "typed snapshot vehicle fixture did not become Ready");
                Rage.Vehicle vehicle;
                Assert(request.TryGetEntity(out vehicle), "typed snapshot vehicle fixture missing");

                fake.Snapshot = new EntitySnapshotV1(FakeWorldService.EntityGeneration, 2,
                    NativeCallStatus.Ok, EntityKindV1.Vehicle, 0x123456789ABCDEF0UL,
                    new WorldPositionV1(-1.5f, 22.75f, 3f), 10f);
                Assert(vehicle.Position.X == -1.5f && vehicle.Position.Y == 22.75f
                    && vehicle.Position.Z == 3f && vehicle.Model.Value == 0x123456789ABCDEF0UL,
                    "matching vehicle snapshot did not preserve copied values");

                Rage.Entity[] entities = { ped, vehicle };
                for (int index = 0; index < entities.Length; index++)
                {
                    Rage.Entity entity = entities[index];
                    fake.Snapshot = new EntitySnapshotV1(FakeWorldService.EntityGeneration, (ulong)index + 1,
                        NativeCallStatus.Ok, index == 0 ? EntityKindV1.Vehicle : EntityKindV1.Ped,
                        0x123456789ABCDEF0UL, new WorldPositionV1(1f, 2f, 3f), 10f);
                    Assert(Rage.World.GetEntity(entity).Status == NativeCallStatus.BadState,
                        "a mismatched known kind was accepted for a typed entity wrapper");
                    EntitySnapshotV1 ignored;
                    Assert(!Rage.World.TryGetEntitySnapshot(entity, out ignored)
                        && ignored.Status == NativeCallStatus.BadState,
                        "TryGetEntitySnapshot accepted a mismatched known kind");
                    AssertNativeFailure(delegate { GC.KeepAlive(entity.Position); },
                        NativeCallStatus.BadState, "Entity.Position");
                    AssertNativeFailure(delegate { GC.KeepAlive(entity.Model); },
                        NativeCallStatus.BadState, "Entity.Model");
                }
            });
        }

        private static void MalformedEntitySnapshotsFailClosed()
        {
            string[] modes = { "snapshot-size", "snapshot-version", "snapshot-generation",
                "snapshot-issuance", "snapshot-status", "snapshot-kind", "snapshot-reserved",
                "snapshot-model", "snapshot-position", "snapshot-heading", "snapshot-error-payload" };
            foreach (string mode in modes)
            {
                FakeSnapshotService fake = new FakeSnapshotService();
                fake.MalformedSnapshot = mode;
                InWorld(fake, delegate
                {
                    Rage.Ped ped = ReadyPed();
                    EntitySnapshotV1 snapshot = Rage.World.GetEntity(ped);
                    Assert(snapshot.Status == NativeCallStatus.BadState,
                        mode + " malformed snapshot escaped facade validation");
                    EntitySnapshotV1 tried;
                    Assert(!Rage.World.TryGetEntitySnapshot(ped, out tried)
                        && tried.Status == NativeCallStatus.BadState,
                        mode + " malformed snapshot was accepted by TryGetEntitySnapshot");
                    AssertNativeFailure(delegate { WorldPosition ignored = ped.Position; },
                        NativeCallStatus.BadState, "Entity.Position");
                    AssertNativeFailure(delegate { ModelKey ignored = ped.Model; },
                        NativeCallStatus.BadState, "Entity.Model");
                });
            }

            FakeSnapshotService invalid = new FakeSnapshotService();
            InWorld(invalid, delegate
            {
                EntityRef[] references = { EntityRef.Empty, new EntityRef(1, 0), new EntityRef(0, 1) };
                foreach (EntityRef reference in references)
                {
                    EntitySnapshotV1 snapshot = Sentinel.ManagedRuntimeContext.CurrentContext.World.GetEntity(reference);
                    Assert(snapshot.Status == NativeCallStatus.InvalidArgument,
                        "incomplete entity identity was accepted");
                }
                Assert(invalid.SnapshotCalls == 0, "invalid generation/issuance reached snapshot service");
            });
        }

        private static void EntitySnapshotsRejectForeignWorldAndPostDelete()
        {
            FakeSnapshotService original = new FakeSnapshotService();
            FakeSnapshotService foreign = new FakeSnapshotService();
            Probe owner = new Probe();
            Rage.EntitySpawnRequest<Rage.Ped> request = null;
            Rage.Ped ped = null;
            owner.Load = delegate { request = Rage.World.SpawnPed(TestModel, TestPosition, 0); };
            owner.Tick = delegate
            {
                Assert(Rage.World.DeleteEntity(ped) == NativeCallStatus.Ok,
                    "snapshot tombstone fixture delete failed");
                int calls = original.SnapshotCalls;
                EntitySnapshotV1 afterDelete = Rage.World.GetEntity(ped);
                EntitySnapshotV1 tried;
                Assert(afterDelete.Status == NativeCallStatus.StaleRequest
                    && !Rage.World.TryGetEntitySnapshot(ped, out tried)
                    && tried.Status == NativeCallStatus.StaleRequest
                    && original.SnapshotCalls == calls,
                    "post-delete snapshot did not fail locally as StaleRequest");
                AssertNativeFailure(delegate { WorldPosition ignored = ped.Position; },
                    NativeCallStatus.StaleRequest, "Entity.Position");
                AssertNativeFailure(delegate { ModelKey ignored = ped.Model; },
                    NativeCallStatus.StaleRequest, "Entity.Model");
                Assert(original.SnapshotCalls == calls, "post-delete Entity properties reentered the snapshot service");
            };
            IManagedProgramV1 host = owner;
            try
            {
                host.OnLoad(new PluginContextV1(null, null, original));
                InWorld(foreign, delegate
                {
                    Assert(request.Poll() == RequestState.Pending && request.Poll() == RequestState.Ready
                        && request.TryGetEntity(out ped), "foreign snapshot fixture could not complete spawn");
                    int originalCalls = original.SnapshotCalls;
                    EntitySnapshotV1 snapshot = Rage.World.GetEntity(ped);
                    EntitySnapshotV1 tried;
                    Assert(snapshot.Status == NativeCallStatus.StaleRequest
                        && !Rage.World.TryGetEntitySnapshot(ped, out tried)
                        && tried.Status == NativeCallStatus.StaleRequest
                        && original.SnapshotCalls == originalCalls && foreign.SnapshotCalls == 0,
                        "foreign originating World entered snapshot service");
                    AssertNativeFailure(delegate { WorldPosition ignored = ped.Position; },
                        NativeCallStatus.StaleRequest, "Entity.Position");
                    AssertNativeFailure(delegate { ModelKey ignored = ped.Model; },
                        NativeCallStatus.StaleRequest, "Entity.Model");
                    Assert(original.SnapshotCalls == originalCalls && foreign.SnapshotCalls == 0,
                        "foreign Entity properties entered either snapshot service");
                });
                int unboundCalls = original.SnapshotCalls;
                AssertNativeFailure(delegate { WorldPosition ignored = ped.Position; },
                    NativeCallStatus.Unsupported, "Entity.Position");
                AssertNativeFailure(delegate { ModelKey ignored = ped.Model; },
                    NativeCallStatus.Unsupported, "Entity.Model");
                Assert(original.SnapshotCalls == unboundCalls, "unbound Entity properties entered the captured service");
                InWorld(original, delegate
                {
                    AssertNativeFailure(delegate { WorldPosition ignored = ped.Position; },
                        NativeCallStatus.StaleRequest, "Entity.Position");
                    AssertNativeFailure(delegate { ModelKey ignored = ped.Model; },
                        NativeCallStatus.StaleRequest, "Entity.Model");
                    Assert(original.SnapshotCalls == unboundCalls,
                        "separate context sharing a service bypassed Entity property ownership");
                });
                host.OnTick(new TickV1(1, 0.01, 0));
            }
            finally
            {
                host.OnUnload();
            }
        }

        private static void UnsupportedEntityStateNeverInfersLiveValues()
        {
            FakeSnapshotService fake = new FakeSnapshotService();
            Rage.Ped captured = null;
            InWorld(fake, delegate
            {
                captured = ReadyPed();
                int calls = fake.TotalCalls;
                AssertUnsupportedEntityState(captured);
                Assert(fake.TotalCalls == calls,
                    "unsupported entity state inferred values from the heading, identity or spawn request");
                fake.Snapshot = new EntitySnapshotV1(FakeWorldService.EntityGeneration, 1, NativeCallStatus.NotFound);
                AssertUnsupportedEntityState(captured);
                Assert(fake.TotalCalls == calls, "NotFound snapshot was treated as an existence proof");
                Assert(Rage.World.Delete(captured) == NativeCallStatus.Ok, "unsupported state tombstone fixture failed");
                AssertUnsupportedEntityState(captured, NativeCallStatus.StaleRequest);
                Assert(fake.TotalCalls == calls, "a deletion tombstone was treated as an existence backend");
            });
            AssertUnsupportedEntityState(captured);
            Rage.EntityRotation rotation = new Rage.EntityRotation(-30.5f, 0.25f, 270.75f);
            Assert(rotation.XDegrees == -30.5f && rotation.YDegrees == 0.25f && rotation.ZDegrees == 270.75f,
                "rotation value changed its supplied XYZ degree components");
        }

        private static void AssertUnsupportedEntityState(Rage.Entity entity)
        {
            AssertUnsupportedEntityState(entity, NativeCallStatus.Unsupported);
        }

        private static void AssertUnsupportedEntityState(Rage.Entity entity, NativeCallStatus expectedStatus)
        {
            AssertNativeFailure(delegate { Rage.EntityRotation ignored = entity.Rotation; },
                expectedStatus, "Entity.Rotation");
            AssertNativeFailure(delegate { int ignored = entity.Health; },
                expectedStatus, "Entity.Health");
            AssertNativeFailure(delegate { int ignored = entity.MaxHealth; },
                expectedStatus, "Entity.MaxHealth");
            AssertNativeFailure(delegate { int ignored = entity.Handle; },
                expectedStatus, "Entity.Handle");
            AssertNativeFailure(delegate { entity.Exists(); },
                expectedStatus, "Entity.Exists");
            AssertNativeFailure(delegate { bool ignored = entity.IsDead; },
                expectedStatus, "Entity.IsDead");
            AssertNativeFailure(delegate { bool ignored = entity.IsInVehicle; },
                expectedStatus, "Entity.IsInVehicle");
            AssertNativeFailure(delegate { bool ignored = entity.IsPositionFrozen; },
                expectedStatus, "Entity.IsPositionFrozen");
        }

        private static void SpawnSnapshotIsImmutableSubmissionMetadata()
        {
            FakeLifecycleService fake = new FakeLifecycleService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                Rage.SpawnSnapshot snapshot = ped.SpawnSnapshot;
                Assert(snapshot.Model.Value == 0xFEDCBA9876543210UL && snapshot.Position.X == 83.25f
                    && snapshot.Position.Y == -17.5f && snapshot.Position.Z == 0.125f
                    && snapshot.HeadingDegrees == 271.75f, "submission metadata changed");
                int calls = fake.TotalCalls;
                Assert(object.ReferenceEquals(snapshot, ped.SpawnSnapshot) && fake.TotalCalls == calls,
                    "reading submission metadata entered host service");
                Assert(Rage.World.DeleteEntity(ped) == NativeCallStatus.Ok, "snapshot fixture delete failed");
                Assert(object.ReferenceEquals(snapshot, ped.SpawnSnapshot) && snapshot.Model == TestModel
                    && snapshot.Position.X == 83.25f && snapshot.HeadingDegrees == 271.75f,
                    "deletion mutated the original submission metadata");
            });
            AssertReadOnlyProperties(typeof(Rage.SpawnSnapshot), new string[] { "Model", "Position", "HeadingDegrees" });
            AssertReadOnlyProperties(typeof(Rage.Entity),
                new string[] { "Reference", "SpawnSnapshot", "Position", "Model", "HeadingDegrees", "Rotation", "Health", "MaxHealth",
                    "Handle", "TitleHandle", "IsDead", "IsInVehicle", "IsPositionFrozen", "CurrentVehicle" });
            AssertReadOnlyProperties(typeof(Rage.Ped),
                new string[] { "Reference", "SpawnSnapshot", "Position", "Model", "HeadingDegrees", "Rotation", "Health", "MaxHealth",
                    "Handle", "TitleHandle", "IsDead", "IsInVehicle", "IsPositionFrozen", "CurrentVehicle",
                    "Gender", "IsHuman", "WeaponHash", "Armor" });
            AssertReadOnlyProperties(typeof(Rage.Vehicle),
                new string[] { "Reference", "SpawnSnapshot", "Position", "Model", "HeadingDegrees", "Rotation", "Health", "MaxHealth",
                    "Handle", "TitleHandle", "IsDead", "IsInVehicle", "IsPositionFrozen", "CurrentVehicle",
                    "IsEngineRunning", "IsPlane", "IsHelicopter", "IsBike", "Occupants",
                    "PrimaryColor", "SecondaryColor", "Speed" });
            AssertReadOnlyProperties(typeof(Rage.Object),
                new string[] { "Reference", "SpawnSnapshot", "Position", "Model", "HeadingDegrees", "Rotation", "Health", "MaxHealth",
                    "Handle", "TitleHandle", "IsDead", "IsInVehicle", "IsPositionFrozen", "CurrentVehicle", "IsFragment" });
            Assert(typeof(Rage.Ped).IsSealed && typeof(Rage.Vehicle).IsSealed && typeof(Rage.Object).IsSealed
                && typeof(Rage.Ped).BaseType == typeof(Rage.Entity)
                && typeof(Rage.Vehicle).BaseType == typeof(Rage.Entity)
                && typeof(Rage.Object).BaseType == typeof(Rage.Entity), "typed entity shape changed");
            Assert(typeof(Rage.Entity).GetConstructors().Length == 0 && typeof(Rage.Ped).GetConstructors().Length == 0
                && typeof(Rage.Vehicle).GetConstructors().Length == 0 && typeof(Rage.Object).GetConstructors().Length == 0,
                "public constructors can fabricate entity wrappers");
        }

        private static void EntityStateSuccessReadsEveryField()
        {
            FakeEntityWorldService fake = new FakeEntityWorldService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                fake.StatesByIssuance[1] = MakeState(1, EntityKindV1.Ped);
                EntityStateV1 pedState = fake.StatesByIssuance[1];
                pedState.IsDead = true;
                pedState.IsPositionFrozen = true;
                pedState.IsInVehicle = true;
                pedState.RelatedVehicles = new EntitySnapshotV1[] {
                    MakeRow(77, EntityKindV1.Vehicle, new WorldPositionV1(7f, 8f, 9f)) };

                int calls = fake.StateCalls;
                Rage.EntityRotation rotation = ped.Rotation;
                Assert(rotation.XDegrees == 12.5f && rotation.YDegrees == -3.25f && rotation.ZDegrees == 270f,
                    "Entity.Rotation did not read the advertised copied rotation");
                Assert(fake.StateCalls == calls + 1 && fake.LastStateGeneration == FakeWorldService.EntityGeneration
                    && fake.LastStateIssuance == 1,
                    "Entity.Rotation did not query the original opaque identity exactly once");
                Assert(ped.Health == 187 && ped.MaxHealth == 200 && ped.Handle == 4242,
                    "Entity health fields did not read copied state values");
                Assert(fake.StateCalls == calls + 4, "Entity health properties cached a state instead of re-querying");
                Assert(ped.Exists() && ped.IsDead && ped.IsInVehicle && ped.IsPositionFrozen,
                    "Entity boolean state fields did not read copied state values");

                Rage.Vehicle current = ped.CurrentVehicle;
                Assert(current != null && current.SpawnSnapshot == null,
                    "Entity.CurrentVehicle fabricated spawn metadata or returned no vehicle");
                fake.Snapshot = new EntitySnapshotV1(FakeWorldService.EntityGeneration, 77,
                    NativeCallStatus.Ok, EntityKindV1.Vehicle, 0x7777777777777777UL,
                    new WorldPositionV1(7f, 8f, 9f), 10f);
                Assert(current.Position.X == 7f && current.Position.Y == 8f && current.Position.Z == 9f
                    && current.Model.Value == 0x7777777777777777UL,
                    "Entity.CurrentVehicle did not wrap the related vehicle identity");
                pedState.IsInVehicle = false;
                pedState.RelatedVehicles = new EntitySnapshotV1[0];
                Rage.Vehicle missingVehicle;
                Assert(!ped.TryGetCurrentVehicle(out missingVehicle) && missingVehicle == null, "absent current vehicle");
                Assert(ped.CurrentVehicle == null, "successful absent current vehicle did not return null");

                Assert(ped.Gender == PedGenderV1.Female && ped.IsHuman
                    && ped.WeaponHash == 0xABCDEF0123456789UL && ped.Armor == 37,
                    "Ped state fields did not read copied state values");
                pedState.Gender = PedGenderV1.Male;
                Assert(ped.Gender == PedGenderV1.Male, "Ped.Gender did not read a fresh copied value");
                pedState.Gender = PedGenderV1.Unknown;
                Assert(ped.Gender == PedGenderV1.Unknown, "Ped.Gender rejected the advertised Unknown value");

                Rage.Vehicle vehicle = ReadyVehicle();
                fake.StatesByIssuance[2] = MakeState(2, EntityKindV1.Vehicle);
                EntityStateV1 vehicleState = fake.StatesByIssuance[2];
                vehicleState.IsEngineRunning = true;
                vehicleState.IsPlane = true;
                vehicleState.IsBike = true;
                calls = fake.StateCalls;
                Assert(vehicle.IsEngineRunning && vehicle.IsPlane && !vehicle.IsHelicopter && vehicle.IsBike,
                    "Vehicle class/engine state did not read copied state values");
                Assert(fake.StateCalls == calls + 4, "Vehicle state properties cached a state instead of re-querying");

                vehicleState.Occupants = new EntitySnapshotV1[] {
                    MakeRow(81, EntityKindV1.Ped, new WorldPositionV1(1f, 1f, 1f)),
                    MakeRow(82, EntityKindV1.Ped, new WorldPositionV1(2f, 2f, 2f)) };
                Rage.Ped[] occupants = vehicle.Occupants;
                Assert(occupants.Length == 2 && occupants[0].SpawnSnapshot == null && occupants[1].SpawnSnapshot == null,
                    "Vehicle.Occupants lost rows or fabricated spawn metadata");
                fake.StatesByIssuance[81] = MakeState(81, EntityKindV1.Ped);
                fake.StatesByIssuance[81].Armor = 55;
                fake.StatesByIssuance[82] = MakeState(82, EntityKindV1.Ped);
                fake.StatesByIssuance[82].Gender = PedGenderV1.Male;
                Assert(occupants[0].Armor == 55 && occupants[1].Gender == PedGenderV1.Male,
                    "Vehicle.Occupants wrapped identities in the wrong order");
                vehicleState.Occupants = new EntitySnapshotV1[0];
                Assert(vehicle.Occupants != null && vehicle.Occupants.Length == 0,
                    "successful absent Occupants did not return an empty array");

                Assert(vehicle.PrimaryColor == 0x11223344u && vehicle.SecondaryColor == 0x55667788u
                    && vehicle.Speed == 12.5f, "Vehicle color/speed state did not read copied values");

                fake.QueriesByKind[EntityKindV1.Object] = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { MakeRow(91, EntityKindV1.Object, new WorldPositionV1(3f, 3f, 3f)) });
                Rage.Object[] objects = Rage.World.GetAllObjects();
                Assert(objects.Length == 1 && objects[0].SpawnSnapshot == null,
                    "query-wrapped Object lost its row or fabricated spawn metadata");
                fake.StatesByIssuance[91] = MakeState(91, EntityKindV1.Object);
                fake.StatesByIssuance[91].IsFragment = true;
                Assert(objects[0].IsFragment, "Object.IsFragment did not read copied state");
                fake.StatesByIssuance[91].IsFragment = false;
                Assert(!objects[0].IsFragment, "Object.IsFragment cached an earlier state");
            });
        }

        private static void EntityStateMissingFieldsAreUnsupported()
        {
            FakeEntityWorldService fake = new FakeEntityWorldService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                fake.StatesByIssuance[1] = MakeState(1, EntityKindV1.Ped);
                fake.StatesByIssuance[1].Fields = EntityFieldsV1.None;
                AssertNativeFailure(delegate { Rage.EntityRotation ignored = ped.Rotation; },
                    NativeCallStatus.Unsupported, "Entity.Rotation");
                AssertNativeFailure(delegate { int ignored = ped.Health; },
                    NativeCallStatus.Unsupported, "Entity.Health");
                AssertNativeFailure(delegate { int ignored = ped.MaxHealth; },
                    NativeCallStatus.Unsupported, "Entity.MaxHealth");
                AssertNativeFailure(delegate { int ignored = ped.Handle; },
                    NativeCallStatus.Unsupported, "Entity.Handle");
                AssertNativeFailure(delegate { ped.Exists(); },
                    NativeCallStatus.Unsupported, "Entity.Exists");
                AssertNativeFailure(delegate { bool ignored = ped.IsDead; },
                    NativeCallStatus.Unsupported, "Entity.IsDead");
                AssertNativeFailure(delegate { bool ignored = ped.IsInVehicle; },
                    NativeCallStatus.Unsupported, "Entity.IsInVehicle");
                AssertNativeFailure(delegate { bool ignored = ped.IsPositionFrozen; },
                    NativeCallStatus.Unsupported, "Entity.IsPositionFrozen");
                AssertNativeFailure(delegate { Rage.Vehicle ignored = ped.CurrentVehicle; },
                    NativeCallStatus.Unsupported, "Entity.CurrentVehicle");
                AssertNativeFailure(delegate { PedGenderV1 ignored = ped.Gender; },
                    NativeCallStatus.Unsupported, "Ped.Gender");
                AssertNativeFailure(delegate { bool ignored = ped.IsHuman; },
                    NativeCallStatus.Unsupported, "Ped.IsHuman");
                AssertNativeFailure(delegate { ulong ignored = ped.WeaponHash; },
                    NativeCallStatus.Unsupported, "Ped.WeaponHash");
                AssertNativeFailure(delegate { int ignored = ped.Armor; },
                    NativeCallStatus.Unsupported, "Ped.Armor");
                Assert(fake.StateCalls == 13, "missing-field refusals did not consult the service exactly once per read");

                fake.StatesByIssuance[1].Fields = EntityFieldsV1.Health;
                Assert(ped.Health == 187, "advertised Health field was refused");
                AssertNativeFailure(delegate { Rage.EntityRotation ignored = ped.Rotation; },
                    NativeCallStatus.Unsupported, "Entity.Rotation");
                AssertNativeFailure(delegate { int ignored = ped.MaxHealth; },
                    NativeCallStatus.Unsupported, "Entity.MaxHealth");
                AssertNativeFailure(delegate { PedGenderV1 ignored = ped.Gender; },
                    NativeCallStatus.Unsupported, "Ped.Gender");
                Assert(fake.StateCalls == 17, "partial-field refusals did not consult the service exactly once per read");

                Rage.Vehicle vehicle = ReadyVehicle();
                fake.StatesByIssuance[2] = MakeState(2, EntityKindV1.Vehicle);
                fake.StatesByIssuance[2].Fields = EntityFieldsV1.None;
                AssertNativeFailure(delegate { bool ignored = vehicle.IsEngineRunning; },
                    NativeCallStatus.Unsupported, "Vehicle.IsEngineRunning");
                AssertNativeFailure(delegate { bool ignored = vehicle.IsPlane; },
                    NativeCallStatus.Unsupported, "Vehicle.IsPlane");
                AssertNativeFailure(delegate { bool ignored = vehicle.IsHelicopter; },
                    NativeCallStatus.Unsupported, "Vehicle.IsHelicopter");
                AssertNativeFailure(delegate { bool ignored = vehicle.IsBike; },
                    NativeCallStatus.Unsupported, "Vehicle.IsBike");
                AssertNativeFailure(delegate { Rage.Ped[] ignored = vehicle.Occupants; },
                    NativeCallStatus.Unsupported, "Vehicle.Occupants");
                AssertNativeFailure(delegate { uint ignored = vehicle.PrimaryColor; },
                    NativeCallStatus.Unsupported, "Vehicle.PrimaryColor");
                AssertNativeFailure(delegate { uint ignored = vehicle.SecondaryColor; },
                    NativeCallStatus.Unsupported, "Vehicle.SecondaryColor");
                AssertNativeFailure(delegate { float ignored = vehicle.Speed; },
                    NativeCallStatus.Unsupported, "Vehicle.Speed");
                Assert(fake.StateCalls == 25, "missing vehicle-field refusals were cached or skipped");

                fake.StatesByIssuance[2].Fields = EntityFieldsV1.VehicleClass;
                fake.StatesByIssuance[2].IsPlane = true;
                Assert(vehicle.IsPlane && !vehicle.IsHelicopter && !vehicle.IsBike,
                    "VehicleClass flag did not advertise the class fields");
                AssertNativeFailure(delegate { float ignored = vehicle.Speed; },
                    NativeCallStatus.Unsupported, "Vehicle.Speed");
                AssertNativeFailure(delegate { uint ignored = vehicle.PrimaryColor; },
                    NativeCallStatus.Unsupported, "Vehicle.PrimaryColor");
                fake.StatesByIssuance[2].Fields = EntityFieldsV1.Colors;
                Assert(vehicle.PrimaryColor == 0x11223344u && vehicle.SecondaryColor == 0x55667788u,
                    "Colors flag did not advertise both color fields");
                AssertNativeFailure(delegate { bool ignored = vehicle.IsEngineRunning; },
                    NativeCallStatus.Unsupported, "Vehicle.IsEngineRunning");
                fake.StatesByIssuance[2].Fields = EntityFieldsV1.Occupants;
                Rage.Ped[] occupants = vehicle.Occupants;
                Assert(occupants != null && occupants.Length == 0,
                    "Occupants flag did not advertise an empty successful array");
                Assert(fake.StateCalls == 34, "partial vehicle-field reads changed service contact");

                fake.QueriesByKind[EntityKindV1.Object] = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { MakeRow(91, EntityKindV1.Object, new WorldPositionV1(3f, 3f, 3f)) });
                Rage.Object[] objects = Rage.World.GetAllObjects();
                fake.StatesByIssuance[91] = MakeState(91, EntityKindV1.Object);
                fake.StatesByIssuance[91].Fields = EntityFieldsV1.None;
                AssertNativeFailure(delegate { bool ignored = objects[0].IsFragment; },
                    NativeCallStatus.Unsupported, "Object.IsFragment");
                Assert(fake.StateCalls == 35, "missing Object field refusal was cached or skipped");

                fake.StatesByIssuance[1].Fields = EntityFieldsV1.Health;
                fake.StatesByIssuance[1].Gender = (PedGenderV1)77;
                fake.StatesByIssuance[1].RotationDegrees = new WorldPositionV1(float.NaN, 0f, 0f);
                fake.StatesByIssuance[1].Speed = float.NaN;
                Assert(ped.Health == 187, "unadvertised malformed scalars poisoned an advertised field");
                AssertNativeFailure(delegate { Rage.EntityRotation ignored = ped.Rotation; },
                    NativeCallStatus.Unsupported, "Entity.Rotation");
                AssertNativeFailure(delegate { PedGenderV1 ignored = ped.Gender; },
                    NativeCallStatus.Unsupported, "Ped.Gender");
                Assert(fake.StateCalls == 38, "scrubbed unadvertised-field reads changed service contact");
            });
        }

        private static void EntityStateFailuresPreserveStatusAndMalformedFailClosed()
        {
            NativeCallStatus[] statuses = { NativeCallStatus.NotFound, NativeCallStatus.TimedOut,
                NativeCallStatus.Fault, NativeCallStatus.StaleRequest, NativeCallStatus.Unsupported,
                NativeCallStatus.LimitExceeded };
            foreach (NativeCallStatus status in statuses)
            {
                FakeEntityWorldService fake = new FakeEntityWorldService();
                InWorld(fake, delegate
                {
                    Rage.Ped ped = ReadyPed();
                    fake.StatesByIssuance[1] = MakeFailureState(1, status);
                    AssertNativeFailure(delegate { Rage.EntityRotation ignored = ped.Rotation; }, status, "Entity.Rotation");
                    AssertNativeFailure(delegate { int ignored = ped.Health; }, status, "Entity.Health");
                    Assert(fake.StateCalls == 2, status + " state failure was cached, retried locally, or rewritten");
                });
            }

            string[] modes = { "state-null", "state-version", "state-status", "state-generation",
                "state-issuance", "state-unknown-flags", "state-rotation-nan", "state-speed-nan",
                "state-speed-negative", "state-health-negative", "state-handle-zero", "state-armor-negative",
                "state-gender-unknown", "state-related-null", "state-related-kind", "state-relation-disagree",
                "state-occupants-null", "state-occupants-cap", "state-error-payload", "state-kind-unknown",
                "state-pedflag-on-vehicle" };
            foreach (string mode in modes)
            {
                FakeEntityWorldService fake = new FakeEntityWorldService();
                InWorld(fake, delegate
                {
                    Rage.Ped ped = ReadyPed();
                    Rage.Vehicle vehicle = ReadyVehicle();
                    fake.StatesByIssuance[1] = MakeState(1, EntityKindV1.Ped);
                    fake.StatesByIssuance[2] = MakeState(2, EntityKindV1.Vehicle);
                    fake.MalformedState = mode;
                    if (mode == "state-rotation-nan")
                    {
                        AssertNativeFailure(delegate { Rage.EntityRotation ignored = ped.Rotation; },
                            NativeCallStatus.BadState, "Entity.Rotation");
                    }
                    else if (mode == "state-speed-nan" || mode == "state-speed-negative")
                    {
                        AssertNativeFailure(delegate { float ignored = vehicle.Speed; },
                            NativeCallStatus.BadState, "Vehicle.Speed");
                    }
                    else if (mode == "state-occupants-null" || mode == "state-occupants-cap")
                    {
                        AssertNativeFailure(delegate { Rage.Ped[] ignored = vehicle.Occupants; },
                            NativeCallStatus.BadState, "Vehicle.Occupants");
                    }
                    else if (mode == "state-gender-unknown")
                    {
                        AssertNativeFailure(delegate { PedGenderV1 ignored = ped.Gender; },
                            NativeCallStatus.BadState, "Ped.Gender");
                    }
                    else if (mode == "state-related-null" || mode == "state-related-kind")
                    {
                        AssertNativeFailure(delegate { Rage.Vehicle ignored = ped.CurrentVehicle; },
                            NativeCallStatus.BadState, "Entity.CurrentVehicle");
                    }
                    else if (mode == "state-relation-disagree")
                    {
                        AssertNativeFailure(delegate { bool ignored = ped.IsInVehicle; },
                            NativeCallStatus.BadState, "Entity.IsInVehicle");
                    }
                    else if (mode == "state-armor-negative")
                    {
                        AssertNativeFailure(delegate { int ignored = ped.Armor; },
                            NativeCallStatus.BadState, "Ped.Armor");
                    }
                    else if (mode == "state-handle-zero")
                    {
                        AssertNativeFailure(delegate { int ignored = ped.Handle; },
                            NativeCallStatus.BadState, "Entity.Handle");
                    }
                    else if (mode == "state-pedflag-on-vehicle")
                    {
                        AssertNativeFailure(delegate { int ignored = vehicle.Health; },
                            NativeCallStatus.BadState, "Entity.Health");
                    }
                    else
                    {
                        AssertNativeFailure(delegate { int ignored = ped.Health; },
                            NativeCallStatus.BadState, "Entity.Health");
                    }
                    Assert(fake.StateCalls == 1, mode + " malformed state was not consulted exactly once");
                });
            }

            FakeEntityWorldService payloadFake = new FakeEntityWorldService();
            InWorld(payloadFake, delegate
            {
                Rage.Ped ped = ReadyPed();
                EntityStateV1 failure = MakeFailureState(1, NativeCallStatus.TimedOut);
                failure.Health = 5;
                payloadFake.StatesByIssuance[1] = failure;
                AssertNativeFailure(delegate { int ignored = ped.Health; },
                    NativeCallStatus.BadState, "Entity.Health");
                failure.Fields = EntityFieldsV1.Health;
                failure.Health = 0;
                AssertNativeFailure(delegate { int ignored = ped.Health; },
                    NativeCallStatus.BadState, "Entity.Health");
                Assert(payloadFake.StateCalls == 2,
                    "payload-bearing state failures preserved a status instead of failing closed");
            });

            FakeEntityWorldService relationFake = new FakeEntityWorldService();
            InWorld(relationFake, delegate
            {
                Rage.Ped ped = ReadyPed();
                Rage.Vehicle vehicle = ReadyVehicle();
                relationFake.StatesByIssuance[1] = MakeState(1, EntityKindV1.Ped);
                relationFake.StatesByIssuance[1].Fields = EntityFieldsV1.Health;
                relationFake.StatesByIssuance[1].RelatedVehicles = null;
                AssertNativeFailure(delegate { int ignored = ped.Health; },
                    NativeCallStatus.BadState, "Entity.Health");
                relationFake.StatesByIssuance[1].RelatedVehicles = new EntitySnapshotV1[0];
                relationFake.StatesByIssuance[2] = MakeState(2, EntityKindV1.Vehicle);
                relationFake.StatesByIssuance[2].Fields = EntityFieldsV1.Health;
                relationFake.StatesByIssuance[2].Occupants = null;
                AssertNativeFailure(delegate { int ignored = vehicle.Health; },
                    NativeCallStatus.BadState, "Entity.Health");
                Assert(relationFake.StateCalls == 2,
                    "malformed relation arrays were scrubbed away when their field was unadvertised");
            });
        }

        private static void EntityStateAcceptsNonVehicleSpeedOnlyInViseMode()
        {
            FakeViseEntityWorldService fake = new FakeViseEntityWorldService();
            EntityFieldsV1 fields = EntityFieldsV1.Rotation | EntityFieldsV1.Health
                | EntityFieldsV1.Exists | EntityFieldsV1.Speed;
            InWorld(fake, delegate
            {
                Sentinel.World world = Sentinel.ManagedRuntimeContext.CurrentContext.World;
                foreach (EntityKindV1 kind in new[] { EntityKindV1.Ped, EntityKindV1.Object })
                {
                    ulong issuance = (ulong)kind;
                    fake.StatesByIssuance[issuance] = new EntityStateV1
                    {
                        Snapshot = MakeRow(issuance, kind, new WorldPositionV1(1f, 2f, 3f)),
                        Fields = fields,
                        RotationDegrees = new WorldPositionV1(10f, 20f, 30f),
                        Health = 80,
                        Exists = true,
                        Speed = 3.25f
                    };
                    EntityRef reference = new EntityRef(FakeWorldService.EntityGeneration, issuance);
                    fake.ViseMode = false;
                    Assert(world.GetEntityState(reference).Snapshot.Status == NativeCallStatus.BadState,
                        "legacy entity state must not advertise non-vehicle speed");

                    fake.ViseMode = true;
                    EntityStateV1 accepted = world.GetEntityState(reference);
                    Assert(accepted.Snapshot.Status == NativeCallStatus.Ok && accepted.Fields == fields
                        && accepted.Speed == 3.25f && accepted.Health == 80 && accepted.Exists,
                        "VISE entity state lost its observed speed or base fields");
                }
            });
        }

        private static void ViseFullTitleHandlePreservesBothWordsWithoutLegacyTruncation()
        {
            FakeViseEntityWorldService fake = new FakeViseEntityWorldService();
            fake.ViseMode = true;
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                EntityFieldsV1 fields = EntityFieldsV1.Rotation | EntityFieldsV1.Exists
                    | EntityFieldsV1.Health | EntityFieldsV1.Speed | EntityFieldsV1.FullHandle;
                fake.StatesByIssuance[1] = new EntityStateV1
                {
                    Snapshot = MakeRow(1, EntityKindV1.Ped, new WorldPositionV1(1f, 2f, 3f)),
                    Fields = fields,
                    RotationDegrees = new WorldPositionV1(1f, 2f, 3f),
                    Health = 187,
                    Exists = true,
                    Speed = 0f,
                    HandleLow = 0xFEDCBA9876543210UL,
                    HandleHigh = 0x8123456789ABCDEFUL
                };

                Rage.EntityHandle titleHandle = ped.TitleHandle;
                Assert(titleHandle.Low == 0xFEDCBA9876543210UL
                    && titleHandle.High == 0x8123456789ABCDEFUL
                    && titleHandle.IsValid,
                    "the live title handle lost or truncated one of its 64-bit words");
                AssertNativeFailure(delegate { int ignored = ped.Handle; },
                    NativeCallStatus.Unsupported, "Entity.Handle");

                EntityStateV1 copied = Sentinel.ManagedRuntimeContext.CurrentContext.World
                    .GetEntityState(ped.Reference);
                Assert(copied.Snapshot.Status == NativeCallStatus.Ok
                    && copied.HandleLow == 0xFEDCBA9876543210UL
                    && copied.HandleHigh == 0x8123456789ABCDEFUL
                    && copied.NativeHandleLow == copied.HandleLow
                    && copied.NativeHandleHigh == copied.HandleHigh,
                    "the validated copied state did not preserve the complete title handle in both field pairs");

                // High word only, carried by the B pair: still a complete
                // observed handle, mirrored into the native pair.
                fake.StatesByIssuance[1].HandleLow = 0;
                fake.StatesByIssuance[1].HandleHigh = 0x8123456789ABCDEFUL;
                fake.StatesByIssuance[1].NativeHandleLow = 0;
                fake.StatesByIssuance[1].NativeHandleHigh = 0;
                Rage.EntityHandle highOnly = ped.TitleHandle;
                Assert(highOnly.Low == 0 && highOnly.High == 0x8123456789ABCDEFUL && highOnly.IsValid,
                    "a high-word-only title handle was rejected or lost its high word");
                copied = Sentinel.ManagedRuntimeContext.CurrentContext.World.GetEntityState(ped.Reference);
                Assert(copied.HandleLow == 0 && copied.HandleHigh == highOnly.High
                    && copied.NativeHandleLow == 0 && copied.NativeHandleHigh == highOnly.High,
                    "a high-word-only handle was not mirrored into both field pairs");

                // Words carried only by the native pair (the other
                // producer) merge into the same validated handle.
                fake.StatesByIssuance[1].HandleLow = 0;
                fake.StatesByIssuance[1].HandleHigh = 0;
                fake.StatesByIssuance[1].NativeHandleLow = 0x0123456789ABCDEFUL;
                fake.StatesByIssuance[1].NativeHandleHigh = 0xFEDCBA9876543210UL;
                Rage.EntityHandle nativeOnly = ped.TitleHandle;
                Assert(nativeOnly.Low == 0x0123456789ABCDEFUL
                    && nativeOnly.High == 0xFEDCBA9876543210UL && nativeOnly.IsValid,
                    "a native-pair-only title handle was not merged");
                copied = Sentinel.ManagedRuntimeContext.CurrentContext.World.GetEntityState(ped.Reference);
                Assert(copied.HandleLow == nativeOnly.Low && copied.HandleHigh == nativeOnly.High
                    && copied.NativeHandleLow == nativeOnly.Low && copied.NativeHandleHigh == nativeOnly.High,
                    "a native-pair handle was not mirrored into both field pairs");

                // Disagreeing pairs are malformed; neither pair wins.
                fake.StatesByIssuance[1].HandleLow = 0xAAAAAAAAAAAAAAAAUL;
                fake.StatesByIssuance[1].HandleHigh = 0x8123456789ABCDEFUL;
                fake.StatesByIssuance[1].NativeHandleLow = 0xBBBBBBBBBBBBBBBBUL;
                fake.StatesByIssuance[1].NativeHandleHigh = 0x8123456789ABCDEFUL;
                AssertNativeFailure(delegate { GC.KeepAlive(ped.TitleHandle); },
                    NativeCallStatus.BadState, "Entity.TitleHandle");
                copied = Sentinel.ManagedRuntimeContext.CurrentContext.World.GetEntityState(ped.Reference);
                Assert(copied.Snapshot.Status == NativeCallStatus.BadState && copied.Handle == 0
                    && copied.HandleLow == 0 && copied.HandleHigh == 0
                    && copied.NativeHandleLow == 0 && copied.NativeHandleHigh == 0,
                    "disagreeing handle pairs escaped validation or leaked payload on failure");

                // A payload-bearing stale failure carries no handle
                // payload out of validation; a clean stale failure keeps
                // its status and stays handle-free.
                EntitySnapshotV1 staleRow = MakeRow(1, EntityKindV1.Ped, new WorldPositionV1(1f, 2f, 3f));
                staleRow.Status = NativeCallStatus.StaleRequest;
                fake.StatesByIssuance[1].Snapshot = staleRow;
                fake.StatesByIssuance[1].HandleLow = 0xFEDCBA9876543210UL;
                fake.StatesByIssuance[1].HandleHigh = 0x8123456789ABCDEFUL;
                fake.StatesByIssuance[1].NativeHandleLow = 0xFEDCBA9876543210UL;
                fake.StatesByIssuance[1].NativeHandleHigh = 0x8123456789ABCDEFUL;
                AssertNativeFailure(delegate { GC.KeepAlive(ped.TitleHandle); },
                    NativeCallStatus.BadState, "Entity.TitleHandle");
                copied = Sentinel.ManagedRuntimeContext.CurrentContext.World.GetEntityState(ped.Reference);
                Assert(copied.Snapshot.Status == NativeCallStatus.BadState
                    && copied.HandleLow == 0 && copied.HandleHigh == 0
                    && copied.NativeHandleLow == 0 && copied.NativeHandleHigh == 0,
                    "a payload-bearing stale state leaked handle words");
                fake.StatesByIssuance[1] = MakeFailureState(1, NativeCallStatus.StaleRequest);
                copied = Sentinel.ManagedRuntimeContext.CurrentContext.World.GetEntityState(ped.Reference);
                Assert(copied.Snapshot.Status == NativeCallStatus.StaleRequest
                    && copied.HandleLow == 0 && copied.HandleHigh == 0
                    && copied.NativeHandleLow == 0 && copied.NativeHandleHigh == 0,
                    "a clean stale failure lost its status or gained handle words");

                fake.StatesByIssuance[1].HandleLow = 0;
                fake.StatesByIssuance[1].HandleHigh = 0;
                fake.StatesByIssuance[1].NativeHandleLow = 0;
                fake.StatesByIssuance[1].NativeHandleHigh = 0;
                Assert(titleHandle.Low == 0xFEDCBA9876543210UL
                    && titleHandle.High == 0x8123456789ABCDEFUL,
                    "a previously returned title handle changed when service state changed");
            });
        }

        private static void EntityStateWrongKindFailsClosed()
        {
            FakeEntityWorldService fake = new FakeEntityWorldService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                Rage.Vehicle vehicle = ReadyVehicle();
                fake.StatesByIssuance[1] = MakeState(1, EntityKindV1.Vehicle);
                AssertNativeFailure(delegate { int ignored = ped.Health; },
                    NativeCallStatus.BadState, "Entity.Health");
                AssertNativeFailure(delegate { PedGenderV1 ignored = ped.Gender; },
                    NativeCallStatus.BadState, "Ped.Gender");
                fake.StatesByIssuance[2] = MakeState(2, EntityKindV1.Ped);
                AssertNativeFailure(delegate { int ignored = vehicle.Health; },
                    NativeCallStatus.BadState, "Entity.Health");
                AssertNativeFailure(delegate { float ignored = vehicle.Speed; },
                    NativeCallStatus.BadState, "Vehicle.Speed");
                fake.QueriesByKind[EntityKindV1.Object] = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { MakeRow(91, EntityKindV1.Object, new WorldPositionV1(3f, 3f, 3f)) });
                Rage.Object[] objects = Rage.World.GetAllObjects();
                fake.StatesByIssuance[91] = MakeState(91, EntityKindV1.Ped);
                AssertNativeFailure(delegate { bool ignored = objects[0].IsFragment; },
                    NativeCallStatus.BadState, "Object.IsFragment");
                Assert(fake.StateCalls == 5, "wrong-kind state refusals did not consult the service once per read");
            });
        }

        private static void EntityMutationsForwardCopiedValuesWithoutRetries()
        {
            FakeEntityWorldService fake = new FakeEntityWorldService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                Rage.Vehicle vehicle = ReadyVehicle();
                fake.QueriesByKind[EntityKindV1.Object] = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { MakeRow(91, EntityKindV1.Object, new WorldPositionV1(3f, 3f, 3f)) });
                Rage.Object obj = Rage.World.GetAllObjects()[0];

                Assert(ped.SetPosition(new WorldPosition(10f, -20f, 30.5f)) == NativeCallStatus.Ok,
                    "SetPosition refused a valid copied position");
                AssertLastMutation(fake, EntityMutationKindV1.SetPosition, 1UL);
                Assert(fake.LastMutation.Vector.X == 10f && fake.LastMutation.Vector.Y == -20f
                    && fake.LastMutation.Vector.Z == 30.5f && fake.LastMutation.Integer == 0
                    && fake.LastMutation.ModelKey == 0 && !fake.LastMutation.Boolean,
                    "SetPosition payload was not copied and normalized");
                Assert(ped.SetRotation(new Rage.EntityRotation(1f, 2f, 270f)) == NativeCallStatus.Ok,
                    "SetRotation refused a valid copied rotation");
                AssertLastMutation(fake, EntityMutationKindV1.SetRotation, 1UL);
                Assert(fake.LastMutation.Vector.X == 1f && fake.LastMutation.Vector.Y == 2f
                    && fake.LastMutation.Vector.Z == 270f, "SetRotation payload was not copied");
                Assert(ped.SetHealth(0) == NativeCallStatus.Ok, "SetHealth refused zero");
                AssertLastMutation(fake, EntityMutationKindV1.SetHealth, 1UL);
                Assert(fake.LastMutation.Integer == 0 && fake.LastMutation.Vector.X == 0
                    && fake.LastMutation.ModelKey == 0 && !fake.LastMutation.Boolean,
                    "SetHealth payload was not copied and normalized");
                Assert(ped.SetHealth(200) == NativeCallStatus.Ok, "SetHealth refused a valid value");
                Assert(fake.LastMutation.Integer == 200, "SetHealth payload changed");
                Assert(ped.SetModel(new ModelKey(0x9999AAAACCCCDDDDUL)) == NativeCallStatus.Ok,
                    "SetModel refused a valid model");
                AssertLastMutation(fake, EntityMutationKindV1.SetModel, 1UL);
                Assert(fake.LastMutation.ModelKey == 0x9999AAAACCCCDDDDUL && fake.LastMutation.Integer == 0,
                    "SetModel payload was not copied and normalized");
                Assert(ped.TaskWander() == NativeCallStatus.Ok, "TaskWander refused");
                AssertLastMutation(fake, EntityMutationKindV1.TaskWander, 1UL);
                Assert(fake.LastMutation.Integer == 0 && fake.LastMutation.Vector.X == 0
                    && fake.LastMutation.ModelKey == 0 && !fake.LastMutation.Boolean,
                    "TaskWander carried an invented payload");
                Assert(ped.TaskStandStill(4500) == NativeCallStatus.Ok, "TaskStandStill refused a valid duration");
                AssertLastMutation(fake, EntityMutationKindV1.TaskStandStill, 1UL);
                Assert(fake.LastMutation.Integer == 4500, "TaskStandStill duration changed");
                Assert(ped.TaskStandStill(0) == NativeCallStatus.Ok, "TaskStandStill refused zero duration");
                Assert(fake.LastMutation.Integer == 0, "TaskStandStill zero duration changed");
                Assert(ped.Kill() == NativeCallStatus.Ok, "Kill refused");
                AssertLastMutation(fake, EntityMutationKindV1.Kill, 1UL);
                Assert(vehicle.SetEngineRunning(true) == NativeCallStatus.Ok, "SetEngineRunning(true) refused");
                AssertLastMutation(fake, EntityMutationKindV1.SetEngineRunning, 2UL);
                Assert(fake.LastMutation.Boolean && fake.LastMutation.Integer == 0,
                    "SetEngineRunning(true) payload was not copied and normalized");
                Assert(vehicle.SetEngineRunning(false) == NativeCallStatus.Ok, "SetEngineRunning(false) refused");
                Assert(!fake.LastMutation.Boolean, "SetEngineRunning(false) payload changed");
                Assert(vehicle.SetPosition(new WorldPosition(1f, 1f, 1f)) == NativeCallStatus.Ok,
                    "inherited SetPosition refused on a vehicle");
                AssertLastMutation(fake, EntityMutationKindV1.SetPosition, 2UL);
                Assert(obj.SetPhysicsActive(true) == NativeCallStatus.Ok, "Object.SetPhysicsActive(true) refused");
                AssertLastMutation(fake, EntityMutationKindV1.SetPhysicsActive, 91UL);
                Assert(fake.LastMutation.Boolean, "SetPhysicsActive(true) payload changed");
                Assert(obj.SetPhysicsActive(false) == NativeCallStatus.Ok, "Object.SetPhysicsActive(false) refused");
                Assert(!fake.LastMutation.Boolean, "SetPhysicsActive(false) payload changed");
                Assert(fake.MutateCalls == 14 && fake.Mutations.Count == 14,
                    "successful mutations were retried, skipped, or merged");

                fake.MutateStatus = NativeCallStatus.TimedOut;
                Assert(ped.SetHealth(50) == NativeCallStatus.TimedOut && fake.MutateCalls == 15,
                    "TimedOut mutation was retried automatically or rewritten");
                fake.MutateStatus = NativeCallStatus.Fault;
                Assert(ped.Kill() == NativeCallStatus.Fault && fake.MutateCalls == 16,
                    "Fault mutation was retried automatically or rewritten");
                fake.MutateStatus = (NativeCallStatus)12345;
                Assert(ped.TaskWander() == NativeCallStatus.BadState && fake.MutateCalls == 17,
                    "unknown mutation status was accepted");
                fake.MutateStatus = NativeCallStatus.Unsupported;
                Assert(vehicle.SetEngineRunning(true) == NativeCallStatus.Unsupported && fake.MutateCalls == 18,
                    "service Unsupported mutation status was rewritten");
                fake.MutateStatus = NativeCallStatus.Ok;
                Assert(ped.SetHealth(51) == NativeCallStatus.Ok && fake.MutateCalls == 19
                    && fake.LastMutation.Integer == 51, "mutation after failures did not forward exactly once");
            });
        }

        private static void EntityMutationsRejectInvalidArgumentsLocally()
        {
            FakeEntityWorldService fake = new FakeEntityWorldService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                Assert(ped.SetPosition(new WorldPosition(float.NaN, 0f, 0f)) == NativeCallStatus.InvalidArgument,
                    "SetPosition accepted a NaN coordinate");
                Assert(ped.SetPosition(new WorldPosition(0f, float.PositiveInfinity, 0f)) == NativeCallStatus.InvalidArgument,
                    "SetPosition accepted an infinite coordinate");
                Assert(ped.SetRotation(new Rage.EntityRotation(float.NaN, 0f, 0f)) == NativeCallStatus.InvalidArgument,
                    "SetRotation accepted a NaN component");
                Assert(ped.SetRotation(new Rage.EntityRotation(0f, 0f, float.NegativeInfinity)) == NativeCallStatus.InvalidArgument,
                    "SetRotation accepted an infinite component");
                Assert(ped.SetHealth(-1) == NativeCallStatus.InvalidArgument, "SetHealth accepted a negative value");
                Assert(ped.SetModel(new ModelKey(0)) == NativeCallStatus.InvalidArgument, "SetModel accepted a zero model");
                Assert(ped.TaskStandStill(-1) == NativeCallStatus.InvalidArgument,
                    "TaskStandStill accepted a negative duration");
                Assert(ped.TaskStandStill(int.MinValue) == NativeCallStatus.InvalidArgument,
                    "TaskStandStill accepted an extreme negative duration");
                Assert(fake.MutateCalls == 0 && fake.Mutations.Count == 0,
                    "an invalid mutation entered the entity service");
            });
        }

        private static void EntityMembersWrongWorldStaleAndNoCallbackUnsupported()
        {
            FakeEntityWorldService original = new FakeEntityWorldService();
            FakeEntityWorldService foreign = new FakeEntityWorldService();
            original.StatesByIssuance[1] = MakeState(1, EntityKindV1.Ped);
            Probe owner = new Probe();
            Rage.EntitySpawnRequest<Rage.Ped> request = null;
            Rage.Ped ped = null;
            owner.Load = delegate
            {
                request = Rage.World.SpawnPed(TestModel, TestPosition, 0);
            };
            owner.Tick = delegate
            {
                Assert(ped.Health == 187, "original owner lost its copied state access");
                Assert(ped.SetHealth(10) == NativeCallStatus.Ok, "original owner lost its copied mutation access");
            };
            IManagedProgramV1 host = owner;
            try
            {
                host.OnLoad(new PluginContextV1(null, null, original));
                InWorld(foreign, delegate
                {
                    Assert(request.Poll() == RequestState.Pending && request.Poll() == RequestState.Ready
                        && request.TryGetEntity(out ped), "wrong-world fixture could not complete its spawn");
                });
                int stateCalls = original.StateCalls;
                int mutateCalls = original.MutateCalls;
                AssertNativeFailure(delegate { int ignored = ped.Health; },
                    NativeCallStatus.Unsupported, "Entity.Health");
                Assert(ped.SetPosition(TestPosition) == NativeCallStatus.Unsupported,
                    "unbound mutation did not refuse as Unsupported");
                Assert(original.StateCalls == stateCalls && original.MutateCalls == mutateCalls,
                    "unbound entity use entered the captured service");

                InWorld(foreign, delegate
                {
                    AssertNativeFailure(delegate { Rage.EntityRotation ignored = ped.Rotation; },
                        NativeCallStatus.StaleRequest, "Entity.Rotation");
                    AssertNativeFailure(delegate { int ignored = ped.Health; },
                        NativeCallStatus.StaleRequest, "Entity.Health");
                    AssertNativeFailure(delegate { int ignored = ped.MaxHealth; },
                        NativeCallStatus.StaleRequest, "Entity.MaxHealth");
                    AssertNativeFailure(delegate { bool ignored = ped.IsDead; },
                        NativeCallStatus.StaleRequest, "Entity.IsDead");
                    AssertNativeFailure(delegate { bool ignored = ped.IsInVehicle; },
                        NativeCallStatus.StaleRequest, "Entity.IsInVehicle");
                    AssertNativeFailure(delegate { bool ignored = ped.IsPositionFrozen; },
                        NativeCallStatus.StaleRequest, "Entity.IsPositionFrozen");
                    AssertNativeFailure(delegate { Rage.Vehicle ignored = ped.CurrentVehicle; },
                        NativeCallStatus.StaleRequest, "Entity.CurrentVehicle");
                    AssertNativeFailure(delegate { PedGenderV1 ignored = ped.Gender; },
                        NativeCallStatus.StaleRequest, "Ped.Gender");
                    Assert(ped.SetPosition(TestPosition) == NativeCallStatus.StaleRequest,
                        "foreign SetPosition did not refuse as StaleRequest");
                    Assert(ped.SetHealth(1) == NativeCallStatus.StaleRequest,
                        "foreign SetHealth did not refuse as StaleRequest");
                    Assert(ped.TaskWander() == NativeCallStatus.StaleRequest,
                        "foreign TaskWander did not refuse as StaleRequest");
                    Assert(ped.Kill() == NativeCallStatus.StaleRequest,
                        "foreign Kill did not refuse as StaleRequest");
                    Assert(original.StateCalls == stateCalls && original.MutateCalls == mutateCalls
                        && foreign.StateCalls == 0 && foreign.MutateCalls == 0,
                        "foreign entity use entered either entity service");
                });
                InWorld(new FakeSnapshotService(), delegate
                {
                    AssertNativeFailure(delegate { int ignored = ped.Health; },
                        NativeCallStatus.StaleRequest, "Entity.Health");
                    Assert(ped.SetHealth(1) == NativeCallStatus.StaleRequest,
                        "wrong-world mutation with a missing entity service was not StaleRequest");
                });
                InWorld(original, delegate
                {
                    AssertNativeFailure(delegate { int ignored = ped.Health; },
                        NativeCallStatus.StaleRequest, "Entity.Health");
                    Assert(original.StateCalls == stateCalls && original.MutateCalls == mutateCalls,
                        "a separate context sharing the service bypassed entity ownership");
                });
                host.OnTick(new TickV1(1, 0.01, 0));
                Assert(original.StateCalls == stateCalls + 1 && original.MutateCalls == mutateCalls + 1,
                    "original owner tick did not consume exactly one state read and one mutation");
            }
            finally
            {
                host.OnUnload();
            }
        }

        private static void EntityStateAbsentServiceIsUnsupported()
        {
            FakeSnapshotService fake = new FakeSnapshotService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                Rage.Vehicle vehicle = ReadyVehicle();
                int snapshotCalls = fake.SnapshotCalls;
                AssertNativeFailure(delegate { Rage.EntityRotation ignored = ped.Rotation; },
                    NativeCallStatus.Unsupported, "Entity.Rotation");
                AssertNativeFailure(delegate { int ignored = ped.Health; },
                    NativeCallStatus.Unsupported, "Entity.Health");
                AssertNativeFailure(delegate { int ignored = ped.MaxHealth; },
                    NativeCallStatus.Unsupported, "Entity.MaxHealth");
                AssertNativeFailure(delegate { int ignored = ped.Handle; },
                    NativeCallStatus.Unsupported, "Entity.Handle");
                AssertNativeFailure(delegate { ped.Exists(); },
                    NativeCallStatus.Unsupported, "Entity.Exists");
                AssertNativeFailure(delegate { bool ignored = ped.IsDead; },
                    NativeCallStatus.Unsupported, "Entity.IsDead");
                AssertNativeFailure(delegate { bool ignored = ped.IsInVehicle; },
                    NativeCallStatus.Unsupported, "Entity.IsInVehicle");
                AssertNativeFailure(delegate { bool ignored = ped.IsPositionFrozen; },
                    NativeCallStatus.Unsupported, "Entity.IsPositionFrozen");
                AssertNativeFailure(delegate { Rage.Vehicle ignored = ped.CurrentVehicle; },
                    NativeCallStatus.Unsupported, "Entity.CurrentVehicle");
                AssertNativeFailure(delegate { PedGenderV1 ignored = ped.Gender; },
                    NativeCallStatus.Unsupported, "Ped.Gender");
                AssertNativeFailure(delegate { bool ignored = ped.IsHuman; },
                    NativeCallStatus.Unsupported, "Ped.IsHuman");
                AssertNativeFailure(delegate { ulong ignored = ped.WeaponHash; },
                    NativeCallStatus.Unsupported, "Ped.WeaponHash");
                AssertNativeFailure(delegate { int ignored = ped.Armor; },
                    NativeCallStatus.Unsupported, "Ped.Armor");
                AssertNativeFailure(delegate { bool ignored = vehicle.IsEngineRunning; },
                    NativeCallStatus.Unsupported, "Vehicle.IsEngineRunning");
                AssertNativeFailure(delegate { bool ignored = vehicle.IsPlane; },
                    NativeCallStatus.Unsupported, "Vehicle.IsPlane");
                AssertNativeFailure(delegate { float ignored = vehicle.Speed; },
                    NativeCallStatus.Unsupported, "Vehicle.Speed");
                Assert(ped.SetPosition(TestPosition) == NativeCallStatus.Unsupported,
                    "SetPosition without an entity service was not Unsupported");
                Assert(ped.SetRotation(new Rage.EntityRotation(0f, 0f, 0f)) == NativeCallStatus.Unsupported,
                    "SetRotation without an entity service was not Unsupported");
                Assert(ped.SetHealth(1) == NativeCallStatus.Unsupported,
                    "SetHealth without an entity service was not Unsupported");
                Assert(ped.SetModel(TestModel) == NativeCallStatus.Unsupported,
                    "SetModel without an entity service was not Unsupported");
                Assert(ped.TaskWander() == NativeCallStatus.Unsupported,
                    "TaskWander without an entity service was not Unsupported");
                Assert(ped.TaskStandStill(1) == NativeCallStatus.Unsupported,
                    "TaskStandStill without an entity service was not Unsupported");
                Assert(ped.Kill() == NativeCallStatus.Unsupported,
                    "Kill without an entity service was not Unsupported");
                Assert(vehicle.SetEngineRunning(true) == NativeCallStatus.Unsupported,
                    "SetEngineRunning without an entity service was not Unsupported");
                Assert(fake.SnapshotCalls == snapshotCalls,
                    "absent entity service fell back to the snapshot service for state");
                Assert(fake.DeleteCalls == 0, "absent entity service entered the lifecycle service");
            });

            FakeWorldService plain = new FakeWorldService();
            InWorld(plain, delegate
            {
                Rage.Ped ped = ReadyPed();
                int calls = plain.TotalCalls;
                AssertNativeFailure(delegate { int ignored = ped.Health; },
                    NativeCallStatus.Unsupported, "Entity.Health");
                Assert(ped.SetHealth(1) == NativeCallStatus.Unsupported,
                    "mutation with only a world service was not Unsupported");
                Assert(plain.TotalCalls == calls, "absent entity service entered the plain world service");
            });
        }

        private static void WorldQueriesReturnTypedWrappers()
        {
            FakeEntityWorldService fake = new FakeEntityWorldService();
            InWorld(fake, delegate
            {
                EntitySnapshotV1 pedRow1 = MakeRow(11, EntityKindV1.Ped, new WorldPositionV1(1f, 2f, 3f));
                EntitySnapshotV1 pedRow2 = MakeRow(12, EntityKindV1.Ped, new WorldPositionV1(4f, 5f, 6f));
                EntitySnapshotV1 vehicleRow1 = MakeRow(21, EntityKindV1.Vehicle, new WorldPositionV1(7f, 8f, 9f));
                EntitySnapshotV1 vehicleRow2 = MakeRow(22, EntityKindV1.Vehicle, new WorldPositionV1(10f, 11f, 12f));
                EntitySnapshotV1 objectRow = MakeRow(31, EntityKindV1.Object, new WorldPositionV1(13f, 14f, 15f));
                fake.QueriesByKind[EntityKindV1.Ped] = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { pedRow1, pedRow2 });
                fake.QueriesByKind[EntityKindV1.Vehicle] = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { vehicleRow1, vehicleRow2 });
                fake.QueriesByKind[EntityKindV1.Object] = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { objectRow });

                Rage.Ped[] peds = Rage.World.GetAllPeds();
                Assert(peds.Length == 2 && peds[0].SpawnSnapshot == null && peds[1].SpawnSnapshot == null
                    && peds[0].Reference.IsValid && peds[1].Reference.IsValid
                    && !object.ReferenceEquals(peds[0], peds[1]),
                    "GetAllPeds lost rows, identities, or fabricated spawn metadata");
                fake.Snapshot = pedRow1;
                Assert(peds[0].Position.X == 1f && peds[0].Position.Y == 2f && peds[0].Position.Z == 3f,
                    "GetAllPeds reordered or rewrote the first row");
                fake.Snapshot = pedRow2;
                Assert(peds[1].Position.X == 4f && peds[1].Position.Y == 5f && peds[1].Position.Z == 6f,
                    "GetAllPeds reordered or rewrote the second row");
                fake.StatesByIssuance[12] = MakeState(12, EntityKindV1.Ped);
                Assert(peds[1].Gender == PedGenderV1.Female,
                    "query-wrapped ped was not bound to its originating world state");

                Rage.Vehicle[] vehicles = Rage.World.GetAllVehicles();
                Assert(vehicles.Length == 2 && vehicles[0].SpawnSnapshot == null && vehicles[1].SpawnSnapshot == null
                    && vehicles[0].Reference.IsValid && vehicles[1].Reference.IsValid,
                    "GetAllVehicles lost rows or fabricated spawn metadata");
                fake.Snapshot = vehicleRow2;
                Assert(vehicles[1].Position.X == 10f && vehicles[1].Position.Y == 11f && vehicles[1].Position.Z == 12f,
                    "GetAllVehicles reordered or rewrote the second row");

                Rage.Object[] objects = Rage.World.GetAllObjects();
                Assert(objects.Length == 1 && objects[0].SpawnSnapshot == null && objects[0].Reference.IsValid,
                    "GetAllObjects lost its row or fabricated spawn metadata");
                fake.Snapshot = objectRow;
                Assert(objects[0].Position.X == 13f && objects[0].Position.Y == 14f && objects[0].Position.Z == 15f,
                    "GetAllObjects rewrote its row");

                Assert(fake.EntitiesCalls == 3 && fake.QueryKinds[0] == EntityKindV1.Ped
                    && fake.QueryKinds[1] == EntityKindV1.Vehicle && fake.QueryKinds[2] == EntityKindV1.Object,
                    "typed queries did not forward each kind exactly once");
            });
        }

        private static void WorldQueriesEmptySuccessReturnsEmptyOrNull()
        {
            FakeEntityWorldService fake = new FakeEntityWorldService();
            fake.QueriesByKind[EntityKindV1.Ped] = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[0]);
            fake.QueriesByKind[EntityKindV1.Vehicle] = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[0]);
            fake.QueriesByKind[EntityKindV1.Object] = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[0]);
            fake.QueriesByKind[EntityKindV1.None] = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[0]);
            fake.PlayerQuery = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[0]);
            InWorld(fake, delegate
            {
                WorldPosition origin = new WorldPosition(0f, 0f, 0f);
                Rage.Ped[] peds = Rage.World.GetAllPeds();
                Rage.Vehicle[] vehicles = Rage.World.GetAllVehicles();
                Rage.Object[] objects = Rage.World.GetAllObjects();
                Assert(peds != null && peds.Length == 0 && vehicles != null && vehicles.Length == 0
                    && objects != null && objects.Length == 0,
                    "successful empty typed queries did not return empty arrays");
                Assert(Rage.World.GetPedNear(origin, 10f) == null, "empty GetPedNear fabricated a ped");
                Assert(Rage.World.GetVehicleNear(origin, 10f) == null, "empty GetVehicleNear fabricated a vehicle");
                Assert(Rage.World.GetEntityNear(origin, 10f) == null, "empty GetEntityNear fabricated an entity");
                Assert(Rage.World.GetClosestPed(origin) == null, "empty GetClosestPed fabricated a ped");
                Assert(Rage.World.GetClosestVehicle(origin) == null, "empty GetClosestVehicle fabricated a vehicle");
                Assert(Rage.World.GetPlayerPed() == null, "empty player query fabricated a player ped");
                Assert(Rage.World.GetPlayerVehicle() == null, "empty player query fabricated a player vehicle");
                Assert(Rage.World.Player == null, "empty player query fabricated World.Player");
                Assert(fake.EntitiesCalls == 8 && fake.PlayerCalls == 3,
                    "empty successful queries did not consult the service once per call");
            });
        }

        private static void WorldNearAndClosestSelectNearestWithinRadius()
        {
            FakeEntityWorldService fake = new FakeEntityWorldService();
            InWorld(fake, delegate
            {
                WorldPosition origin = new WorldPosition(0f, 0f, 0f);
                EntitySnapshotV1 pedNear = MakeRow(11, EntityKindV1.Ped, new WorldPositionV1(2f, 0f, 0f));
                EntitySnapshotV1 pedMid = MakeRow(12, EntityKindV1.Ped, new WorldPositionV1(0f, 3f, 0f));
                EntitySnapshotV1 pedFar = MakeRow(13, EntityKindV1.Ped, new WorldPositionV1(10f, 0f, 0f));
                fake.QueriesByKind[EntityKindV1.Ped] = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { pedFar, pedMid, pedNear });

                EntitySnapshotV1 player = MakeRow(1, EntityKindV1.Ped, new WorldPositionV1());
                fake.PlayerQuery = new EntityQueryV1(NativeCallStatus.Ok, new[] { player });
                fake.QueriesByKind[EntityKindV1.Ped] = new EntityQueryV1(NativeCallStatus.Ok, new[] { player, pedNear, pedMid, pedFar });
                Assert(Rage.World.GetNearbyNpcs(origin, 3).Length == 2, "player exclusion or inclusive radius failed");
                Assert(Rage.World.GetNearbyNpcs(origin, 1).Length == 0, "player returned as NPC");
                EntitySnapshotV1 stale = MakeRow(21, EntityKindV1.Ped, new WorldPositionV1());
                stale.EntityGeneration++;
                fake.QueriesByKind[EntityKindV1.Ped] = new EntityQueryV1(NativeCallStatus.Ok, new[] { stale });
                AssertNativeFailure(delegate { Rage.World.GetNearbyNpcs(origin, 1); }, NativeCallStatus.StaleRequest, "World.GetNearbyNpcs");
                fake.QueriesByKind[EntityKindV1.Object] = new EntityQueryV1(NativeCallStatus.Ok, new[] { MakeRow(4, EntityKindV1.Object, new WorldPositionV1(10, 0, 0)) });
                Assert(Rage.World.GetNearbyObjects(new WorldPosition(10, 0, 0), 0).Length == 1, "shifted center ignored");
                fake.QueriesByKind[EntityKindV1.Object] = new EntityQueryV1(NativeCallStatus.StaleRequest, new EntitySnapshotV1[0]);
                AssertNativeFailure(delegate { Rage.World.GetNearbyObjects(origin, 1); }, NativeCallStatus.StaleRequest, "World.GetNearbyObjects");
                AssertNativeFailure(delegate { Rage.World.GetNearbyVehicles(origin, float.NaN); }, NativeCallStatus.InvalidArgument, "World.GetNearbyVehicles");
                fake.QueriesByKind[EntityKindV1.Ped] = new EntityQueryV1(NativeCallStatus.Ok, new[] { pedFar, pedMid, pedNear });
                Rage.Ped nearPed = Rage.World.GetPedNear(origin, 2.5f);
                Assert(nearPed != null && nearPed.SpawnSnapshot == null,
                    "GetPedNear returned nothing or fabricated spawn metadata");
                fake.Snapshot = pedNear;
                Assert(nearPed.Position.X == 2f, "GetPedNear did not select the nearest ped within radius");
                Assert(Rage.World.GetPedNear(origin, 1.5f) == null,
                    "GetPedNear returned a ped outside its radius");
                Rage.Ped closestPed = Rage.World.GetClosestPed(origin);
                Assert(closestPed != null, "GetClosestPed returned nothing for a nonempty query");
                fake.Snapshot = pedNear;
                Assert(closestPed.Position.X == 2f, "GetClosestPed did not select the nearest ped");
                Rage.Ped farPed = Rage.World.GetPedNear(new WorldPosition(9f, 0f, 0f), 2f);
                Assert(farPed != null, "GetPedNear missed a ped near a shifted center");
                fake.Snapshot = pedFar;
                Assert(farPed.Position.X == 10f, "GetPedNear did not select the ped near the shifted center");

                EntitySnapshotV1 vehicleNear = MakeRow(22, EntityKindV1.Vehicle, new WorldPositionV1(1f, 0f, 0f));
                EntitySnapshotV1 vehicleFar = MakeRow(21, EntityKindV1.Vehicle, new WorldPositionV1(0f, 0f, 4f));
                fake.QueriesByKind[EntityKindV1.Vehicle] = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { vehicleFar, vehicleNear });
                Assert(Rage.World.GetNearbyVehicles(origin, 3).Length == 1, "vertical distance ignored");
                Rage.Vehicle nearVehicle = Rage.World.GetVehicleNear(origin, 2f);
                Assert(nearVehicle != null && nearVehicle.SpawnSnapshot == null,
                    "GetVehicleNear returned nothing or fabricated spawn metadata");
                fake.Snapshot = vehicleNear;
                Assert(nearVehicle.Position.X == 1f, "GetVehicleNear did not select the nearest vehicle within radius");
                Rage.Vehicle closestVehicle = Rage.World.GetClosestVehicle(origin);
                Assert(closestVehicle != null, "GetClosestVehicle returned nothing for a nonempty query");
                fake.Snapshot = vehicleNear;
                Assert(closestVehicle.Position.X == 1f, "GetClosestVehicle did not select the nearest vehicle");

                EntitySnapshotV1 anyPed = MakeRow(11, EntityKindV1.Ped, new WorldPositionV1(5f, 0f, 0f));
                EntitySnapshotV1 anyVehicle = MakeRow(21, EntityKindV1.Vehicle, new WorldPositionV1(3f, 0f, 0f));
                EntitySnapshotV1 anyObject = MakeRow(31, EntityKindV1.Object, new WorldPositionV1(1f, 0f, 0f));
                fake.QueriesByKind[EntityKindV1.None] = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { anyPed, anyVehicle, anyObject });
                Rage.Entity anyNear = Rage.World.GetEntityNear(origin, 2f);
                Assert(anyNear is Rage.Object && anyNear.SpawnSnapshot == null,
                    "GetEntityNear did not select the nearest mixed-kind object");
                Assert(fake.LastQueryKind == EntityKindV1.None, "GetEntityNear did not query all kinds");
                Assert(Rage.World.GetEntityNear(origin, 0.5f) == null,
                    "GetEntityNear returned an entity outside its radius");
                Rage.Entity shiftedNear = Rage.World.GetEntityNear(new WorldPosition(4.9f, 0f, 0f), 1f);
                Assert(shiftedNear is Rage.Ped, "GetEntityNear did not select the ped near the shifted center");
                fake.Snapshot = anyPed;
                Assert(shiftedNear.Position.X == 5f, "GetEntityNear wrapped the wrong mixed-kind row");
            });
        }

        private static void WorldPlayerQueriesSelectMatchingKindOrNull()
        {
            FakeEntityWorldService fake = new FakeEntityWorldService();
            InWorld(fake, delegate
            {
                EntitySnapshotV1 playerPedRow = MakeRow(11, EntityKindV1.Ped, new WorldPositionV1(1f, 0f, 0f));
                EntitySnapshotV1 playerVehicleRow = MakeRow(21, EntityKindV1.Vehicle, new WorldPositionV1(2f, 0f, 0f));
                EntitySnapshotV1 secondPedRow = MakeRow(12, EntityKindV1.Ped, new WorldPositionV1(3f, 0f, 0f));
                EntitySnapshotV1 objectRow = MakeRow(31, EntityKindV1.Object, new WorldPositionV1(4f, 0f, 0f));
                fake.PlayerQuery = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { playerVehicleRow, playerPedRow });

                Rage.Ped playerPed = Rage.World.GetPlayerPed();
                Assert(playerPed != null && playerPed.SpawnSnapshot == null,
                    "GetPlayerPed missed the ped row or fabricated spawn metadata");
                fake.Snapshot = playerPedRow;
                Assert(playerPed.Position.X == 1f, "GetPlayerPed selected the wrong row");
                Rage.Vehicle playerVehicle = Rage.World.GetPlayerVehicle();
                Assert(playerVehicle != null && playerVehicle.SpawnSnapshot == null,
                    "GetPlayerVehicle missed the vehicle row or fabricated spawn metadata");
                fake.Snapshot = playerVehicleRow;
                Assert(playerVehicle.Position.X == 2f, "GetPlayerVehicle selected the wrong row");
                Rage.Ped player = Rage.World.Player;
                Assert(player != null, "World.Player missed the ped row");
                fake.Snapshot = playerPedRow;
                Assert(player.Position.X == 1f, "World.Player did not alias the player ped");
                Assert(fake.PlayerCalls == 3, "player queries did not consult the service once per call");

                fake.PlayerQuery = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { playerPedRow });
                Assert(Rage.World.GetPlayerVehicle() == null,
                    "successful ped-only player query fabricated a player vehicle");
                Assert(Rage.World.GetPlayerPed() != null,
                    "successful ped-only player query lost the player ped");

                fake.PlayerQuery = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { playerVehicleRow });
                AssertNativeFailure(delegate { Rage.Vehicle ignored = Rage.World.GetPlayerVehicle(); },
                    NativeCallStatus.BadState, "World.GetPlayerVehicle");
                AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetPlayerPed(); },
                    NativeCallStatus.BadState, "World.GetPlayerPed");
                fake.PlayerQuery = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { playerPedRow, secondPedRow });
                AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetPlayerPed(); },
                    NativeCallStatus.BadState, "World.GetPlayerPed");
                fake.PlayerQuery = new EntityQueryV1(NativeCallStatus.Ok,
                    new EntitySnapshotV1[] { playerPedRow, objectRow });
                AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.Player; },
                    NativeCallStatus.BadState, "World.Player");
                Assert(fake.PlayerCalls == 9, "player malformed or absent queries changed service contact");
            });
        }

        private static void WorldQueriesPreserveFailuresAndRejectMalformed()
        {
            WorldPosition origin = new WorldPosition(0f, 0f, 0f);
            NativeCallStatus[] statuses = { NativeCallStatus.Unsupported, NativeCallStatus.TimedOut,
                NativeCallStatus.Fault, NativeCallStatus.NotFound, NativeCallStatus.LimitExceeded };
            foreach (NativeCallStatus status in statuses)
            {
                FakeEntityWorldService fake = new FakeEntityWorldService();
                fake.QueriesByKind[EntityKindV1.Ped] = new EntityQueryV1(status, new EntitySnapshotV1[0]);
                fake.PlayerQuery = new EntityQueryV1(status, new EntitySnapshotV1[0]);
                InWorld(fake, delegate
                {
                    AssertNativeFailure(delegate { Rage.Ped[] ignored = Rage.World.GetAllPeds(); }, status, "World.GetAllPeds");
                    AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetPlayerPed(); }, status, "World.GetPlayerPed");
                    AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetPedNear(origin, 5f); }, status, "World.GetPedNear");
                    Assert(fake.EntitiesCalls == 2 && fake.PlayerCalls == 1,
                        status + " query failure was retried or the service was skipped");
                });
            }

            string[] modes = { "query-null", "query-version", "query-status", "query-entities-null",
                "query-error-payload", "query-wrong-kind", "query-kind-none", "query-row-model",
                "query-row-position", "query-row-identity", "query-row-status", "query-duplicate", "query-too-many" };
            foreach (string mode in modes)
            {
                FakeEntityWorldService fake = new FakeEntityWorldService();
                InWorld(fake, delegate
                {
                    EntitySnapshotV1 row = MakeRow(11, EntityKindV1.Ped, new WorldPositionV1(1f, 0f, 0f));
                    EntityQueryV1 query;
                    switch (mode)
                    {
                        case "query-null":
                            query = null;
                            break;
                        case "query-version":
                            query = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[] { row });
                            query.Version = 2;
                            break;
                        case "query-status":
                            query = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[] { row });
                            query.Status = (NativeCallStatus)12345;
                            break;
                        case "query-entities-null":
                            query = new EntityQueryV1(NativeCallStatus.Ok, null);
                            break;
                        case "query-error-payload":
                            query = new EntityQueryV1(NativeCallStatus.TimedOut, new EntitySnapshotV1[] { row });
                            break;
                        case "query-wrong-kind":
                            query = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[] {
                                MakeRow(21, EntityKindV1.Vehicle, new WorldPositionV1(1f, 0f, 0f)) });
                            break;
                        case "query-kind-none":
                            query = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[] {
                                MakeRow(11, EntityKindV1.None, new WorldPositionV1(1f, 0f, 0f)) });
                            break;
                        case "query-row-model":
                            row.ModelKey = 0;
                            query = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[] { row });
                            break;
                        case "query-row-position":
                            row.Position = new WorldPositionV1(float.NaN, 0f, 0f);
                            query = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[] { row });
                            break;
                        case "query-row-identity":
                            row.EntityIssuance = 0;
                            query = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[] { row });
                            break;
                        case "query-row-status":
                            row = new EntitySnapshotV1(FakeWorldService.EntityGeneration, 11,
                                NativeCallStatus.Fault, EntityKindV1.Ped, 0x123456789ABCDEF0UL,
                                new WorldPositionV1(1f, 0f, 0f), 0f);
                            query = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[] { row });
                            break;
                        case "query-duplicate":
                            query = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[] { row, row });
                            break;
                        case "query-too-many":
                            EntitySnapshotV1[] many = new EntitySnapshotV1[4097];
                            for (int i = 0; i < many.Length; i++)
                            {
                                many[i] = MakeRow((ulong)i + 1000UL, EntityKindV1.Ped,
                                    new WorldPositionV1(1f, 0f, 0f));
                            }
                            query = new EntityQueryV1(NativeCallStatus.Ok, many);
                            break;
                        default:
                            query = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[] { row });
                            break;
                    }
                    fake.QueriesByKind[EntityKindV1.Ped] = query;
                    AssertNativeFailure(delegate { Rage.Ped[] ignored = Rage.World.GetAllPeds(); },
                        NativeCallStatus.BadState, "World.GetAllPeds");
                    Assert(fake.EntitiesCalls == 1, mode + " malformed query was retried");
                });
            }
        }

        private static void WorldNearQueriesRejectInvalidArgumentsLocally()
        {
            FakeEntityWorldService fake = new FakeEntityWorldService();
            InWorld(fake, delegate
            {
                WorldPosition origin = new WorldPosition(0f, 0f, 0f);
                AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetPedNear(new WorldPosition(float.NaN, 0f, 0f), 1f); },
                    NativeCallStatus.InvalidArgument, "World.GetPedNear");
                AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetPedNear(origin, float.NaN); },
                    NativeCallStatus.InvalidArgument, "World.GetPedNear");
                AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetPedNear(origin, -1f); },
                    NativeCallStatus.InvalidArgument, "World.GetPedNear");
                AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetPedNear(origin, float.PositiveInfinity); },
                    NativeCallStatus.InvalidArgument, "World.GetPedNear");
                AssertNativeFailure(delegate { Rage.Vehicle ignored = Rage.World.GetVehicleNear(origin, -0.25f); },
                    NativeCallStatus.InvalidArgument, "World.GetVehicleNear");
                AssertNativeFailure(delegate { Rage.Entity ignored = Rage.World.GetEntityNear(new WorldPosition(0f, float.NegativeInfinity, 0f), 1f); },
                    NativeCallStatus.InvalidArgument, "World.GetEntityNear");
                AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetClosestPed(new WorldPosition(float.NaN, 0f, 0f)); },
                    NativeCallStatus.InvalidArgument, "World.GetClosestPed");
                AssertNativeFailure(delegate { Rage.Vehicle ignored = Rage.World.GetClosestVehicle(new WorldPosition(0f, float.PositiveInfinity, 0f)); },
                    NativeCallStatus.InvalidArgument, "World.GetClosestVehicle");
                Assert(fake.EntitiesCalls == 0 && fake.PlayerCalls == 0,
                    "an invalid near/closest query entered the entity service");
            });
            AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetPedNear(new WorldPosition(float.NaN, 0f, 0f), 1f); },
                NativeCallStatus.InvalidArgument, "World.GetPedNear");
            AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetClosestPed(new WorldPosition(float.NaN, 0f, 0f)); },
                NativeCallStatus.InvalidArgument, "World.GetClosestPed");
        }

        private static void WorldNearClosestPlayerWithoutSupportAreUnsupported()
        {
            WorldPosition origin = new WorldPosition(0f, 0f, 0f);
            AssertUnsupportedEnumerations();
            AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetPedNear(origin, 1f); },
                NativeCallStatus.Unsupported, "World.GetPedNear");
            AssertNativeFailure(delegate { Rage.Vehicle ignored = Rage.World.GetVehicleNear(origin, 1f); },
                NativeCallStatus.Unsupported, "World.GetVehicleNear");
            AssertNativeFailure(delegate { Rage.Entity ignored = Rage.World.GetEntityNear(origin, 1f); },
                NativeCallStatus.Unsupported, "World.GetEntityNear");
            AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetClosestPed(origin); },
                NativeCallStatus.Unsupported, "World.GetClosestPed");
            AssertNativeFailure(delegate { Rage.Vehicle ignored = Rage.World.GetClosestVehicle(origin); },
                NativeCallStatus.Unsupported, "World.GetClosestVehicle");
            AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetPlayerPed(); },
                NativeCallStatus.Unsupported, "World.GetPlayerPed");
            AssertNativeFailure(delegate { Rage.Vehicle ignored = Rage.World.GetPlayerVehicle(); },
                NativeCallStatus.Unsupported, "World.GetPlayerVehicle");
            AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.Player; },
                NativeCallStatus.Unsupported, "World.Player");

            FakeWorldService plain = new FakeWorldService();
            InWorld(plain, delegate
            {
                AssertNativeFailure(delegate { Rage.Ped[] ignored = Rage.World.GetAllPeds(); },
                    NativeCallStatus.Unsupported, "World.GetAllPeds");
                AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetPedNear(origin, 1f); },
                    NativeCallStatus.Unsupported, "World.GetPedNear");
                AssertNativeFailure(delegate { Rage.Ped ignored = Rage.World.GetPlayerPed(); },
                    NativeCallStatus.Unsupported, "World.GetPlayerPed");
                Assert(plain.TotalCalls == 0, "unsupported queries entered the plain world service");
            });

            FakeSnapshotService snapshots = new FakeSnapshotService();
            InWorld(snapshots, delegate
            {
                AssertNativeFailure(delegate { Rage.Vehicle[] ignored = Rage.World.GetAllVehicles(); },
                    NativeCallStatus.Unsupported, "World.GetAllVehicles");
                AssertNativeFailure(delegate { Rage.Vehicle ignored = Rage.World.GetClosestVehicle(origin); },
                    NativeCallStatus.Unsupported, "World.GetClosestVehicle");
                AssertNativeFailure(delegate { Rage.Vehicle ignored = Rage.World.GetPlayerVehicle(); },
                    NativeCallStatus.Unsupported, "World.GetPlayerVehicle");
                Assert(snapshots.TotalCalls == 0 && snapshots.SnapshotCalls == 0,
                    "unsupported queries entered a snapshot-only service");
            });
        }

        private static void QueryWrappersRespectOwnershipAndDeletion()
        {
            FakeEntityWorldService original = new FakeEntityWorldService();
            FakeEntityWorldService foreign = new FakeEntityWorldService();
            original.QueriesByKind[EntityKindV1.Ped] = new EntityQueryV1(NativeCallStatus.Ok,
                new EntitySnapshotV1[] { MakeRow(11, EntityKindV1.Ped, new WorldPositionV1(1f, 0f, 0f)) });
            original.StatesByIssuance[11] = MakeState(11, EntityKindV1.Ped);
            Probe owner = new Probe();
            Rage.Ped captured = null;
            owner.Load = delegate
            {
                Rage.Ped[] rows = Rage.World.GetAllPeds();
                Assert(rows.Length == 1 && rows[0].SpawnSnapshot == null,
                    "ownership fixture lost its queried ped or fabricated spawn metadata");
                captured = rows[0];
            };
            owner.Tick = delegate
            {
                Assert(captured.Gender == PedGenderV1.Female, "original owner lost queried-wrapper state access");
                Assert(Rage.World.DeleteEntity(captured) == NativeCallStatus.Ok,
                    "original owner could not delete its queried wrapper");
                int stateCalls = original.StateCalls;
                int mutateCalls = original.MutateCalls;
                AssertNativeFailure(delegate { PedGenderV1 ignored = captured.Gender; },
                    NativeCallStatus.StaleRequest, "Ped.Gender");
                Assert(captured.SetHealth(1) == NativeCallStatus.StaleRequest,
                    "post-delete queried-wrapper mutation was not StaleRequest");
                Assert(original.StateCalls == stateCalls && original.MutateCalls == mutateCalls,
                    "post-delete queried-wrapper use reentered the entity service");
            };
            IManagedProgramV1 host = owner;
            try
            {
                host.OnLoad(new PluginContextV1(null, null, original));
                AssertNativeFailure(delegate { PedGenderV1 ignored = captured.Gender; },
                    NativeCallStatus.Unsupported, "Ped.Gender");
                InWorld(foreign, delegate
                {
                    AssertNativeFailure(delegate { PedGenderV1 ignored = captured.Gender; },
                        NativeCallStatus.StaleRequest, "Ped.Gender");
                    Assert(captured.SetHealth(1) == NativeCallStatus.StaleRequest,
                        "foreign queried-wrapper mutation was not StaleRequest");
                    Assert(foreign.StateCalls == 0 && foreign.MutateCalls == 0
                        && original.StateCalls == 0 && original.MutateCalls == 0,
                        "foreign queried-wrapper use entered an entity service");
                });
                host.OnTick(new TickV1(1, 0.01, 0));
            }
            finally
            {
                host.OnUnload();
            }
        }

        private static void CopiedResultsUnaffectedByLaterServiceMutation()
        {
            FakeEntityWorldService fake = new FakeEntityWorldService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                fake.StatesByIssuance[1] = MakeState(1, EntityKindV1.Ped);
                EntityStateV1 pedState = fake.StatesByIssuance[1];
                pedState.IsInVehicle = true;
                pedState.RelatedVehicles = new EntitySnapshotV1[] {
                    MakeRow(77, EntityKindV1.Vehicle, new WorldPositionV1(7f, 8f, 9f)) };
                fake.ReturnStateAsIs = true;
                EntityStateV1 copied = Sentinel.ManagedRuntimeContext.CurrentContext.World.GetEntityState(ped.Reference);
                Assert(copied.Snapshot.Status == NativeCallStatus.Ok && copied.Health == 187
                    && copied.RelatedVehicles.Length == 1 && copied.RelatedVehicles[0].EntityIssuance == 77UL
                    && copied.RelatedVehicles[0].Position.X == 7f,
                    "copied state lost the service values");
                pedState.Health = 999;
                pedState.RelatedVehicles[0].EntityIssuance = 999UL;
                pedState.RelatedVehicles[0].Position = new WorldPositionV1(999f, 0f, 0f);
                Assert(copied.Health == 187 && copied.RelatedVehicles[0].EntityIssuance == 77UL
                    && copied.RelatedVehicles[0].Position.X == 7f,
                    "later service mutation changed a copied state result");
                fake.ReturnStateAsIs = false;

                EntitySnapshotV1 row = MakeRow(11, EntityKindV1.Ped, new WorldPositionV1(1f, 0f, 0f));
                EntityQueryV1 serviceQuery = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[] { row });
                fake.QueriesByKind[EntityKindV1.Ped] = serviceQuery;
                EntityQueryV1 copiedQuery = Sentinel.ManagedRuntimeContext.CurrentContext.World.GetEntities(EntityKindV1.Ped);
                Assert(copiedQuery.Status == NativeCallStatus.Ok && copiedQuery.Entities.Length == 1
                    && copiedQuery.Entities[0].EntityIssuance == 11UL && copiedQuery.Entities[0].Position.X == 1f,
                    "copied query lost the service values");
                serviceQuery.Entities[0].EntityIssuance = 999UL;
                serviceQuery.Entities[0].Position = new WorldPositionV1(999f, 0f, 0f);
                Assert(copiedQuery.Entities[0].EntityIssuance == 11UL && copiedQuery.Entities[0].Position.X == 1f,
                    "later service mutation changed a copied query result");

                EntitySnapshotV1 wrapperRow = MakeRow(11, EntityKindV1.Ped, new WorldPositionV1(1f, 0f, 0f));
                EntityQueryV1 wrapperQuery = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[] { wrapperRow });
                fake.QueriesByKind[EntityKindV1.Ped] = wrapperQuery;
                Rage.Ped[] peds = Rage.World.GetAllPeds();
                wrapperQuery.Entities[0].EntityIssuance = 555UL;
                wrapperQuery.Entities[0].Position = new WorldPositionV1(555f, 0f, 0f);
                fake.Snapshot = wrapperRow;
                Assert(peds.Length == 1 && peds[0].Position.X == 1f,
                    "later service mutation changed a query wrapper identity");
            });
        }

        private static void EntityPositionFallsBackToEntityStateSnapshot()
        {
            FakeEntityStateOnlyService fake = new FakeEntityStateOnlyService();
            InWorld(fake, delegate
            {
                Rage.Ped ped = ReadyPed();
                fake.State = MakeState(1, EntityKindV1.Ped);
                WorldPosition position = ped.Position;
                Assert(position.X == 1f && position.Y == 2f && position.Z == 3f,
                    "Entity.Position did not fall back to the entity-state snapshot");
                Assert(ped.Model.Value == 0x2222333344445555UL,
                    "Entity.Model did not fall back to the entity-state snapshot");
                Assert(fake.StateCalls == 2, "fallback Position/Model did not consult entity state exactly once each");
                Assert(ped.SpawnSnapshot.Position.X == 83.25f && ped.SpawnSnapshot.Model == TestModel,
                    "fallback reads rewrote immutable spawn metadata");
            });
        }

        private static void AssertReadOnlyProperties(Type type, string[] expectedNames)
        {
            PropertyInfo[] properties = type.GetProperties(BindingFlags.Public | BindingFlags.Instance);
            Assert(properties.Length == expectedNames.Length, type.Name + " exposes unexpected live or raw state");
            foreach (string name in expectedNames)
            {
                PropertyInfo property = type.GetProperty(name);
                Assert(property != null && property.GetGetMethod() != null && property.GetSetMethod(true) == null,
                    type.Name + "." + name + " is missing or writable");
            }
            Assert(type.GetFields(BindingFlags.Public | BindingFlags.Instance).Length == 0,
                type.Name + " exposes writable/raw fields");
        }

        private static Rage.Ped ReadyPed()
        {
            Rage.EntitySpawnRequest<Rage.Ped> request = Rage.World.SpawnPed(TestModel, TestPosition, 271.75f);
            Assert(request.Poll() == RequestState.Pending && request.Poll() == RequestState.Ready,
                "synthetic ped did not become Ready");
            Rage.Ped ped;
            Assert(request.TryGetEntity(out ped), "Ready ped missing");
            return ped;
        }

        private static Rage.Vehicle ReadyVehicle()
        {
            Rage.EntitySpawnRequest<Rage.Vehicle> request = Rage.World.SpawnVehicle(TestModel, TestPosition, 271.75f);
            Assert(request.Poll() == RequestState.Pending && request.Poll() == RequestState.Ready,
                "synthetic vehicle did not become Ready");
            Rage.Vehicle vehicle;
            Assert(request.TryGetEntity(out vehicle), "Ready vehicle missing");
            return vehicle;
        }

        private static EntitySnapshotV1 MakeRow(ulong issuance, EntityKindV1 kind, WorldPositionV1 position)
        {
            return new EntitySnapshotV1(FakeWorldService.EntityGeneration, issuance,
                NativeCallStatus.Ok, kind, 0x123456789ABCDEF0UL, position, 33f);
        }

        private static EntityFieldsV1 PedStateFields()
        {
            return EntityFieldsV1.Rotation | EntityFieldsV1.Health | EntityFieldsV1.MaxHealth
                | EntityFieldsV1.Handle | EntityFieldsV1.Exists | EntityFieldsV1.IsDead
                | EntityFieldsV1.IsInVehicle | EntityFieldsV1.CurrentVehicle
                | EntityFieldsV1.IsPositionFrozen | EntityFieldsV1.Gender | EntityFieldsV1.IsHuman
                | EntityFieldsV1.WeaponHash | EntityFieldsV1.Armor;
        }

        private static EntityFieldsV1 VehicleStateFields()
        {
            return EntityFieldsV1.Rotation | EntityFieldsV1.Health | EntityFieldsV1.MaxHealth
                | EntityFieldsV1.Handle | EntityFieldsV1.Exists | EntityFieldsV1.IsDead
                | EntityFieldsV1.IsPositionFrozen | EntityFieldsV1.IsEngineRunning
                | EntityFieldsV1.VehicleClass | EntityFieldsV1.Occupants | EntityFieldsV1.Colors
                | EntityFieldsV1.Speed;
        }

        private static EntityFieldsV1 ObjectStateFields()
        {
            return EntityFieldsV1.Rotation | EntityFieldsV1.Health | EntityFieldsV1.MaxHealth
                | EntityFieldsV1.Handle | EntityFieldsV1.Exists | EntityFieldsV1.IsDead
                | EntityFieldsV1.IsPositionFrozen | EntityFieldsV1.IsFragment;
        }

        private static EntityStateV1 MakeState(ulong issuance, EntityKindV1 kind)
        {
            EntityStateV1 state = new EntityStateV1();
            state.Snapshot = new EntitySnapshotV1(FakeWorldService.EntityGeneration, issuance,
                NativeCallStatus.Ok, kind, 0x2222333344445555UL, new WorldPositionV1(1f, 2f, 3f), 44f);
            if (kind == EntityKindV1.Ped) state.Fields = PedStateFields();
            else if (kind == EntityKindV1.Vehicle) state.Fields = VehicleStateFields();
            else state.Fields = ObjectStateFields();
            state.RotationDegrees = new WorldPositionV1(12.5f, -3.25f, 270f);
            state.Health = 187;
            state.MaxHealth = 200;
            state.Handle = 4242;
            state.HandleLow = 0xFEDCBA9876543210UL;
            state.HandleHigh = 0x8123456789ABCDEFUL;
            state.Exists = true;
            state.IsDead = false;
            state.IsInVehicle = false;
            state.IsPositionFrozen = false;
            state.RelatedVehicles = new EntitySnapshotV1[0];
            state.Gender = PedGenderV1.Female;
            state.IsHuman = true;
            state.WeaponHash = 0xABCDEF0123456789UL;
            state.Armor = 37;
            state.IsEngineRunning = false;
            state.IsPlane = false;
            state.IsHelicopter = false;
            state.IsBike = false;
            state.Occupants = new EntitySnapshotV1[0];
            state.PrimaryColor = 0x11223344u;
            state.SecondaryColor = 0x55667788u;
            state.Speed = 12.5f;
            state.IsFragment = false;
            return state;
        }

        private static EntityStateV1 MakeFailureState(ulong issuance, NativeCallStatus status)
        {
            EntityStateV1 state = new EntityStateV1();
            state.Snapshot = new EntitySnapshotV1(FakeWorldService.EntityGeneration, issuance, status);
            state.Fields = EntityFieldsV1.None;
            state.RelatedVehicles = new EntitySnapshotV1[0];
            state.Occupants = new EntitySnapshotV1[0];
            return state;
        }

        private static void AssertLastMutation(FakeEntityWorldService fake, EntityMutationKindV1 kind, ulong issuance)
        {
            Assert(fake.LastMutation.Version == EntityMutationV1.RecordVersion
                && fake.LastMutation.EntityGeneration == FakeWorldService.EntityGeneration
                && fake.LastMutation.EntityIssuance == issuance
                && fake.LastMutation.Kind == kind,
                "mutation was not bound to the copied entity identity");
        }

        private sealed class CompanionLog : MarshalByRefObject, ILogSinkV1
        {
            internal readonly List<string> Messages = new List<string>();
            public void Write(string message) { Messages.Add(message); }
        }

        private static void LiveCompanionStages()
        {
            const string key = "SENTINEL_COMPANION_SIGNAL_ID";
            string saved = Environment.GetEnvironmentVariable(key);
            try
            {
                foreach (int stage in new[] { -1, 0, 1, 2, 3, 4, 5, 6, 7 })
                {
                    string id = Guid.NewGuid().ToString("N");
                    Environment.SetEnvironmentVariable(key, id);
                    var live = new FakeEntityWorldService();
                    live.PlayerQuery = new EntityQueryV1(NativeCallStatus.Ok, new[] { MakeRow(72,
                        EntityKindV1.Ped, new WorldPositionV1(8, 9, 10)) });
                    live.StatesByIssuance[72] = MakeState(72, EntityKindV1.Ped);
                    live.TimeoutTicket = stage == 6 ? 1UL : stage == 7 ? 2UL : 0UL;
                    var bound = new FakeLiveWorldProvider { Live = live };
                    var log = new CompanionLog();
                    string prefix = @"Local\Companion-" + id;
                    using (var spawn = new System.Threading.EventWaitHandle(stage != 0, System.Threading.EventResetMode.AutoReset, prefix + "-spawn"))
                    using (var stop = new System.Threading.EventWaitHandle(false, System.Threading.EventResetMode.AutoReset, prefix + "-delete"))
                    {
                        IManagedProgramV1 plugin = new Sentinel.Managed.Companion.LiveDemo();
                        plugin.OnLoad(new PluginContextV1(log, null, stage < 0 ? null : bound));
                        try {
                            for (int i = 0; i < Math.Max(1, stage); i++) plugin.OnTick(new TickV1((ulong)i + 1, 0.01, 0));
                        } finally { plugin.OnUnload(); }
                    }
                    string trace = string.Join(" ", log.Messages);
                    Assert(trace.Contains("world=Live") && bound.PedSubmits == 0, "live mode fell back to synthetic: " + trace);
                    Assert(stage >= 0 || trace.Contains("unavailable"), "missing service was silent");
                    Assert(live.PedSubmits == (stage > 0 ? 1 : 0) && live.VehicleSubmits == (stage >= 3 && stage != 6 ? 1 : 0), "duplicate or premature spawn " + trace);
                    Assert(live.CancelCalls == (stage > 0 && stage < 5 ? 1 : 0), "pending cancellation " + trace);
                    Assert(live.DeleteCalls == (stage == 5 ? 2 : stage == 3 || stage == 4 || stage == 7 ? 1 : 0)
                        && (live.DeleteCalls == 0 || live.LastDeletedIssuance == 1), "reverse cleanup " + trace);
                    Assert(stage < 6 || trace.Contains("TimedOut"), "timeout lost " + trace);
                }
            }
            finally { Environment.SetEnvironmentVariable(key, saved); }
        }

        private static void CompanionCallbacks()
        {
            var log = new CompanionLog();
            var service = new FakeLifecycleService();
            IManagedProgramV1 plugin = new Sentinel.Managed.Companion.Demo();
            plugin.OnLoad(new PluginContextV1(log, null, service));
            try
            {
                for (ulong i = 1; i <= 6; i++) plugin.OnTick(new TickV1(i, 0.01, 0));
                Assert(log.Messages.Count == 3 && log.Messages[0].StartsWith("Preparing offline")
                    && log.Messages[1] == "Companion overlay unavailable"
                    && log.Messages[2].EndsWith("Route unavailable."), "unexpected offline status sequence");
            }
            finally { plugin.OnUnload(); }
            Assert(service.DeleteCalls == 2, "unload did not release both entities");
        }
        private static void CompanionLifecycle()
        {
            foreach (int ticks in new[] { 1, 3, 6 })
            {
                FakeLifecycleService service = new FakeLifecycleService();
                InWorld(service, delegate {
                    var pair = new Sentinel.Managed.Companion.Pair();
                    for (int i = 0; i < ticks; i++) pair.Advance();
                    Assert(service.PedSubmits == 1 && service.VehicleSubmits == (ticks >= 3 ? 1 : 0), "unexpected submission count");
                    Assert(pair.Ready == (ticks == 6), "pair ready before both polls completed");
                    bool unresolved = false;
                    try { pair.Close(); }
                    catch (InvalidOperationException e)
                    {
                        if (e.Message != "Unresolved spawn: Cancelled") throw;
                        unresolved = true;
                    }
                    Assert(unresolved == (ticks < 6), "possibly started cancellation must be reported");
                    pair.Close();
                    Assert(service.DeleteCalls == (ticks == 6 ? 2 : ticks == 3 ? 1 : 0), "owned entity leaked or double deleted");
                    Assert(service.CancelCalls == (ticks < 6 ? 1 : 0), "pending spawn not cancelled exactly once");
                });
            }
        }
        private static void InWorld(IWorldServiceV1 service, Action action)
        {
            Probe plugin = new Probe();
            plugin.Load = action;
            IManagedProgramV1 host = plugin;
            try
            {
                host.OnLoad(new PluginContextV1(null, null, service));
            }
            finally
            {
                host.OnUnload();
            }
        }

        private static void AssertCopiedSpawn(FakeWorldService fake)
        {
            Assert(fake.LastModel == 0xFEDCBA9876543210UL && fake.LastPosition.X == 83.25f
                && fake.LastPosition.Y == -17.5f && fake.LastPosition.Z == 0.125f && fake.LastHeading == 271.75f,
                "spawn submission changed copied model/position/heading");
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

        private static void AssertNativeFailure(Action operation, NativeCallStatus expectedStatus,
            string expectedOperation)
        {
            try
            {
                operation();
            }
            catch (Rage.Native.NativeCallException ex)
            {
                Assert(ex.Status == expectedStatus,
                    expectedOperation + " rewrote " + expectedStatus + " to " + ex.Status);
                Assert(ex.Operation == expectedOperation && !ex.MayHaveStarted,
                    expectedOperation + " lost its operation name or claimed an admitted effect");
                return;
            }
            Assert(false, expectedOperation + " returned a fabricated value instead of throwing " + expectedStatus);
        }

        private sealed class Probe : Rage.Plugin
        {
            internal Action Load;
            internal Action Tick;
            internal Action Unload;

            public override void OnLoad(PluginContext context)
            {
                if (Load != null) Load();
            }

            public override StepResult OnTick(Sentinel.Tick tick)
            {
                if (Tick != null) Tick();
                return StepResult.YieldNextTick(tick.Index);
            }

            public override void OnUnload()
            {
                if (Unload != null) Unload();
            }
        }

        private class FakeWorldService : MarshalByRefObject, IWorldServiceV1
        {
            internal const ulong EntityGeneration = 0xF123456789ABCDEFUL;
            private const ulong RequestOwner = 0xE123456789ABCDEFUL;
            private readonly Dictionary<ulong, Record> _requests = new Dictionary<ulong, Record>();
            private ulong _nextRequest;
            private ulong _nextEntity;
            internal string Malformed;
            internal int ModelSubmits;
            internal int PedSubmits;
            internal ulong TimeoutTicket;
            internal int VehicleSubmits;
            internal int ReadinessCalls;
            internal int PollCalls;
            internal int CancelCalls;
            internal int SnapshotCalls;
            internal ulong LastModel;
            internal uint LastTimeout;
            internal WorldPositionV1 LastPosition { get; private set; }
            internal float LastHeading;
            internal int TotalCalls { get { return ModelSubmits + PedSubmits + VehicleSubmits + ReadinessCalls + PollCalls + CancelCalls + SnapshotCalls; } }

            public WorldRequestV1 RequestModel(ulong modelKey, uint timeoutMilliseconds)
            {
                ModelSubmits++;
                return Submit(modelKey, timeoutMilliseconds, false);
            }

            public ModelReadinessV1 GetModelReadiness(ulong modelKey)
            {
                ReadinessCalls++;
                ModelReadinessV1 result = new ModelReadinessV1(modelKey, true, NativeCallStatus.Ok);
                switch (Malformed)
                {
                    case "readiness-size": result.Size = 0; break;
                    case "readiness-version": result.Version = 2; break;
                    case "readiness-model": result.ModelKey = 1; break;
                    case "readiness-value": result.Ready = 2; break;
                    case "readiness-error": result.Status = NativeCallStatus.Unsupported; break;
                    case "readiness-status": result.Status = (NativeCallStatus)12345; break;
                }
                return result;
            }

            public WorldRequestV1 SpawnPed(ulong modelKey, WorldPositionV1 position, float headingDegrees, uint timeoutMilliseconds)
            {
                PedSubmits++;
                LastPosition = position;
                LastHeading = headingDegrees;
                return Submit(modelKey, timeoutMilliseconds, true);
            }

            public WorldRequestV1 SpawnVehicle(ulong modelKey, WorldPositionV1 position, float headingDegrees, uint timeoutMilliseconds)
            {
                VehicleSubmits++;
                LastPosition = position;
                LastHeading = headingDegrees;
                return Submit(modelKey, timeoutMilliseconds, true);
            }

            public WorldRequestV1 Poll(ulong ownerGeneration, ulong requestId)
            {
                PollCalls++;
                Record record = Find(ownerGeneration, requestId);
                record.Polls++;
                if (requestId == TimeoutTicket) return new WorldRequestV1(requestId, RequestOwner,
                    RequestStateV1.TimedOut, NativeCallStatus.TimedOut, record.Model, 0, 0, false);
                WorldRequestV1 result = Snapshot(requestId, record,
                    record.Polls == 1 ? RequestStateV1.Pending : RequestStateV1.Ready);
                if (Malformed == "wrong-owner") result.OwnerGeneration++;
                if (Malformed == "wrong-request") result.RequestId++;
                if (result.State == RequestStateV1.Ready)
                {
                    if (Malformed == "zero-entity") { result.EntityGeneration = 0; result.EntityIssuance = 0; }
                    if (Malformed == "half-entity") result.EntityIssuance = 0;
                    if (Malformed == "ready-error") result.Status = NativeCallStatus.Fault;
                }
                return result;
            }

            public WorldRequestV1 Cancel(ulong ownerGeneration, ulong requestId)
            {
                CancelCalls++;
                Record record = Find(ownerGeneration, requestId);
                return new WorldRequestV1(requestId, RequestOwner, RequestStateV1.Cancelled,
                    NativeCallStatus.Cancelled, record.Model, 0, 0, true);
            }

            private WorldRequestV1 Submit(ulong modelKey, uint timeoutMilliseconds, bool spawn)
            {
                LastModel = modelKey;
                LastTimeout = timeoutMilliseconds;
                Record record = new Record();
                record.Model = modelKey;
                record.EntityIssuance = spawn ? ++_nextEntity : 0;
                ulong requestId = ++_nextRequest;
                _requests.Add(requestId, record);
                WorldRequestV1 result = Snapshot(requestId, record, RequestStateV1.Requested);
                switch (Malformed)
                {
                    case "bad-size": result.Size = 0; break;
                    case "bad-version": result.Version = 2; break;
                    case "wrong-model": result.ModelKey = 1; break;
                    case "unknown-status": result.Status = (NativeCallStatus)12345; break;
                    case "unknown-state": result.State = (RequestStateV1)12345; break;
                    case "reserved": result.Reserved = 1; break;
                    case "unknown-flags": result.Flags = 2; break;
                    case "half-request": result.OwnerGeneration = 0; break;
                    case "entity-on-requested": result.EntityGeneration = EntityGeneration; result.EntityIssuance = 1; break;
                }
                return result;
            }

            private Record Find(ulong ownerGeneration, ulong requestId)
            {
                Record record;
                Assert(ownerGeneration == RequestOwner && _requests.TryGetValue(requestId, out record),
                    "request wrapper changed captured host identity");
                return _requests[requestId];
            }

            private static WorldRequestV1 Snapshot(ulong requestId, Record record, RequestStateV1 state)
            {
                bool entity = state == RequestStateV1.Ready && record.EntityIssuance != 0;
                return new WorldRequestV1(requestId, RequestOwner, state, NativeCallStatus.Ok, record.Model,
                    entity ? EntityGeneration : 0, entity ? record.EntityIssuance : 0, state != RequestStateV1.Requested);
            }

            private sealed class Record
            {
                internal ulong Model;
                internal ulong EntityIssuance;
                internal int Polls;
            }
        }

        private class FakeLifecycleService : FakeWorldService, IEntityLifecycleServiceV1
        {
            internal int DeleteCalls;
            internal ulong LastDeletedGeneration;
            internal ulong LastDeletedIssuance;
            internal uint LastDeleteTimeout;
            internal NativeCallStatus DeleteStatus = NativeCallStatus.Ok;

            public NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance, uint timeoutMilliseconds)
            {
                DeleteCalls++;
                LastDeletedGeneration = entityGeneration;
                LastDeletedIssuance = entityIssuance;
                LastDeleteTimeout = timeoutMilliseconds;
                return DeleteStatus;
            }
        }

        private class FakeSnapshotService : FakeLifecycleService, IEntitySnapshotServiceV1
        {
            internal string MalformedSnapshot;
            internal ulong LastSnapshotGeneration;
            internal ulong LastSnapshotIssuance;
            internal EntitySnapshotV1 Snapshot { get; set; }

            internal FakeSnapshotService()
            {
                Snapshot = new EntitySnapshotV1(EntityGeneration, 1, NativeCallStatus.Ok,
                    EntityKindV1.Ped, 0xFEDCBA9876543210UL,
                    new WorldPositionV1(83.25f, -17.5f, 0.125f), 271.75f);
            }

            public EntitySnapshotV1 GetEntitySnapshot(ulong entityGeneration, ulong entityIssuance)
            {
                SnapshotCalls++;
                LastSnapshotGeneration = entityGeneration;
                LastSnapshotIssuance = entityIssuance;
                EntitySnapshotV1 result = Snapshot;
                switch (MalformedSnapshot)
                {
                    case "snapshot-size": result.Size = 0; break;
                    case "snapshot-version": result.Version = 2; break;
                    case "snapshot-generation": result.EntityGeneration++; break;
                    case "snapshot-issuance": result.EntityIssuance++; break;
                    case "snapshot-status": result.Status = (NativeCallStatus)12345; break;
                    case "snapshot-kind": result.Kind = (EntityKindV1)12345; break;
                    case "snapshot-reserved": result.Reserved = 1; break;
                    case "snapshot-model": result.ModelKey = 0; break;
                    case "snapshot-position": result.Position.X = float.NaN; break;
                    case "snapshot-heading": result.HeadingDegrees = float.PositiveInfinity; break;
                    case "snapshot-error-payload": result.Status = NativeCallStatus.Unsupported; break;
                }
                return result;
            }
        }

        private class FakeEntityWorldService : FakeSnapshotService, IEntityWorldServiceV1
        {
            internal EntityStateV1 State;
            internal readonly Dictionary<ulong, EntityStateV1> StatesByIssuance = new Dictionary<ulong, EntityStateV1>();
            internal string MalformedState;
            internal bool ReturnStateAsIs;
            internal int StateCalls;
            internal ulong LastStateGeneration;
            internal ulong LastStateIssuance;
            internal EntityQueryV1 Query = new EntityQueryV1(NativeCallStatus.Unsupported, new EntitySnapshotV1[0]);
            internal readonly Dictionary<EntityKindV1, EntityQueryV1> QueriesByKind =
                new Dictionary<EntityKindV1, EntityQueryV1>();
            internal EntityQueryV1 PlayerQuery = new EntityQueryV1(NativeCallStatus.Unsupported, new EntitySnapshotV1[0]);
            internal int EntitiesCalls;
            internal int PlayerCalls;
            internal EntityKindV1 LastQueryKind;
            internal readonly List<EntityKindV1> QueryKinds = new List<EntityKindV1>();
            internal NativeCallStatus MutateStatus = NativeCallStatus.Ok;
            internal int MutateCalls;
            internal EntityMutationV1 LastMutation { get; private set; }
            internal readonly List<EntityMutationV1> Mutations = new List<EntityMutationV1>();

            public EntityStateV1 GetEntityState(ulong entityGeneration, ulong entityIssuance)
            {
                StateCalls++;
                LastStateGeneration = entityGeneration;
                LastStateIssuance = entityIssuance;
                EntityStateV1 template;
                if (!StatesByIssuance.TryGetValue(entityIssuance, out template)) template = State;
                if (template == null) return null;
                if (ReturnStateAsIs)
                {
                    if (MalformedState == "state-null") return null;
                    EntitySnapshotV1 identity = template.Snapshot;
                    identity.EntityGeneration = entityGeneration;
                    identity.EntityIssuance = entityIssuance;
                    template.Snapshot = identity;
                    return template;
                }
                EntityStateV1 result = CloneState(template);
                result.Snapshot.EntityGeneration = entityGeneration;
                result.Snapshot.EntityIssuance = entityIssuance;
                switch (MalformedState)
                {
                    case "state-null": return null;
                    case "state-version": result.Version = 2; break;
                    case "state-status":
                        result.Snapshot.Status = (NativeCallStatus)12345; break;
                    case "state-generation": result.Snapshot.EntityGeneration++; break;
                    case "state-issuance": result.Snapshot.EntityIssuance++; break;
                    case "state-unknown-flags": result.Fields |= (EntityFieldsV1)1073741824u; break;
                    case "state-rotation-nan":
                        result.RotationDegrees = new WorldPositionV1(float.NaN, 0f, 0f); break;
                    case "state-speed-nan": result.Speed = float.NaN; break;
                    case "state-speed-negative": result.Speed = -1f; break;
                    case "state-health-negative": result.Health = -1; break;
                    case "state-handle-zero": result.Handle = 0; break;
                    case "state-armor-negative": result.Armor = -1; break;
                    case "state-gender-unknown": result.Gender = (PedGenderV1)77; break;
                    case "state-related-null": result.RelatedVehicles = null; break;
                    case "state-related-kind":
                        result.RelatedVehicles = new EntitySnapshotV1[] {
                            new EntitySnapshotV1(FakeWorldService.EntityGeneration, 88,
                                NativeCallStatus.Ok, EntityKindV1.Ped, 0x123456789ABCDEF0UL,
                                new WorldPositionV1(1f, 2f, 3f), 0f) };
                        result.IsInVehicle = true;
                        break;
                    case "state-relation-disagree":
                        result.RelatedVehicles = new EntitySnapshotV1[0];
                        result.IsInVehicle = true;
                        break;
                    case "state-occupants-null": result.Occupants = null; break;
                    case "state-occupants-cap":
                        EntitySnapshotV1[] occupants = new EntitySnapshotV1[4097];
                        for (int i = 0; i < occupants.Length; i++)
                        {
                            occupants[i] = new EntitySnapshotV1(FakeWorldService.EntityGeneration,
                                (ulong)i + 1000UL, NativeCallStatus.Ok, EntityKindV1.Ped,
                                0x123456789ABCDEF0UL, new WorldPositionV1(1f, 0f, 0f), 0f);
                        }
                        result.Occupants = occupants;
                        break;
                    case "state-error-payload":
                        result.Snapshot.Status = NativeCallStatus.Unsupported; break;
                    case "state-kind-unknown":
                        result.Snapshot.Kind = (EntityKindV1)99; break;
                    case "state-pedflag-on-vehicle":
                        result.Fields |= EntityFieldsV1.Gender; break;
                }
                return result;
            }

            public EntityQueryV1 GetEntities(EntityKindV1 kind)
            {
                EntitiesCalls++;
                LastQueryKind = kind;
                QueryKinds.Add(kind);
                EntityQueryV1 query;
                if (QueriesByKind.TryGetValue(kind, out query)) return query;
                return Query;
            }

            public EntityQueryV1 GetPlayerEntities()
            {
                PlayerCalls++;
                return PlayerQuery;
            }

            public NativeCallStatus MutateEntity(EntityMutationV1 mutation)
            {
                MutateCalls++;
                LastMutation = mutation;
                Mutations.Add(mutation);
                return MutateStatus;
            }

            internal static EntityStateV1 CloneState(EntityStateV1 source)
            {
                EntityStateV1 copy = new EntityStateV1();
                copy.Version = source.Version;
                copy.Snapshot = source.Snapshot;
                copy.Fields = source.Fields;
                copy.RotationDegrees = source.RotationDegrees;
                copy.Health = source.Health;
                copy.MaxHealth = source.MaxHealth;
                copy.Handle = source.Handle;
                copy.HandleLow = source.HandleLow;
                copy.HandleHigh = source.HandleHigh;
                copy.NativeHandleLow = source.NativeHandleLow;
                copy.NativeHandleHigh = source.NativeHandleHigh;
                copy.Exists = source.Exists;
                copy.IsDead = source.IsDead;
                copy.IsInVehicle = source.IsInVehicle;
                copy.IsPositionFrozen = source.IsPositionFrozen;
                copy.RelatedVehicles = source.RelatedVehicles == null ? null
                    : (EntitySnapshotV1[])source.RelatedVehicles.Clone();
                copy.Gender = source.Gender;
                copy.IsHuman = source.IsHuman;
                copy.WeaponHash = source.WeaponHash;
                copy.Armor = source.Armor;
                copy.IsEngineRunning = source.IsEngineRunning;
                copy.IsPlane = source.IsPlane;
                copy.IsHelicopter = source.IsHelicopter;
                copy.IsBike = source.IsBike;
                copy.Occupants = source.Occupants == null ? null
                    : (EntitySnapshotV1[])source.Occupants.Clone();
                copy.PrimaryColor = source.PrimaryColor;
                copy.SecondaryColor = source.SecondaryColor;
                copy.Speed = source.Speed;
                copy.IsFragment = source.IsFragment;
                return copy;
            }
        }

        private sealed class FakeLiveWorldProvider : FakeEntityWorldService, ILiveWorldProviderV1
        {
            internal IWorldServiceV1 Live;
            internal NativeCallStatus Status;
            internal bool ThrowOnDiscovery;
            internal int Discoveries;

            public NativeCallStatus GetLiveWorld(out IWorldServiceV1 service)
            {
                Discoveries++;
                if (ThrowOnDiscovery) throw new InvalidOperationException("controlled discovery failure");
                service = Live;
                return Status;
            }
        }

        private sealed class FakeViseEntityWorldService : FakeEntityWorldService, IViseWorldServiceV1
        {
            internal bool ViseMode;

            public bool IsViseMode { get { return ViseMode; } }

            public NativeCallStatus VerifyPlayerPedHeading(ulong entityGeneration, ulong entityIssuance)
            {
                throw new InvalidOperationException("observation must not request a heading transaction");
            }
        }

        private sealed class FakeEntityStateOnlyService : FakeWorldService, IEntityWorldServiceV1
        {
            internal EntityStateV1 State;
            internal int StateCalls;

            public EntityStateV1 GetEntityState(ulong entityGeneration, ulong entityIssuance)
            {
                StateCalls++;
                if (State == null) return null;
                EntityStateV1 result = FakeEntityWorldService.CloneState(State);
                result.Snapshot.EntityGeneration = entityGeneration;
                result.Snapshot.EntityIssuance = entityIssuance;
                return result;
            }

            public EntityQueryV1 GetEntities(EntityKindV1 kind)
            {
                return new EntityQueryV1(NativeCallStatus.Unsupported, new EntitySnapshotV1[0]);
            }

            public EntityQueryV1 GetPlayerEntities()
            {
                return new EntityQueryV1(NativeCallStatus.Unsupported, new EntitySnapshotV1[0]);
            }

            public NativeCallStatus MutateEntity(EntityMutationV1 mutation)
            {
                return NativeCallStatus.Unsupported;
            }
        }
    }
}
