using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using Sentinel.Managed.Bootstrap;
using Sentinel.Managed.Contract;
using Sentinel.Managed.TrainerDemo;

namespace Sentinel.Managed.Tests
{
    internal static class HostSpawnTransportTests
    {
        private const ulong PedModel = 0xFEDCBA9876543210UL;
        private const ulong VehicleModel = 0xABCDEF0123456789UL;
        private const ulong HandleLow = 0x80378E08930AD740UL;
        private const ulong HandleHigh = 0x000200016B1E96DEUL;
        private static int _assertions;

        public static int Main()
        {
            try
            {
                using (var host = new Host()) CheckCapture(host);
                using (var host = new Host()) RejectMalformedReadbacks(host);
                using (var host = new Host()) RetainedTerminalPollObservesCreatorProof(host);
                using (var host = new Host()) RejectContradictoryStalledHitReceipts(host);
                using (var host = new Host()) PlayerRefreshPreservesTheObservedOffset(host);
                using (var host = new Host()) ExpiredPlacementRequiresAnExplicitPlayerRead(host);
                using (var host = new Host()) OwnershipGenerationReuseAndCloseFault(host);
                using (var host = new Host()) RunBuiltTrainer(host);
                Console.WriteLine("PASS HostSpawnTransportTests ({0} assertions)", _assertions);
                return 0;
            }
            catch (Exception error)
            {
                Console.Error.WriteLine(error);
                return 1;
            }
        }

        private static void CheckCapture(Host host)
        {
            Check(Marshal.SizeOf(typeof(SpawnRequestNative)) == 40
                && Marshal.OffsetOf(typeof(SpawnRequestNative), "Model").ToInt32() == 16, "request layout");
            Check(Marshal.SizeOf(typeof(SpawnResultNative)) == 112
                && Marshal.OffsetOf(typeof(SpawnResultNative), "Entity").ToInt32() == 40
                && Marshal.OffsetOf(typeof(SpawnResultNative), "HandleHigh").ToInt32() == 80, "receipt layout");
            var shortTable = Marshal.AllocHGlobal(8);
            try
            {
                HostSpawnCallbacks shortCapture;
                Check(!HostSpawnCallbacks.TryCapture(shortTable, 288, out shortCapture)
                    && !HostSpawnCallbacks.TryCapture(shortTable, 335, out shortCapture), "short prefix read the tail");
            }
            finally { Marshal.FreeHGlobal(shortTable); }
            for (int offset = 296; offset <= 328; offset += 8)
            {
                IntPtr callback = Marshal.ReadIntPtr(host.Table, offset);
                Marshal.WriteIntPtr(host.Table, offset, IntPtr.Zero);
                Check(Capture(host) == null && BootstrapHost.FacadeCallbacks != null, "missing V6 callback disabled V5");
                Marshal.WriteIntPtr(host.Table, offset, callback);
            }
            Marshal.WriteInt32(host.Table, 292, 344);
            Check(Capture(host) == null, "tail larger than the advertised prefix was accepted");
            Marshal.WriteInt32(host.Table, 292, 336);
            Check(Capture(host) != null && BootstrapHost.FacadeCallbacks != null, "complete V6 table was not captured");
        }

        private static void RejectMalformedReadbacks(Host host)
        {
            var world = new HostSpawnWorldService(Capture(host));
            var parent = new WorldServiceProxy(1, null, null, world);
            IWorldServiceV1 first;
            IWorldServiceV1 second;
            Check(parent.GetLiveWorld(out first) == NativeCallStatus.Ok && first == world
                && parent.GetLiveWorld(out second) == NativeCallStatus.Ok && first == second, "live provider identity changed");

            WorldRequestV1 request = world.SpawnPed(PedModel, new WorldPositionV1(8, 20, 30), 0, 500);
            Check(request.State == RequestStateV1.Pending && request.Status == NativeCallStatus.Ok, "valid spawn did not queue");
            host.Ready = true;
            host.CorruptEntity = true;
            WorldRequestV1 failed = world.Poll(request.OwnerGeneration, request.RequestId);
            Check(failed.Status == NativeCallStatus.BadState && failed.State == RequestStateV1.Failed
                && failed.EntityGeneration == 0 && failed.EntityIssuance == 0, "malformed issuance escaped");
            host.CorruptEntity = false;
            Check(world.Poll(request.OwnerGeneration, request.RequestId).Status == NativeCallStatus.BadState,
                "malformed terminal result regressed");
            Check(world.DeleteEntity(request.OwnerGeneration + 1, request.RequestId, 500) == NativeCallStatus.StaleRequest
                && world.DeleteEntity(request.OwnerGeneration, request.RequestId, 500) == NativeCallStatus.StaleRequest
                && host.DeleteCount == 0, "foreign or unissued entity was deleted");

            WorldRequestV1 next = world.SpawnVehicle(VehicleModel, new WorldPositionV1(12, 20, 30), 0, 500);
            WorldRequestV1 ready = world.Poll(next.OwnerGeneration, next.RequestId);
            EntityStateV1 entity = world.GetEntityState(ready.EntityGeneration, ready.EntityIssuance);
            Check(entity.Handle == 0 && entity.NativeHandleLow == HandleLow && entity.NativeHandleHigh == HandleHigh,
                "full native handle was lost or truncated");
            Check(world.DeleteEntity(ready.EntityGeneration, ready.EntityIssuance, 500) == NativeCallStatus.NotReady,
                "delete did not report pending");
            host.BadDelete = true;
            Check(world.DeleteEntity(ready.EntityGeneration, ready.EntityIssuance, 4000) == NativeCallStatus.BadState,
                "delete success without disappearance was accepted");
            EntityStateV1 scrubbed = world.GetEntityState(ready.EntityGeneration, ready.EntityIssuance);
            Check(scrubbed.Snapshot.Status == NativeCallStatus.BadState && scrubbed.Fields == EntityFieldsV1.None
                && scrubbed.NativeHandleLow == 0 && scrubbed.NativeHandleHigh == 0, "failed readback kept stale handle cells");
            Check(world.DeleteEntity(ready.EntityGeneration, ready.EntityIssuance, 500) == NativeCallStatus.BadState
                && host.DeleteCount == 1, "uncertain delete was submitted again");
            Check(parent.TryClose() == NativeCallStatus.Ok && host.CloseCount == 1
                && parent.GetLiveWorld(out first) == NativeCallStatus.BadState && first == null, "close left admission open");
        }

