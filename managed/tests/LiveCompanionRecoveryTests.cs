using System;
using System.Collections.Generic;
using System.Threading;
using Sentinel;
using Sentinel.Managed.Contract;

namespace Sentinel.Tests
{
    public static class LiveCompanionRecoveryTests
    {
        private static int assertions;

        public static int Main()
        {
            var tests = new Dictionary<string, Action> {
                { "pending_delete_polls_original_identity_in_reverse_order", PendingDelete },
                { "pending_delete_deadline_stops_polling_and_releases_ped", DeleteDeadline },
                { "terminal_delete_failures_never_retry_and_release_ped", TerminalFailures },
                { "throwing_delete_still_releases_ped", ThrowingDelete },
                { "throwing_cancel_preserves_stage_status_and_never_retries", ThrowingCancel },
                { "failed_readback_reports_unavailable_values", FailedReadback },
                { "unload_pending_reports_debt_and_is_idempotent", PendingUnload },
                { "cancel_racing_acquisition_releases_owned_entity", CancelAcquired },
                { "uncertain_cancel_reports_debt_without_resubmission", UncertainCancel },
                { "pending_cancel_observes_late_success_and_deletes_once", LateSuccess },
                { "pending_cancel_observes_late_failure_without_delete", LateFailure },
                { "pending_cancel_deadline_keeps_unknown_and_releases_ped", CancelDeadline },
                { "unload_pending_cancel_attempts_both_members_once", PendingCancelUnload },
                { "terminal_cancel_without_start_proof_remains_unknown", TerminalCancelUnknown },
                { "terminal_stall_without_creator_proof_keeps_ownership_unknown", TerminalStallUnknown },
                { "ped_timeout_stops_before_vehicle", PedTimeout },
                { "vehicle_timeout_releases_acquired_ped", VehicleTimeout },
                { "stage_diagnostics_keep_handles_and_absence_separate", Diagnostics },
                { "missing_player_reports_first_failure_without_spawn", MissingPlayer }
            };
            int failures = 0;
            foreach (var test in tests)
            {
                try { test.Value(); Console.WriteLine("PASS " + test.Key); }
                catch (Exception e) { failures++; Console.WriteLine("FAIL " + test.Key + ": " + e.Message); }
            }
            Console.WriteLine("LIVE_RECOVERY tests=" + tests.Count + " passed=" + (tests.Count - failures)
                + " failed=" + failures + " assertions=" + assertions + " offline=True");
            return failures == 0 ? 0 : 1;
        }

        private static void PendingDelete()
        {
            using (var run = new Run())
            {
                run.Acquire();
                run.Service.VehicleDeletes.Enqueue(NativeCallStatus.NotReady);
                run.Service.VehicleDeletes.Enqueue(NativeCallStatus.NotReady);
                run.Stop();
                Check(run.Service.Deletes.Count == 1 && run.Service.Deletes[0] == 2, "vehicle was not first");
                run.Tick();
                Check(run.Service.Deletes.Count == 2 && run.Service.Deletes[1] == 2, "pending vehicle was not polled");
                run.Tick();
                Check(string.Join(",", run.Service.Deletes) == "2,2,2,1", "ped overtook pending vehicle");
                run.Tick();
                Check(run.Service.Deletes.Count == 4 && run.Trace.Contains("closed unresolved=False"), "cleanup repeated or did not drain");
                Check(run.Service.DeleteTimeouts.TrueForAll(delegate(uint t) { return t == 5000; }), "delete deadline changed");
            }
        }

        private static void TerminalFailures()
        {
            foreach (var status in new[] { NativeCallStatus.Fault, NativeCallStatus.TimedOut, NativeCallStatus.Unsupported, NativeCallStatus.StaleRequest })
            using (var run = new Run())
            {
                run.Acquire();
                run.Service.VehicleDeletes.Enqueue(status);
                run.Stop(); run.Tick(); run.Unload();
                Check(string.Join(",", run.Service.Deletes) == "2,1", "terminal deletion retried or ped leaked: " + status);
                Check(run.Trace.Contains("closed unresolved=True") && run.Trace.Contains("first_failure stage=delete-Vehicle status=" + status), "terminal cleanup debt was silent");
            }
        }