        private static void RetainedTerminalPollObservesCreatorProof(Host host)
        {
            var world = new HostSpawnWorldService(Capture(host));

            // Timeout: the V6 host freezes TimedOut with Retained set before
            // creator entry is known, then a later owned hit can add
            // MayHaveStarted without changing status or the empty readback.
            host.TerminalStatus = (int)NativeCallStatus.TimedOut;
            host.TerminalFlags = SpawnResultNative.Retained;
            host.LateTerminalFlags = SpawnResultNative.MayHaveStarted | SpawnResultNative.Retained;
            WorldRequestV1 timeout = world.SpawnPed(PedModel, new WorldPositionV1(8, 20, 30), 0, 500);
            Check(timeout.State == RequestStateV1.Pending, "timeout spawn did not queue");
            WorldRequestV1 timedOut = world.Poll(timeout.OwnerGeneration, timeout.RequestId);
            Check(timedOut.State == RequestStateV1.TimedOut && timedOut.Status == NativeCallStatus.TimedOut
                && (timedOut.Flags & WorldRequestV1.MayHaveStartedFlag) == 0
                && timedOut.EntityGeneration == 0 && timedOut.EntityIssuance == 0
                && timedOut.ModelKey == PedModel, "timeout before creator proof was not a retained empty receipt");
            host.RefuseNextTicketPolls = 1;
            WorldRequestV1 refused = world.Poll(timeout.OwnerGeneration, timeout.RequestId);
            Check(refused.State == RequestStateV1.TimedOut && refused.Status == NativeCallStatus.TimedOut
                && (refused.Flags & WorldRequestV1.MayHaveStartedFlag) == 0,
                "transient poll refusal replaced the frozen timeout or fabricated MayHaveStarted");
            host.TerminalStatus = (int)NativeCallStatus.Cancelled;
            WorldRequestV1 unstable = world.Poll(timeout.OwnerGeneration, timeout.RequestId);
            Check(unstable.State == RequestStateV1.TimedOut && unstable.Status == NativeCallStatus.TimedOut
                && (unstable.Flags & WorldRequestV1.MayHaveStartedFlag) == 0,
                "status-changing observation replaced the frozen timeout");
            host.TerminalStatus = (int)NativeCallStatus.TimedOut;
            host.LateTerminalArrived = true;
            WorldRequestV1 proved = world.Poll(timeout.OwnerGeneration, timeout.RequestId);
            Check(proved.State == RequestStateV1.TimedOut && proved.Status == NativeCallStatus.TimedOut
                && (proved.Flags & WorldRequestV1.MayHaveStartedFlag) != 0
                && proved.EntityGeneration == 0 && proved.EntityIssuance == 0,
                "Poll did not observe creator proof after timeout");
            int pollsAfterTimeoutProof = host.TicketPollCount;
            Check((world.Poll(timeout.OwnerGeneration, timeout.RequestId).Flags
                    & WorldRequestV1.MayHaveStartedFlag) != 0, "timeout creator proof regressed");
            Check(host.TicketPollCount == pollsAfterTimeoutProof,
                "Poll kept observing a timeout receipt after creator proof arrived");

            // Cancel: freezing goes through the Cancel callback exactly once.
            // Later creator proof is observed through PollTicket, never by
            // repeating the Cancel callback.
            host.TerminalStatus = (int)NativeCallStatus.Cancelled;
            host.TerminalFlags = SpawnResultNative.Retained;
            host.LateTerminalFlags = SpawnResultNative.MayHaveStarted | SpawnResultNative.Retained;
            host.LateTerminalArrived = false;
            WorldRequestV1 cancelRequest = world.SpawnVehicle(VehicleModel, new WorldPositionV1(12, 20, 30), 0, 500);
            Check(cancelRequest.State == RequestStateV1.Pending, "cancel spawn did not queue");
            WorldRequestV1 cancelled = world.Cancel(cancelRequest.OwnerGeneration, cancelRequest.RequestId);
            Check(cancelled.State == RequestStateV1.Cancelled && cancelled.Status == NativeCallStatus.Cancelled
                && (cancelled.Flags & WorldRequestV1.MayHaveStartedFlag) == 0 && host.CancelCount == 1,
                "cancel did not freeze a retained empty receipt");
            WorldRequestV1 cancelledAgain = world.Cancel(cancelRequest.OwnerGeneration, cancelRequest.RequestId);
            Check(cancelledAgain.State == RequestStateV1.Cancelled
                && (cancelledAgain.Flags & WorldRequestV1.MayHaveStartedFlag) == 0 && host.CancelCount == 1,
                "repeated Cancel re-entered the host");
            WorldRequestV1 polledCancelled = world.Poll(cancelRequest.OwnerGeneration, cancelRequest.RequestId);
            Check(polledCancelled.State == RequestStateV1.Cancelled && polledCancelled.Status == NativeCallStatus.Cancelled
                && (polledCancelled.Flags & WorldRequestV1.MayHaveStartedFlag) == 0 && host.CancelCount == 1,
                "Poll before creator proof changed the frozen cancel");
            host.LateTerminalArrived = true;
            WorldRequestV1 provedCancelled = world.Poll(cancelRequest.OwnerGeneration, cancelRequest.RequestId);
            Check(provedCancelled.State == RequestStateV1.Cancelled && provedCancelled.Status == NativeCallStatus.Cancelled
                && (provedCancelled.Flags & WorldRequestV1.MayHaveStartedFlag) != 0 && host.CancelCount == 1,
                "Poll did not observe creator proof after cancel without a repeated Cancel");
            int pollsAfterCancelProof = host.TicketPollCount;
            Check((world.Poll(cancelRequest.OwnerGeneration, cancelRequest.RequestId).Flags
                    & WorldRequestV1.MayHaveStartedFlag) != 0, "cancel creator proof regressed");
            Check(host.TicketPollCount == pollsAfterCancelProof,
                "Poll kept observing a cancel receipt after creator proof arrived");

            // SpawnBudgetExceeded from a failed spawn: internal cleanup can
            // legitimately clear Retained while status and MayHaveStarted stay.
            host.TerminalStatus = (int)NativeCallStatus.SpawnBudgetExceeded;
            host.TerminalFlags = SpawnResultNative.MayHaveStarted | SpawnResultNative.Retained;
            host.LateTerminalFlags = SpawnResultNative.MayHaveStarted;
            host.LateTerminalArrived = false;
            WorldRequestV1 budgetRequest = world.SpawnPed(PedModel, new WorldPositionV1(8, 20, 30), 0, 500);
            WorldRequestV1 budget = world.Poll(budgetRequest.OwnerGeneration, budgetRequest.RequestId);
            Check(budget.State == RequestStateV1.Failed && budget.Status == NativeCallStatus.SpawnBudgetExceeded
                && (budget.Flags & WorldRequestV1.MayHaveStartedFlag) != 0
                && budget.EntityGeneration == 0 && budget.EntityIssuance == 0,
                "spawn-budget refusal was not a retained empty receipt");
            host.LateTerminalArrived = true;
            WorldRequestV1 budgetCleared = world.Poll(budgetRequest.OwnerGeneration, budgetRequest.RequestId);
            Check(budgetCleared.State == RequestStateV1.Failed && budgetCleared.Status == NativeCallStatus.SpawnBudgetExceeded
                && (budgetCleared.Flags & WorldRequestV1.MayHaveStartedFlag) != 0,
                "internal cleanup retention removal was rejected");
            int pollsAfterBudgetClear = host.TicketPollCount;
            Check(world.Poll(budgetRequest.OwnerGeneration, budgetRequest.RequestId).Status
                == NativeCallStatus.SpawnBudgetExceeded, "spawn-budget outcome regressed after retention cleared");
            Check(host.TicketPollCount == pollsAfterBudgetClear,
                "Poll kept observing a spawn-budget receipt after retention cleared");

            // StalledHit before creator/delete entry: a terminal receipt
            // with empty flags (no MayHaveStarted, no Retained) and an
            // empty readback. It is cached as Failed and never re-observed.
            host.TerminalStatus = (int)NativeCallStatus.StalledHit;
            host.TerminalFlags = 0;
            host.LateTerminalFlags = 0;
            host.LateTerminalArrived = false;
            WorldRequestV1 stalledRequest = world.SpawnPed(PedModel, new WorldPositionV1(8, 20, 30), 0, 500);
            Check(stalledRequest.State == RequestStateV1.Pending, "stalled-hit spawn did not queue");
            WorldRequestV1 stalled = world.Poll(stalledRequest.OwnerGeneration, stalledRequest.RequestId);
            Check(stalled.State == RequestStateV1.Failed && stalled.Status == NativeCallStatus.StalledHit
                && (stalled.Flags & WorldRequestV1.MayHaveStartedFlag) == 0
                && stalled.EntityGeneration == 0 && stalled.EntityIssuance == 0
                && stalled.ModelKey == PedModel, "stalled-hit refusal was not an empty terminal receipt");
            int pollsAfterStalled = host.TicketPollCount;
            Check(world.Poll(stalledRequest.OwnerGeneration, stalledRequest.RequestId).Status
                == NativeCallStatus.StalledHit, "stalled-hit outcome regressed");
            Check(host.TicketPollCount == pollsAfterStalled,
                "Poll kept observing an empty-flag stalled-hit receipt");

            // A retained StalledHit receipt is observed like SpawnBudget:
            // cleanup may clear Retained with started proof still empty.
            host.TerminalFlags = SpawnResultNative.Retained;
            host.LateTerminalFlags = 0;
            host.LateTerminalArrived = false;
            WorldRequestV1 retainedStalledRequest = world.SpawnVehicle(VehicleModel, new WorldPositionV1(12, 20, 30), 0, 500);
            WorldRequestV1 retainedStalled = world.Poll(retainedStalledRequest.OwnerGeneration, retainedStalledRequest.RequestId);
            Check(retainedStalled.State == RequestStateV1.Failed && retainedStalled.Status == NativeCallStatus.StalledHit
                && (retainedStalled.Flags & WorldRequestV1.MayHaveStartedFlag) == 0,
                "retained stalled-hit refusal was not a failed empty receipt");
            host.LateTerminalArrived = true;
            WorldRequestV1 stalledCleared = world.Poll(retainedStalledRequest.OwnerGeneration, retainedStalledRequest.RequestId);
            Check(stalledCleared.State == RequestStateV1.Failed && stalledCleared.Status == NativeCallStatus.StalledHit
                && (stalledCleared.Flags & WorldRequestV1.MayHaveStartedFlag) == 0,
                "stalled-hit retention clearing was rejected or fabricated creator proof");
            int pollsAfterStalledClear = host.TicketPollCount;
            Check(world.Poll(retainedStalledRequest.OwnerGeneration, retainedStalledRequest.RequestId).Status
                == NativeCallStatus.StalledHit, "stalled-hit outcome regressed after retention cleared");
            Check(host.TicketPollCount == pollsAfterStalledClear,
                "Poll kept observing a stalled-hit receipt after retention cleared");

            Check(world.TryClose() == NativeCallStatus.Ok && host.CloseCount == 1,
                "retained terminal test did not close its owner");
        }

        private static void RejectContradictoryStalledHitReceipts(Host host)
        {
            var world = new HostSpawnWorldService(Capture(host));

            // StalledHit is a pre-entry timeout. A host receipt that claims
            // creator proof with that status is malformed and must not be
            // accepted as a terminal spawn result.
            host.TerminalStatus = (int)NativeCallStatus.StalledHit;
            host.TerminalFlags = SpawnResultNative.MayHaveStarted;
            WorldRequestV1 stalled = world.SpawnPed(PedModel,
                new WorldPositionV1(8, 20, 30), 0, 500);
            WorldRequestV1 malformedSpawn = world.Poll(stalled.OwnerGeneration, stalled.RequestId);
            Check(malformedSpawn.State == RequestStateV1.Failed
                && malformedSpawn.Status == NativeCallStatus.BadState
                && (malformedSpawn.Flags & WorldRequestV1.MayHaveStartedFlag) != 0,
                "StalledHit with creator proof escaped spawn receipt validation");

            // A pre-entry delete stall is valid only while its delete proof
            // remains empty. Exercise that accepted shape first, then reject
            // the contradictory DeleteMayHaveStarted variant.
            host.TerminalStatus = 0;
            host.Ready = true;
            host.DeleteStatusOverride = (int)NativeCallStatus.StalledHit;
            host.DeleteFlags = 0;
            WorldRequestV1 validRequest = world.SpawnVehicle(VehicleModel,
                new WorldPositionV1(12, 20, 30), 0, 500);
            WorldRequestV1 valid = world.Poll(validRequest.OwnerGeneration, validRequest.RequestId);
            Check(valid.State == RequestStateV1.Ready && valid.Status == NativeCallStatus.Ok,
                "setup spawn for pre-entry delete stall did not become ready");
            Check(world.DeleteEntity(valid.EntityGeneration, valid.EntityIssuance, 500)
                == NativeCallStatus.NotReady, "pre-entry delete stall did not queue");
            Check(world.DeleteEntity(valid.EntityGeneration, valid.EntityIssuance, 500)
                == NativeCallStatus.StalledHit,
                "valid pre-entry delete stall was rejected");

            host.DeleteFlags = SpawnResultNative.DeleteMayHaveStarted;
            WorldRequestV1 malformedRequest = world.SpawnVehicle(VehicleModel,
                new WorldPositionV1(12, 20, 30), 0, 500);
            WorldRequestV1 malformedReady = world.Poll(malformedRequest.OwnerGeneration,
                malformedRequest.RequestId);
            Check(malformedReady.State == RequestStateV1.Ready,
                "setup spawn for malformed delete stall did not become ready");
            Check(world.DeleteEntity(malformedReady.EntityGeneration, malformedReady.EntityIssuance, 500)
                == NativeCallStatus.NotReady, "malformed delete stall did not queue");
            Check(world.DeleteEntity(malformedReady.EntityGeneration, malformedReady.EntityIssuance, 500)
                == NativeCallStatus.BadState,
                "StalledHit with delete proof escaped delete receipt validation");

            Check(world.TryClose() == NativeCallStatus.Ok && host.CloseCount == 1,
                "stalled-hit validation test did not close its owner");
        }