        private static void DeleteDeadline()
        {
            using (var run = new Run())
            {
                run.Acquire(); run.Service.VehicleDeletes.Enqueue(NativeCallStatus.NotReady);
                run.Stop(); run.Now = 4999; run.Service.VehicleDeletes.Enqueue(NativeCallStatus.NotReady); run.Tick();
                Check(string.Join(",", run.Service.Deletes) == "2,2", "delete deadline expired early");
                run.Now = 5000; run.Tick(); run.Tick();
                Check(string.Join(",", run.Service.Deletes) == "2,2,1", "delete deadline extended or ped leaked");
                Check(run.Trace.Contains("first_failure stage=delete-Vehicle status=TimedOut") && run.Trace.Contains("closed unresolved=True"), "deadline lost cleanup debt");
            }
        }

        private static void ThrowingDelete()
        {
            using (var run = new Run())
            {
                run.Acquire(); run.Service.ThrowVehicleDelete = true;
                run.Stop(); run.Tick();
                Check(string.Join(",", run.Service.Deletes) == "2,1", "throw skipped ped or retried vehicle");
                Check(run.Trace.Contains("first_failure stage=delete-Vehicle status=Fault") && run.Trace.Contains("unresolved=True"), "throw lost failure stage");
            }
        }

        private static void PendingUnload()
        {
            using (var run = new Run())
            {
                run.Acquire(); run.Service.AlwaysPending = true;
                run.Stop(); run.Unload(); run.Unload();
                Check(string.Join(",", run.Service.Deletes) == "2,2,1", "unload did not try both identities once or repeated disposal");
                Check(run.Trace.Contains("cleanup abandoned Vehicle status=NotReady") && run.Trace.Contains("unload unresolved=True"), "pending unload claimed success");
            }
        }

        private static void ThrowingCancel()
        {
            using (var run = new Run())
            {
                run.Service.ThrowCancel = true;
                run.Tick(); run.Stop(); run.Tick(); run.Unload();
                Check(run.Service.Cancels == 1 && run.Service.Deletes.Count == 0, "cancel fault retried or deleted unknown entity");
                Check(run.Trace.Contains("first_failure stage=cancel-Ped status=TimedOut") && run.Trace.Contains("unresolved=True"), "cancel exception lost its operation or native status");
            }
        }

        private static void FailedReadback()
        {
            using (var run = new Run())
            {
                run.Service.FailSpawnReadback = true;
                run.Acquire(); run.Stop();
                Check(run.Trace.Contains("readback Ped status=Unsupported handle=unavailable position=unavailable persistence=unverified"), "failed readback invented coordinates");
                Check(run.Trace.Contains("first_failure stage=readback-Ped status=Unsupported"), "readback first failure was lost");
                Check(string.Join(",", run.Service.Deletes) == "2,1", "readback failure lost acquired cleanup authority");
            }
        }

        private static void CancelAcquired()
        {
            using (var run = new Run())
            {
                run.Service.CancelAcquires = true;
                run.Tick(); run.Stop(); run.Tick();
                Check(run.Service.Cancels == 1 && string.Join(",", run.Service.Deletes) == "1", "cancel acquisition leaked or repeated");
                Check(run.Trace.Contains("Ped cancel=Ok state=Ready may_have_started=True"), "cancellation race status missing");
            }
        }

        private static void UncertainCancel()
        {
            using (var run = new Run())
            {
                run.Tick(); run.Stop(); run.Tick(); run.Unload();
                Check(run.Service.Cancels == 1 && run.Service.PedSubmits == 1 && run.Service.VehicleSubmits == 0, "uncertain request resubmitted");
                Check(run.Trace.Contains("first_failure stage=cancel-Ped status=Cancelled") && run.Trace.Contains("closed unresolved=True"), "uncertain cancellation lost debt");
            }
        }

        private static void PedTimeout()
        {
            using (var run = new Run())
            {
                run.Service.TimeoutTicket = 1;
                run.Tick(); run.Tick(); run.Tick();
                Check(run.Service.PedSubmits == 1 && run.Service.VehicleSubmits == 0 && run.Service.Cancels == 0, "timeout resubmitted or fabricated a vehicle");
                Check(run.Trace.Contains("first_failure stage=spawn-Ped status=TimedOut") && run.Trace.Contains("closed unresolved=True"), "timeout without cleanup acknowledgement lost uncertainty");
            }
        }