        private static void RunBuiltTrainer(Host host)
        {
            string plugin = typeof(TrainerDemoPlugin).Assembly.Location;
            string entry = File.ReadAllText(Path.ChangeExtension(plugin, ".entry")).Trim();
            string contract = typeof(ContractInfo).Assembly.Location;
            byte[] request = Encoding.UTF8.GetBytes(string.Join("\n", new[] {
                plugin, entry, FileHash.Sha256Hex(plugin), FileHash.Sha256Hex(contract),
                RequestParser.ExpectedTitleIdentity, "happy"
            }));
            Environment.SetEnvironmentVariable("SENTINEL_FACADE_SERVICES", "1");
            Environment.SetEnvironmentVariable("SENTINEL_TRAINER_DEMO_AUTORUN", null);
            Environment.SetEnvironmentVariable("SENTINEL_TRAINER_DEMO_VEHICLE_MODEL", null);
            Environment.SetEnvironmentVariable("SENTINEL_TRAINER_DEMO_TRIGGER_VK", null);
            Environment.SetEnvironmentVariable("SENTINEL_TRAINER_PED_MODEL", "0xFEDCBA9876543210");
            Environment.SetEnvironmentVariable("SENTINEL_TRAINER_VEHICLE_MODEL", "0xABCDEF0123456789");
            Check(Capture(host) != null, "built trainer could not capture V6");
            IntPtr buffer = Marshal.AllocHGlobal(request.Length);
            ulong token;
            try
            {
                Marshal.Copy(request, 0, buffer, request.Length);
                Check(BootstrapHost.LoadBoundary(buffer, (uint)request.Length, out token) == Status.Ok && token != 0,
                    "bootstrap refused the built TrainerDemo");
            }
            finally { Marshal.FreeHGlobal(buffer); }

            try
            {
                Tick(host, token, 1, false);
                Tick(host, token, 2, true);
                Check(host.Submissions.Count == 1 && host.Submissions[0].Kind == 1
                    && host.Submissions[0].Model == PedModel && host.Submissions[0].Offset.X == -2
                    && host.Submissions[0].TimeoutMilliseconds == 60000,
                    "ped submission lost kind, full model, player-relative offset or timeout");
                host.Ready = true;
                Tick(host, token, 3, false);
                Check(host.Submissions.Count == 2 && host.Submissions[1].Kind == 2
                    && host.Submissions[1].Model == VehicleModel && host.Submissions[1].Offset.X == 2
                    && host.Submissions[1].TimeoutMilliseconds == 60000,
                    "vehicle submission lost kind, full model, player-relative offset or timeout");
                Check(Tick(host, token, 4, true) == Status.Ok && host.DeleteCount == 2, "trainer did not queue two deletes");
                Check(Tick(host, token, 5, true) == Status.Ok && host.DeleteCount == 2,
                    "pending deletion retried its native request or ended the trainer");
                host.Gone = true;
                Check(Tick(host, token, 6, true) == Status.Completed && host.DeleteCount == 2,
                    "confirmed disappearance did not finish the demo");
            }
            finally
            {
                int unloaded = BootstrapHost.UnloadBoundary(token, 1000);
                if (unloaded == Status.RetainedClosed) unloaded = BootstrapHost.UnloadBoundary(token, 1000);
                Check(unloaded == Status.Unloaded && host.CloseCount == 1, "managed unload did not close its spawn owner");
            }
        }

        private static void ExpiredPlacementRequiresAnExplicitPlayerRead(Host host)
        {
            var world = new HostSpawnWorldService(Capture(host));
            EntitySnapshotV1 player = world.GetPlayerEntities().Entities[0];
            host.PlayerPosition = new WorldPositionV1(13, 20, 30);
            host.PlayerLookupExpired = true;
            Check(world.SpawnPed(PedModel, new WorldPositionV1(8, 20, 30), 0, 500).Status == NativeCallStatus.NotReady
                && host.Submissions.Count == 0, "submission renewed an expired player lookup");
            world.DeleteEntity(player.EntityGeneration, player.EntityIssuance, 500);
            Check(world.SpawnVehicle(VehicleModel, new WorldPositionV1(12, 20, 30), 0, 500).Status == NativeCallStatus.NotReady
                && host.Submissions.Count == 0, "deletion check renewed an expired player lookup");
            EntitySnapshotV1 fresh = world.GetEntityState(player.EntityGeneration, player.EntityIssuance).Snapshot;
            Check(fresh.Status == NativeCallStatus.Ok && fresh.Position.X == 13, "explicit read did not refresh the player");
            Check(world.SpawnPed(PedModel, new WorldPositionV1(11, 20, 30), 0, 500).State == RequestStateV1.Pending
                && host.Submissions.Count == 1 && host.Submissions[0].Offset.X == -2, "fresh placement failed");
            Check(world.TryClose() == NativeCallStatus.Ok, "placement fixture did not close");
        }