        private static void LateSuccess()
        {
            using (var run = new Run())
            {
                run.Service.CancelPending = true;
                run.Tick(); run.Stop();
                Check(!run.Trace.Contains("closed "), "pending cancellation closed before observing its receipt");
                run.Tick(); run.Tick(); run.Unload();
                Check(run.Service.Cancels == 1 && run.Service.Polls == 1, "cancel was replayed or late receipt was not polled once");
                Check(string.Join(",", run.Service.Deletes) == "1", "late owned success was leaked or deleted twice");
                Check(run.Trace.Contains("closed unresolved=False"), "verified owned cleanup did not drain");
            }
        }

        private static void LateFailure()
        {
            using (var run = new Run())
            {
                run.Service.CancelPending = true; run.Service.LateFailure = true;
                run.Tick(); run.Stop(); run.Tick(); run.Tick(); run.Unload();
                Check(run.Service.Polls == 1 && run.Service.Cancels == 1, "late failure was not observed exactly once");
                Check(run.Service.Deletes.Count == 0 && run.Trace.Contains("closed unresolved=True"), "late failure fabricated a cleanup identity or release proof");
            }
        }

        private static void CancelDeadline()
        {
            using (var run = new Run())
            {
                run.Tick(); run.Tick();
                run.Service.CancelPending = true; run.Service.HoldCancelled = true;
                run.Stop(); run.Now = 4999; run.Tick();
                Check(run.Service.Deletes.Count == 0 && !run.Trace.Contains("closed "), "ped overtook unresolved vehicle cancellation");
                run.Now = 5000; run.Tick(); run.Tick();
                Check(run.Service.Polls == 2 && run.Service.Cancels == 1 && string.Join(",", run.Service.Deletes) == "1", "cancel deadline extended or ped leaked");
                Check(run.Trace.Contains("first_failure stage=cancel-Vehicle status=TimedOut") && run.Trace.Contains("closed unresolved=True"), "cancel deadline lost ownership uncertainty");
            }
        }

        private static void PendingCancelUnload()
        {
            using (var run = new Run())
            {
                run.Tick(); run.Tick();
                run.Service.CancelPending = true; run.Service.HoldCancelled = true;
                run.Stop(); run.Unload(); run.Unload();
                Check(run.Service.Cancels == 1 && run.Service.Polls == 2 && string.Join(",", run.Service.Deletes) == "1", "unload did not observe vehicle and release ped once");
                Check(run.Trace.Contains("cleanup abandoned Vehicle cancellation=Pending") && run.Trace.Contains("unload unresolved=True"), "unload pending cancellation claimed cleanup");
            }
        }

        private static void TerminalCancelUnknown()
        {
            using (var run = new Run())
            {
                run.Service.CancelWithoutStart = true;
                run.Tick(); run.Stop(); run.Tick(); run.Unload();
                Check(run.Service.Cancels == 1 && run.Service.Deletes.Count == 0, "terminal cancellation replayed or deleted without identity");
                Check(run.Trace.Contains("closed unresolved=True"), "absence of creator proof was treated as cleanup proof");
            }
        }

        private static void TerminalStallUnknown()
        {
            foreach (var status in new[] { NativeCallStatus.StalledHit, NativeCallStatus.SpawnBudgetExceeded })
            using (var run = new Run())
            {
                run.Service.FailedStatus = status;
                run.Tick(); run.Tick(); run.Tick(); run.Unload();
                Check(run.Service.PedSubmits == 1 && run.Service.VehicleSubmits == 0
                    && run.Service.Cancels == 0 && run.Service.Deletes.Count == 0,
                    "terminal failure resubmitted or fabricated cleanup authority");
                Check(run.Trace.Contains("state=Failed may_have_started=False unresolved=True ownership=unknown")
                    && run.Trace.Contains("closed unresolved=True"), "terminal " + status + " without cleanup proof was resolved");
            }
        }

        private static void VehicleTimeout()
        {
            using (var run = new Run())
            {
                run.Service.TimeoutTicket = 2;
                run.Tick(); run.Tick(); run.Tick(); run.Tick();
                Check(string.Join(",", run.Service.Deletes) == "1" && run.Service.VehicleSubmits == 1, "vehicle timeout leaked ped or resubmitted");
                Check(run.Trace.Contains("first_failure stage=spawn-Vehicle status=TimedOut"), "vehicle timeout stage missing");
            }
        }