        private static void PlayerRefreshPreservesTheObservedOffset(Host host)
        {
            var world = new HostSpawnWorldService(Capture(host));
            EntitySnapshotV1 player = world.GetPlayerEntities().Entities[0];
            EntityStateV1 pose = world.GetEntityState(player.EntityGeneration, player.EntityIssuance);
            host.PlayerPosition = new WorldPositionV1(11, 20, 30);
            host.PlayerHeading = 90;
            WorldRequestV1 placed = world.SpawnPed(PedModel,
                new WorldPositionV1(pose.Snapshot.Position.X - 2, 20, 30), pose.Snapshot.HeadingDegrees, 500);
            Check(placed.State == RequestStateV1.Pending && host.Submissions.Count == 1
                && host.Submissions[0].Offset.X == -2, "pose refresh changed the intended player-relative offset");
            var newer = world.GetEntityState(player.EntityGeneration, player.EntityIssuance).Snapshot;
            Check(newer.Status == NativeCallStatus.Ok && newer.Position.X == 11 && newer.HeadingDegrees == 90,
                "player retained the initial pose after a refresh");
            host.PlayerIssuance++;
            Check(world.GetEntityState(player.EntityGeneration, player.EntityIssuance).Snapshot.Status == NativeCallStatus.StaleRequest
                && world.SpawnPed(PedModel, new WorldPositionV1(11, 18, 30), 90, 500).Status == NativeCallStatus.StaleRequest
                && host.Submissions.Count == 1, "a new player incarnation reused the old reference or placement");
            Check(world.TryClose() == NativeCallStatus.Ok, "player refresh test did not close its owner");
        }

        private static int Tick(Host host, ulong token, ulong frame, bool key)
        {
            host.Frame = frame;
            host.KeyDown = key;
            IntPtr input = Marshal.AllocHGlobal(24);
            IntPtr output = Marshal.AllocHGlobal(16);
            try
            {
                Marshal.StructureToPtr(new NativeTickV1 { Index = frame, DeltaSeconds = 0.016 }, input, false);
                Check(BootstrapHost.AdvanceBoundary(token, input, output) == Status.Ok, "managed tick boundary failed");
                return Marshal.ReadInt32(output, 4);
            }
            finally
            {
                Marshal.FreeHGlobal(output);
                Marshal.FreeHGlobal(input);
            }
        }

        private static HostSpawnCallbacks Capture(Host host)
        {
            string error;
            Check(BootstrapHost.TryCaptureHostApi(host.Table, out error), error ?? "V1 capture failed");
            return BootstrapHost.SpawnCallbacks;
        }

        private static void OwnershipGenerationReuseAndCloseFault(Host host)
        {
            var first = new HostSpawnWorldService(Capture(host));
            WorldRequestV1 pending = first.SpawnPed(PedModel, new WorldPositionV1(8, 20, 30), 0, 500);
            host.Ready = true;
            WorldRequestV1 old = first.Poll(pending.OwnerGeneration, pending.RequestId);
            EntityStateV1 original = first.GetEntityState(old.EntityGeneration, old.EntityIssuance);
            host.CloseStatus = (int)NativeCallStatus.Fault;
            Check(first.TryClose() == NativeCallStatus.Fault && first.Availability == NativeCallStatus.BadState,
                "faulted close lost cleanup identity or reopened admission");
            host.CloseStatus = 0;
            Check(first.TryClose() == NativeCallStatus.Ok && first.TryClose() == NativeCallStatus.Ok
                && host.CloseCount == 1 && host.CloseAttempts == 2, "close did not retry fault exactly once");
            host.Generation++;
            var second = new HostSpawnWorldService(Capture(host));
            WorldRequestV1 next = second.SpawnPed(PedModel, new WorldPositionV1(8, 20, 30), 0, 500);
            WorldRequestV1 acquired = second.Poll(next.OwnerGeneration, next.RequestId);
            EntityStateV1 replacement = second.GetEntityState(acquired.EntityGeneration, acquired.EntityIssuance);
            Check(replacement.HandleLow == original.HandleLow && replacement.HandleHigh == original.HandleHigh
                && acquired.EntityGeneration != old.EntityGeneration, "fixture did not reuse the full handle across generations");
            Check(second.DeleteEntity(old.EntityGeneration, old.EntityIssuance, 500) == NativeCallStatus.StaleRequest
                && second.DeleteEntity(acquired.EntityGeneration, old.EntityIssuance, 500) == NativeCallStatus.StaleRequest
                && first.DeleteEntity(old.EntityGeneration, old.EntityIssuance, 500) == NativeCallStatus.BadState
                && host.DeleteCount == 0, "numeric handle reuse granted old cleanup authority");
            Check(second.DeleteEntity(acquired.EntityGeneration, acquired.EntityIssuance, 500) == NativeCallStatus.NotReady,
                "new generation could not request its own cleanup");
            host.Gone = true;
            Check(second.DeleteEntity(acquired.EntityGeneration, acquired.EntityIssuance, 500) == NativeCallStatus.Ok
                && second.DeleteEntity(acquired.EntityGeneration, acquired.EntityIssuance, 500) == NativeCallStatus.StaleRequest
                && host.DeleteCount == 1, "replacement delete was not exactly once");
            Check(second.TryClose() == NativeCallStatus.Ok && host.CloseCount == 2, "replacement owner did not close");
            Console.WriteLine("PASS OwnershipGenerationReuseAndCloseFault");
        }

        private static void Check(bool condition, string message)
        {
            if (!condition) throw new InvalidOperationException(message);
            _assertions++;
        }

        private sealed class Host : IDisposable
        {
            internal readonly IntPtr Table = Marshal.AllocHGlobal(336);
            internal readonly List<SpawnRequestNative> Submissions = new List<SpawnRequestNative>();
            private readonly HashSet<ulong> _deletions = new HashSet<ulong>();
            private readonly List<Delegate> _roots = new List<Delegate>();
            private bool _opened;
            internal bool Ready;
            internal bool Gone;
            internal bool CorruptEntity;
            internal bool BadDelete;
            internal bool KeyDown;
            internal ulong Frame;
            internal ulong PlayerIssuance = 90;
            internal bool PlayerLookupExpired;
            internal ulong Generation = 77;
            internal int CloseStatus, CloseAttempts;
            internal WorldPositionV1 PlayerPosition = new WorldPositionV1(10, 20, 30);
            internal float PlayerHeading;
            internal int CloseCount;
            internal int DeleteCount;
            internal int TerminalStatus;
            internal uint TerminalFlags;
            internal uint LateTerminalFlags;
            internal bool LateTerminalArrived;
            internal int RefuseNextTicketPolls;
            internal int CancelCount;
            internal int TicketPollCount;
            internal int DeleteStatusOverride;
            internal uint DeleteFlags = SpawnResultNative.DeleteMayHaveStarted;

            internal Host()
            {
                Marshal.Copy(new byte[336], 0, Table, 336);
                Marshal.WriteInt32(Table, 0, 1);
                Marshal.WriteInt32(Table, 4, 336);
                Marshal.WriteIntPtr(Table, 16, Table);
                for (int i = 0; i < 32; i++) Marshal.WriteByte(Table, 48 + i, 0x53);
                Marshal.WriteInt32(Table, 264, 1);
                Marshal.WriteInt32(Table, 268, 288);
                Marshal.WriteInt32(Table, 288, 1);
                Marshal.WriteInt32(Table, 292, 336);
                Install(8, new NativeLogDelegate(Log));
                Install(280, new FacadeCallbackV1Delegate(Facade));
                Install(296, new SpawnOpenV1Delegate(Open));
                Install(304, new SpawnSubmitV1Delegate(Submit));
                Install(312, new SpawnPollV1Delegate(Poll));
                Install(320, new SpawnDeleteV1Delegate(Delete));
                Install(328, new SpawnCloseV1Delegate(Close));
            }

            private void Install(int offset, Delegate callback)
            {
                _roots.Add(callback);
                Marshal.WriteIntPtr(Table, offset, Marshal.GetFunctionPointerForDelegate(callback));
            }

            private int Open(IntPtr context, ref WorldOwnerNative owner)
            {
                if (_opened || context != Table || owner.Size != 24 || owner.Version != 1) return -7;
                _opened = true;
                owner.Id = 10;
                owner.Generation = Generation;
                return 0;
            }

            private bool Owns(IntPtr context, WorldOwnerNative owner)
            {
                return _opened && context == Table && owner.Id == 10 && owner.Generation == Generation;
            }

            private int Submit(IntPtr context, ref WorldOwnerNative owner, ref SpawnRequestNative request,
                ref SpawnResultNative result)
            {
                if (!Owns(context, owner) || request.Size != 40 || request.Version != 1 || request.Reserved != 0
                    || result.Size != 112 || result.Version != 1 || request.TimeoutMilliseconds == 0) return -7;
                Submissions.Add(request);
                result.Ticket = 100 + (ulong)Submissions.Count;
                result.Kind = request.Kind;
                result.Model = request.Model;
                result.Status = -18;
                return 0;
            }