        private static void Diagnostics()
        {
            using (var run = new Run())
            {
                run.Acquire(); run.Stop();
                Check(run.Trace.Contains("readiness stage=signals status=Ok gameplay=unverified"), "signals were presented as game readiness");
                Check(run.Trace.Contains("submitted Ped state=Requested status=Ok") && run.Trace.Contains("submitted Vehicle state=Requested status=Ok"), "submission status missing");
                Check(run.Trace.Contains("acquired Ped generation=000000000000004D issuance=0000000000000001")
                    && run.Trace.Contains("acquired Vehicle generation=000000000000004D issuance=0000000000000002"), "opaque identities missing");
                Check(run.Trace.Contains("readback Ped status=Ok") && run.Trace.Contains("handle_lo=0000000100000001 handle_hi=0000000200000001"), "full readback handle missing");
                Check(run.Trace.Contains("delete=Ok absence=unverified") && run.Trace.Contains("pair acquired seating unavailable"), "deletion or seating evidence was overstated");
            }
        }

        private static void MissingPlayer()
        {
            using (var run = new Run())
            {
                run.Service.NoPlayer = true; run.Tick(); run.Tick();
                Check(run.Service.PedSubmits == 0 && run.Service.VehicleSubmits == 0, "spawned without player");
                Check(run.Trace.Contains("first_failure stage=player status=NotFound"), "missing player failure was silent");
            }
        }

        private static void Check(bool condition, string message)
        {
            assertions++;
            if (!condition) throw new InvalidOperationException(message);
        }

        private sealed class Run : Rage.Plugin, IDisposable, ILogSinkV1
        {
            internal readonly Service Service = new Service();
            private readonly EventWaitHandle spawn, stop;
            private readonly Sentinel.Managed.Companion.LivePair pair;
            private readonly List<string> messages = new List<string>();
            private ulong tick;
            private bool unloaded;
            internal long Now;
            internal string Trace { get { return string.Join("\n", messages); } }

            internal Run()
            {
                string id = Guid.NewGuid().ToString("N");
                string prefix = @"Local\Companion-" + id;
                spawn = new EventWaitHandle(true, EventResetMode.AutoReset, prefix + "-spawn");
                stop = new EventWaitHandle(false, EventResetMode.AutoReset, prefix + "-delete");
                pair = new Sentinel.Managed.Companion.LivePair(this, id, delegate { return Now; });
                ((IManagedProgramV1)this).OnLoad(new PluginContextV1(this, null, new Provider(Service)));
            }
            public void Write(string message) { messages.Add(message); }
            public override StepResult OnTick(Tick value) { pair.Advance(); return StepResult.YieldNextTick(value.Index); }
            public override void OnUnload() { pair.Unload(); }
            internal void Tick() { ((IManagedProgramV1)this).OnTick(new TickV1(++tick, 0.01, 0)); }
            internal void Acquire() { Tick(); Tick(); Tick(); Check(Service.PedSubmits == 1 && Service.VehicleSubmits == 1, "pair not submitted"); }
            internal void Stop() { stop.Set(); Tick(); }
            internal void Unload() { if (!unloaded) { unloaded = true; ((IManagedProgramV1)this).OnUnload(); } else pair.Unload(); }
            public void Dispose() { try { Unload(); } finally { stop.Dispose(); spawn.Dispose(); } }
        }

        private sealed class Provider : Service, ILiveWorldProviderV1
        {
            private readonly Service live;
            internal Provider(Service value) { live = value; }
            public NativeCallStatus GetLiveWorld(out IWorldServiceV1 service) { service = live; return NativeCallStatus.Ok; }
        }