            private int Poll(IntPtr context, ref WorldOwnerNative owner, uint operation, ulong id, ref SpawnResultNative result)
            {
                if (!Owns(context, owner) || result.Size != 112 || result.Version != 1) return -7;
                if ((operation == HostSpawnCallbacks.PollPlayer && id == 0)
                    || (operation == HostSpawnCallbacks.ValidatePlayer && id != 0))
                {
                    if (operation == HostSpawnCallbacks.PollPlayer) PlayerLookupExpired = false;
                    else if (id != PlayerIssuance) return (int)NativeCallStatus.StaleRequest;
                    else if (PlayerLookupExpired) return (int)NativeCallStatus.NotReady;
                    Readback(ref result, PlayerIssuance, owner.Generation);
                    result.Entity.Id = ulong.MaxValue;
                    result.Kind = 1;
                    result.Model = 15;
                    result.Position = PlayerPosition;
                    result.HeadingDegrees = PlayerHeading;
                    return 0;
                }
                if (TerminalStatus != 0)
                {
                    if (operation == HostSpawnCallbacks.CancelTicket) CancelCount++;
                    else if (operation == HostSpawnCallbacks.PollTicket) TicketPollCount++;
                    else return -17;
                    if (id <= 100 || id > 100 + (ulong)Submissions.Count) return -17;
                    if (operation == HostSpawnCallbacks.PollTicket && RefuseNextTicketPolls > 0)
                    {
                        RefuseNextTicketPolls--;
                        return -17;
                    }
                    SpawnRequestNative terminalRequest = Submissions[(int)(id - 101)];
                    result.Ticket = id;
                    result.Kind = terminalRequest.Kind;
                    result.Model = terminalRequest.Model;
                    result.Status = TerminalStatus;
                    result.Flags = LateTerminalArrived ? LateTerminalFlags : TerminalFlags;
                    return 0;
                }
                if (operation != HostSpawnCallbacks.PollTicket || id <= 100 || id > 100 + (ulong)Submissions.Count) return -17;
                SpawnRequestNative request = Submissions[(int)(id - 101)];
                result.Ticket = id;
                result.Kind = request.Kind;
                result.Model = request.Model;
                result.Status = Ready ? 0 : -18;
                if (!Ready) return 0;
                Readback(ref result, id, owner.Generation);
                result.Flags = SpawnResultNative.MayHaveStarted;
                if (CorruptEntity) result.Entity.Issuance++;
                if (_deletions.Contains(id))
                {
                    result.Flags |= SpawnResultNative.DeleteRequested | DeleteFlags;
                    result.DeleteStatus = DeleteStatusOverride != 0
                        ? DeleteStatusOverride : (Gone || BadDelete ? 0 : -18);
                    if (Gone) result.Flags |= SpawnResultNative.EntityGone;
                }
                return 0;
            }

            private static void Readback(ref SpawnResultNative result, ulong id, ulong generation)
            {
                result.Entity = WorldEntityRefNative.Create(id, generation, id);
                result.HandleLow = HandleLow;
                result.HandleHigh = HandleHigh;
                result.Health = 250;
                result.Position = new WorldPositionV1(11, 22, 33);
            }

            private int Delete(IntPtr context, ref WorldOwnerNative owner, ref WorldEntityRefNative entity, uint timeout)
            {
                if (!Owns(context, owner) || entity.Generation != owner.Generation || entity.Issuance != entity.Id
                    || entity.Id <= 100 || entity.Id > 100 + (ulong)Submissions.Count || timeout == 0) return -17;
                DeleteCount++;
                _deletions.Add(entity.Id);
                return -18;
            }

            private int Close(IntPtr context, ref WorldOwnerNative owner)
            {
                if (!Owns(context, owner)) return -17;
                CloseAttempts++;
                if (CloseStatus != 0) return CloseStatus;
                _opened = false;
                CloseCount++;
                return 0;
            }

            private int Facade(IntPtr context, uint operation, IntPtr words, uint count, IntPtr payload, uint length)
            {
                if (count != 16) return -1;
                if (operation == FacadeNativeOps.Focus) Marshal.WriteInt64(words, 0, 2);
                if (operation == FacadeNativeOps.Key)
                {
                    Marshal.WriteInt64(words, 8, KeyDown ? 1 : 0);
                    Marshal.WriteInt64(words, 16, (long)Frame);
                }
                if (operation == FacadeNativeOps.Tick) Marshal.WriteInt64(words, 0, (long)Frame);
                if (operation == FacadeNativeOps.OwnerOpen || operation == FacadeNativeOps.OwnerClose)
                    Marshal.WriteInt64(words, 0, Marshal.ReadInt64(words, 120));
                return 0;
            }

            private static void Log(IntPtr context, IntPtr message, ulong length) { }

            public void Dispose() { Marshal.FreeHGlobal(Table); }
        }
    }
}