        private class Service : MarshalByRefObject, IWorldServiceV1, IEntityWorldServiceV1, IEntityLifecycleServiceV1
        {
            private readonly Dictionary<ulong, ulong> models = new Dictionary<ulong, ulong>();
            internal readonly Queue<NativeCallStatus> VehicleDeletes = new Queue<NativeCallStatus>();
            internal readonly List<ulong> Deletes = new List<ulong>();
            internal readonly List<uint> DeleteTimeouts = new List<uint>();
            internal int PedSubmits, VehicleSubmits, Cancels, Polls;
            private ulong cancelledTicket;
            internal bool CancelPending, HoldCancelled, LateFailure, CancelWithoutStart;
            internal NativeCallStatus FailedStatus;
            internal ulong TimeoutTicket;
            internal bool ThrowVehicleDelete, AlwaysPending, CancelAcquires, NoPlayer, ThrowCancel, FailSpawnReadback;
            public WorldRequestV1 RequestModel(ulong model, uint timeout) { throw new InvalidOperationException("unexpected standalone streaming"); }
            public ModelReadinessV1 GetModelReadiness(ulong model) { throw new InvalidOperationException("unexpected standalone readiness"); }
            public WorldRequestV1 SpawnPed(ulong model, WorldPositionV1 position, float heading, uint timeout)
            { PedSubmits++; Check(timeout == 15000, "spawn deadline changed"); models.Add(1, model); return Result(1, RequestStateV1.Requested); }
            public WorldRequestV1 SpawnVehicle(ulong model, WorldPositionV1 position, float heading, uint timeout)
            { VehicleSubmits++; Check(timeout == 15000, "spawn deadline changed"); models.Add(2, model); return Result(2, RequestStateV1.Requested); }
            public WorldRequestV1 Poll(ulong owner, ulong id) {
                Polls++; Check(owner == 77, "request owner changed");
                return Result(id, id == cancelledTicket && HoldCancelled ? RequestStateV1.Pending :
                    id == cancelledTicket && LateFailure ? RequestStateV1.Failed :
                    FailedStatus != NativeCallStatus.Ok ? RequestStateV1.Failed :
                    id == TimeoutTicket ? RequestStateV1.TimedOut : RequestStateV1.Ready);
            }
            public WorldRequestV1 Cancel(ulong owner, ulong id) {
                Cancels++; Check(owner == 77, "cancel owner changed");
                if (ThrowCancel) throw new Rage.Native.NativeCallException(NativeCallStatus.TimedOut, "injected cancel", true);
                cancelledTicket = id;
                if (CancelPending) return Result(id, RequestStateV1.Pending);
                return Result(id, CancelAcquires ? RequestStateV1.Ready : RequestStateV1.Cancelled);
            }
            private WorldRequestV1 Result(ulong id, RequestStateV1 state)
            {
                return new WorldRequestV1(id, 77, state, state == RequestStateV1.TimedOut ? NativeCallStatus.TimedOut :
                    state == RequestStateV1.Cancelled ? NativeCallStatus.Cancelled : state == RequestStateV1.Failed ?
                        (FailedStatus == NativeCallStatus.Ok ? NativeCallStatus.Fault : FailedStatus) : NativeCallStatus.Ok,
                    models[id], state == RequestStateV1.Ready ? 77UL : 0, state == RequestStateV1.Ready ? id : 0,
                    state == RequestStateV1.Ready || (state == RequestStateV1.Cancelled && !CancelWithoutStart));
            }
            public NativeCallStatus DeleteEntity(ulong generation, ulong issuance, uint timeout)
            {
                Check(generation == 77 && models.ContainsKey(issuance), "delete changed owner or entity");
                Deletes.Add(issuance); DeleteTimeouts.Add(timeout);
                if (issuance == 2 && ThrowVehicleDelete) throw new InvalidOperationException("injected delete failure");
                if (AlwaysPending) return NativeCallStatus.NotReady;
                return issuance == 2 && VehicleDeletes.Count != 0 ? VehicleDeletes.Dequeue() : NativeCallStatus.Ok;
            }
            public EntityStateV1 GetEntityState(ulong generation, ulong issuance)
            {
                if (FailSpawnReadback && issuance != 99) return new EntityStateV1 {
                    Snapshot = new EntitySnapshotV1(generation, issuance, NativeCallStatus.Unsupported) };
                return new EntityStateV1 {
                    Snapshot = new EntitySnapshotV1(generation, issuance, NativeCallStatus.Ok,
                        issuance == 2 ? EntityKindV1.Vehicle : EntityKindV1.Ped,
                        issuance == 99 ? 123UL : models[issuance], new WorldPositionV1(10, 20, 30), 0),
                    Fields = EntityFieldsV1.Exists | EntityFieldsV1.FullHandle,
                    Exists = true, HandleLow = 0x100000000UL + issuance, HandleHigh = 0x200000000UL + issuance
                };
            }
            public EntityQueryV1 GetEntities(EntityKindV1 kind) { return new EntityQueryV1(NativeCallStatus.Unsupported, new EntitySnapshotV1[0]); }
            public EntityQueryV1 GetPlayerEntities()
            {
                return new EntityQueryV1(NativeCallStatus.Ok, NoPlayer ? new EntitySnapshotV1[0] : new[] {
                    new EntitySnapshotV1(77, 99, NativeCallStatus.Ok, EntityKindV1.Ped, 123, new WorldPositionV1(10, 20, 30), 0) });
            }
            public NativeCallStatus MutateEntity(EntityMutationV1 mutation) { throw new InvalidOperationException("unexpected mutation or seating"); }
        }
    }
}
