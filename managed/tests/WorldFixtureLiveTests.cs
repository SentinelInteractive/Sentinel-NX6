// Built-assembly fixture: run through managed\run-hardening-tests.ps1.
//
// Proves the WorldFixture live-mode Unsupported path offline, against a
// fake world, with no Sentinel host, no title and no GPU:
//   * SENTINEL_WORLD_FIXTURE_LIVE=1 is set by this test (scoped: the
//     prior value is restored in a finally block) before OnLoad, so the
//     plugin's live branch is the code under test, not the synthetic
//     scenario branch;
//   * OnLoad performs no enumeration and no mutation;
//   * the first OnTick enumerates Ped/Vehicle/Object exactly once each
//     (3 GetEntities calls, in that order) through IEntityWorldServiceV1,
//     and the fake answers every kind with an empty Unsupported (-6)
//     query;
//   * every kind is logged count=unavailable with status -6/Unsupported
//     (never an Ok zero count), one snapshot-unavailable line per kind,
//     the object SetPosition is logged skipped=no_issued_object with
//     mutation_attempted=False and restore=not_started, and the tick
//     ends terminal with reason=unsupported_no_issued_object;
//   * MutateEntity, GetEntityState, GetPlayerEntities and every
//     IWorldServiceV1 operation (RequestModel/GetModelReadiness/Spawn/
//     Poll/Cancel) stay at zero calls;
//   * a second OnTick is a terminal no-op: no new enumeration, no
//     mutation, no new live log lines at all.
using System;
using System.Collections.Generic;
using Sentinel.Managed.Contract;
using Sentinel.Managed.WorldFixture;

namespace Sentinel.Managed.Tests
{
    internal static class WorldFixtureLiveTests
    {
        private static int _assertions;

        public static int Main()
        {
            string previousLive = Environment.GetEnvironmentVariable(
                WorldFixturePlugin.LiveModeEnvVar);
            const string viseEnvVar = "SENTINEL_WORLD_ENTITY_NATIVES";
            string previousVise = Environment.GetEnvironmentVariable(viseEnvVar);
            try
            {
                Environment.SetEnvironmentVariable(
                    WorldFixturePlugin.LiveModeEnvVar, "1");
                Assert(Environment.GetEnvironmentVariable(
                    WorldFixturePlugin.LiveModeEnvVar) == "1",
                    "live env var was not set before OnLoad");
                try
                {
                    Environment.SetEnvironmentVariable(viseEnvVar, "0");
                    LiveUnsupportedIsTerminalAndNeverMutates();
                    Environment.SetEnvironmentVariable(viseEnvVar, "1");
                    ViseUnavailableIsTerminalOnFirstTick();
                    VisePollsOnlyPendingOperationsAndLogsVerifiedRestore();
                    ViseReportsEmptyQueriesAndStopsOnHeadingFailure();
                    VisePendingHeadingCanBeRefused();
                    ViseDeadlineStopsPendingHeadingPolls();
                    VisePendingCaptureReservesTerminalLogSpace();
                    ViseRefusedBudgetEndsPendingCapture();
                }
                finally
                {
                    Environment.SetEnvironmentVariable(viseEnvVar, previousVise);
                    Environment.SetEnvironmentVariable(
                        WorldFixturePlugin.LiveModeEnvVar, previousLive);
                }
                Assert(Environment.GetEnvironmentVariable(
                    WorldFixturePlugin.LiveModeEnvVar) == previousLive,
                    "live env var was not restored to its prior value");
                System.Console.WriteLine(
                    "PASS world fixture legacy live and VISE ({0} assertions)",
                    _assertions);
                return 0;
            }
            catch (Exception ex)
            {
                System.Console.Error.WriteLine(
                    "FAIL world fixture live: " + ex);
                return 1;
            }
        }

        private static void ViseRefusedBudgetEndsPendingCapture()
        {
            long now = 0;
            FakeLog log = new FakeLog();
            FakeViseWorld world = new FakeViseWorld { PendingPedQueries = 1, RefuseBudget = true };
            WorldFixturePlugin plugin = new WorldFixturePlugin(() => now);
            plugin.OnLoad(new PluginContextV1(log, new FakeGame(), world));
            plugin.OnTick(new TickV1(1, 0.016, 0));
            now = 1000;
            plugin.OnTick(new TickV1(2, 1, 0));
            Assert(Contains(log, "missing=pending_capture") && Contains(log, "missing=snapshot_refused_budget"),
                "pending capture must explain its terminal budget refusal");
            Assert(Contains(log, "reason=snapshot_refused_budget") && world.HeadingCalls == 0,
                "a refused page must not start a heading request");
            plugin.OnUnload();
        }

        private static void ViseUnavailableIsTerminalOnFirstTick()
        {
            FakeLog log = new FakeLog();
            FakeUnsupportedWorld world = new FakeUnsupportedWorld();
            WorldFixturePlugin plugin = new WorldFixturePlugin();
            plugin.OnLoad(new PluginContextV1(log, new FakeGame(), world));

            plugin.OnTick(new TickV1(1, 0.016, 0));
            Assert(world.GetEntitiesCalls == 3,
                "VISE must check capture readiness for each kind on its first tick");
            Assert(CountContaining(log, "count=unavailable unavailable=True") == 3,
                "VISE must log unavailable snapshots without inventing a zero count");
            Assert(CountContaining(log, "world-fixture live terminal ") == 1,
                "VISE must finish when every kind is unavailable");

            plugin.OnTick(new TickV1(2, 0.016, 0));
            Assert(world.GetEntitiesCalls == 3 && world.MutateEntityCalls == 0,
                "VISE must not retry unavailable kinds or issue a V1 mutation");
            plugin.OnUnload();
        }

        private static void VisePollsOnlyPendingOperationsAndLogsVerifiedRestore()
        {
            long now = 50;
            FakeLog log = new FakeLog();
            FakeViseWorld world = new FakeViseWorld(-18, -18, 0);
            world.PendingPedQueries = 1;
            world.PendingPedSnapshots = 1;
            WorldFixturePlugin plugin = new WorldFixturePlugin(() => now);
            plugin.OnLoad(new PluginContextV1(log, new FakeGame(), world));
            Assert(world.GetEntitiesCalls == 0 && world.HeadingCalls == 0, "world call during OnLoad");

            plugin.OnTick(new TickV1(1, 0.016, 0));
            Assert(world.GetEntitiesCalls == 3 && world.GetEntityStateCalls == 1 && world.HeadingCalls == 0,
                "first tick must query all kinds and snapshot ready rows");
            Assert(Contains(log, "kind=Ped status=-18 status_name=NotReady count=unavailable missing=pending_capture"),
                "ped capture readiness must stay distinct from unavailable and empty");
            Assert(Contains(log, "kind=Object status=-6 status_name=Unsupported count=unavailable missing=vise_kind_unavailable"),
                "object unavailability must stay distinct from an empty query");

            now = 1049;
            plugin.OnTick(new TickV1(2, 1, 0));
            Assert(world.GetEntitiesCalls == 3, "capture poll was issued before one second elapsed");
            now = 1050;
            plugin.OnTick(new TickV1(3, 1, 0));
            Assert(world.GetEntitiesCalls == 4 && world.GetEntitiesKinds[3] == EntityKindV1.Ped
                && world.GetEntityStateCalls == 2 && world.HeadingCalls == 0,
                "only the pending query may repeat and its pending snapshot must be polled");

            now = 2050;
            plugin.OnTick(new TickV1(4, 1, 0));
            Assert(world.GetEntitiesCalls == 4 && world.GetEntityStateCalls == 3 && world.HeadingCalls == 1,
                "the pending snapshot must keep its issued reference and enable one heading transaction");
            Assert(Contains(log, "call=1 poll=False status=-18 status_name=NotReady"), "heading start pending log missing");
            Assert(!Contains(log, "restore=verified"), "pending heading transaction was reported restored");

            now = 3049;
            plugin.OnTick(new TickV1(5, 1, 0));
            Assert(world.HeadingCalls == 1, "heading polled before one second elapsed");
            now = 3050;
            plugin.OnTick(new TickV1(6, 1, 0));
            Assert(world.HeadingCalls == 2 && Contains(log, "call=2 poll=True status=-18 status_name=NotReady"),
                "identical heading status poll did not stay pending");
            now = 4050;
            plugin.OnTick(new TickV1(7, 1, 0));
            Assert(world.HeadingCalls == 3 && world.GetEntitiesCalls == 4 && world.GetEntityStateCalls == 3
                && world.MutateEntityCalls == 0 && world.OtherWorldCalls == 0 && world.GetPlayerEntitiesCalls == 0,
                "heading polls must leave completed queries and unrelated operations alone");
            Assert(Contains(log, "call=3 poll=True status=0 status_name=Ok generation=21 issuance=31 mutation=verified restore=verified"),
                "successful heading result must report verification of both steps");
            Assert(Contains(log, "reason=vise_heading_restored last=ped_count=1 vehicle_count=1 object_count=unavailable"),
                "terminal log must retain the last count for each kind");
            Assert(CountContaining(log, "world-fixture live snapshot kind=Ped ") == 1
                && CountContaining(log, "world-fixture live snapshot kind=Vehicle ") == 1
                && CountContaining(log, "model=0x00000000F1234567") == 2
                && CountContaining(log, "heading=45.5 health=80 max_health=unavailable speed=3.25 rotation=(10, 20, 30)") == 2,
                "first snapshots must include model, health, speed and three-axis rotation");

            now = 5050;
            plugin.OnTick(new TickV1(8, 1, 0));
            plugin.OnUnload();
            Assert(world.HeadingCalls == 3 && CountContaining(log, "world-fixture live terminal ") == 1,
                "terminal VISE fixture must not retry or declare another result");
        }

        private static void ViseReportsEmptyQueriesAndStopsOnHeadingFailure()
        {
            foreach (int status in new[] { -5, -6 })
            {
                long now = 0;
                FakeLog log = new FakeLog();
                FakeViseWorld world = new FakeViseWorld(status) { EmptyVehicleQuery = true };
                WorldFixturePlugin plugin = new WorldFixturePlugin(() => now);
                plugin.OnLoad(new PluginContextV1(log, new FakeGame(), world));

                plugin.OnTick(new TickV1(1, 0.016, 0));
                Assert(Contains(log, "kind=Vehicle status=0 status_name=Ok count=0 missing=empty_ok")
                    && !Contains(log, "world-fixture live snapshot kind=Vehicle "),
                    "genuinely empty vehicle query must stay empty without a fabricated snapshot");
                Assert(Contains(log, status == -5 ? "mutation=unverified restore=unverified"
                    : "mutation=refused restore=not_started"), "terminal heading failure or refusal was mislabeled");
                Assert(!Contains(log, "restore=verified") && CountContaining(log, "world-fixture live terminal ") == 1,
                    "heading failure or refusal must not claim a restore");

                now = 1000;
                plugin.OnTick(new TickV1(2, 1, 0));
                plugin.OnUnload();
                Assert(world.HeadingCalls == 1 && world.MutateEntityCalls == 0 && world.GetEntitiesCalls == 3,
                    "heading failure or refusal must not be retried");
            }
        }

        private static void ViseDeadlineStopsPendingHeadingPolls()
        {
            long now = 10;
            FakeLog log = new FakeLog();
            FakeViseWorld world = new FakeViseWorld(-18);
            WorldFixturePlugin plugin = new WorldFixturePlugin(() => now);
            plugin.OnLoad(new PluginContextV1(log, new FakeGame(), world));

            plugin.OnTick(new TickV1(1, 0.016, 0));
            Assert(world.HeadingCalls == 1 && Contains(log, "mutation=pending restore=pending"), "heading never became pending");
            now = 240010;
            plugin.OnTick(new TickV1(2, 1, 0));
            plugin.OnUnload();
            Assert(world.HeadingCalls == 1 && Contains(log, "reason=vise_budget_expired")
                && Contains(log, "status=-10 status_name=TimedOut reason=budget_expired calls=1 mutation=unverified restore=unverified"),
                "polls must stop at the deadline and leave restoration unverified");
        }

        private static void VisePendingCaptureReservesTerminalLogSpace()
        {
            long now = 0;
            FakeLog log = new FakeLog();
            FakeViseWorld world = new FakeViseWorld();
            world.PendingPedQueries = 240;
            WorldFixturePlugin plugin = new WorldFixturePlugin(() => now);
            plugin.OnLoad(new PluginContextV1(log, new FakeGame(), world));
            for (int i = 0; i <= 240; i++, now += 1000)
                plugin.OnTick(new TickV1((ulong)i + 1, 1, 0));
            Assert(world.GetEntitiesCalls == 242, "log suppression changed readiness polling");
            Assert(CountContaining(log, "missing=pending_capture") <= 30,
                "three pending kinds must leave room in the 256-line host log");
            Assert(Contains(log, "reason=vise_budget_expired"), "missing deadline evidence");
            plugin.OnUnload();
        }

        private static void VisePendingHeadingCanBeRefused()
        {
            long now = 0;
            FakeLog log = new FakeLog();
            FakeViseWorld world = new FakeViseWorld(-18, -6);
            WorldFixturePlugin plugin = new WorldFixturePlugin(() => now);
            plugin.OnLoad(new PluginContextV1(log, new FakeGame(), world));

            plugin.OnTick(new TickV1(1, 0.016, 0));
            now = 1000;
            plugin.OnTick(new TickV1(2, 1, 0));
            now = 2000;
            plugin.OnTick(new TickV1(3, 1, 0));
            plugin.OnUnload();
            Assert(world.HeadingCalls == 2 && Contains(log, "call=2 poll=True status=-6 status_name=Unsupported")
                && Contains(log, "mutation=refused restore=not_started")
                && Contains(log, "reason=vise_heading_refused"), "a refused status poll must finish the transaction log");
        }

        private static void LiveUnsupportedIsTerminalAndNeverMutates()
        {
            // Identity: the real prebuilt fixture entry point and its
            // live-mode constants (guards against testing a stale or
            // differently-named assembly).
            Assert(typeof(WorldFixturePlugin).Assembly.GetName().Name
                == "Sentinel.Managed.WorldFixture",
                "entry type did not come from Sentinel.Managed.WorldFixture");
            Assert(WorldFixturePlugin.LiveModeEnvVar
                == "SENTINEL_WORLD_FIXTURE_LIVE", "live env var name changed");
            Assert(WorldFixturePlugin.LiveBudgetMilliseconds == 240000,
                "live budget changed");
            Assert(typeof(IManagedProgramV1).IsAssignableFrom(
                typeof(WorldFixturePlugin)),
                "entry type is not IManagedProgramV1");

            FakeLog log = new FakeLog();
            FakeUnsupportedWorld world = new FakeUnsupportedWorld();

            WorldFixturePlugin plugin = new WorldFixturePlugin();
            IManagedProgramV1 host = plugin;
            host.OnLoad(new PluginContextV1(log, new FakeGame(), world));

            // OnLoad only observes the context: no query, no mutation.
            Assert(world.GetEntitiesCalls == 0,
                "GetEntities was called during OnLoad");
            Assert(world.MutateEntityCalls == 0,
                "MutateEntity was called during OnLoad");
            Assert(world.OtherWorldCalls == 0,
                "an IWorldServiceV1 operation was called during OnLoad");
            Assert(Contains(log,
                "world-fixture load contract=1 world_service_null=False"),
                "load log line missing or wrong");
            Assert(Contains(log,
                "world-fixture companions entity_world=True snapshot=False lifecycle=False colors=False"),
                "companion log line missing or wrong");
            Assert(Contains(log,
                "world-fixture mode live=True env=SENTINEL_WORLD_FIXTURE_LIVE budget_ms=240000 retry_ms=1000 offset_z="),
                "live-mode log line missing or wrong");

            StepResultV1 first = host.OnTick(new TickV1(1, 0.016, 0));
            Assert(first.Size == 16 && first.Status == 0
                && first.TickCount == 1,
                "first live tick did not return status 0 / tick count 1");

            // Exactly one enumeration per kind, in Ped/Vehicle/Object
            // order, and nothing else on the fake world.
            Assert(world.GetEntitiesCalls == 3,
                "expected exactly 3 GetEntities calls on the first tick, got "
                + world.GetEntitiesCalls);
            Assert(world.GetEntitiesKinds.Count == 3
                && world.GetEntitiesKinds[0] == EntityKindV1.Ped
                && world.GetEntitiesKinds[1] == EntityKindV1.Vehicle
                && world.GetEntitiesKinds[2] == EntityKindV1.Object,
                "GetEntities kinds were not exactly Ped, Vehicle, Object in order");
            Assert(world.MutateEntityCalls == 0,
                "MutateEntity was called on the Unsupported path");
            Assert(world.GetEntityStateCalls == 0,
                "GetEntityState was called on the Unsupported path");
            Assert(world.GetPlayerEntitiesCalls == 0,
                "GetPlayerEntities was called on the Unsupported path");
            Assert(world.OtherWorldCalls == 0,
                "an IWorldServiceV1 operation was called on the live Unsupported path");

            // Per-kind enumeration is unavailable with Unsupported, never
            // an Ok zero count.
            Assert(CountContaining(log, "world-fixture live enum") == 3,
                "expected exactly 3 live enum log lines");
            string[] tags = new string[] { "Ped", "Vehicle", "Object" };
            for (int i = 0; i < tags.Length; i++)
            {
                Assert(CountContaining(log,
                    "kind=" + tags[i]
                    + " status=-6 status_name=Unsupported count=unavailable missing=status_not_ok") == 1,
                    tags[i] + " enum log line missing, duplicated, or not unavailable/Unsupported");
                Assert(CountContaining(log,
                    "world-fixture live snapshot kind=" + tags[i]
                    + " status=-6 status_name=Unsupported count=unavailable unavailable=True missing=status_not_ok") == 1,
                    tags[i] + " snapshot-unavailable log line missing or duplicated");
            }
            Assert(Contains(log,
                "world-fixture live attempt tick=1 attempt=1"),
                "live attempt log line missing");
            Assert(Contains(log,
                "Ped:-6/Unsupported/count=unavailable/missing=status_not_ok "
                + "Vehicle:-6/Unsupported/count=unavailable/missing=status_not_ok "
                + "Object:-6/Unsupported/count=unavailable/missing=status_not_ok"),
                "live attempt summary does not show every kind unavailable/Unsupported");

            // No issued object: the mutation is skipped, the restore is
            // not started, and no success/restore claim is fabricated.
            Assert(CountContaining(log,
                "world-fixture live set_position_object skipped=no_issued_object status=-6 status_name=Unsupported mutation_attempted=False restore=not_started restore_attempted=False counts=unavailable snapshots=unavailable") == 1,
                "skipped-mutation log line missing or duplicated");
            Assert(!Contains(log, "set_position_object_result"),
                "a set-position result was logged without a mutation");
            Assert(!Contains(log, "object_set_restored"),
                "Unsupported path fabricated a restored claim");
            Assert(!Contains(log, "restoration_unverified"),
                "Unsupported path logged a restore outcome that never started");
            Assert(CountContaining(log, "world-fixture live terminal") == 1,
                "terminal log line was not emitted exactly once");
            Assert(Contains(log,
                "world-fixture live terminal ticks=1 attempts=1")
                && Contains(log, "reason=unsupported_no_issued_object")
                && Contains(log, "object_set=skipped_no_issued_object restore=not_started"),
                "terminal log line missing or wrong");

            // Second tick: terminal no-op. No re-query, no mutation, and
            // not even a new log line (heartbeat is throttled to every
            // 120 delivered ticks).
            int messagesBeforeSecondTick;
            lock (log.Messages) { messagesBeforeSecondTick = log.Messages.Count; }

            StepResultV1 second = host.OnTick(new TickV1(2, 0.016, 0));
            Assert(second.Size == 16 && second.Status == 0
                && second.TickCount == 2,
                "second live tick did not return status 0 / tick count 2");
            Assert(world.GetEntitiesCalls == 3,
                "second tick enumerated again after the terminal outcome");
            Assert(world.MutateEntityCalls == 0,
                "second tick mutated after the terminal outcome");
            Assert(world.GetEntityStateCalls == 0
                && world.GetPlayerEntitiesCalls == 0
                && world.OtherWorldCalls == 0,
                "second tick called another world operation after terminal");
            Assert(CountContaining(log, "world-fixture live enum") == 3,
                "second tick logged a new enumeration");
            Assert(CountContaining(log, "world-fixture live terminal") == 1,
                "terminal log line was emitted again on the second tick");
            int messagesAfterSecondTick;
            lock (log.Messages) { messagesAfterSecondTick = log.Messages.Count; }
            Assert(messagesAfterSecondTick == messagesBeforeSecondTick,
                "second tick logged new lines after the terminal outcome");

            host.OnUnload();
            Assert(world.GetEntitiesCalls == 3 && world.MutateEntityCalls == 0,
                "OnUnload queried or mutated the world");
            Assert(Contains(log,
                "world-fixture live unload terminal=True reason=unsupported_no_issued_object attempts=1"),
                "live unload log line missing or wrong");
        }

        // ------------------------------------------------------------------
        // Helpers and fakes.
        // ------------------------------------------------------------------

        private static bool Contains(FakeLog log, string substring)
        {
            lock (log.Messages)
            {
                for (int index = 0; index < log.Messages.Count; index++)
                {
                    if (log.Messages[index] != null
                        && log.Messages[index].IndexOf(
                            substring, StringComparison.Ordinal) >= 0)
                    {
                        return true;
                    }
                }
            }
            return false;
        }

        private static int CountContaining(FakeLog log, string substring)
        {
            int count = 0;
            lock (log.Messages)
            {
                for (int index = 0; index < log.Messages.Count; index++)
                {
                    if (log.Messages[index] != null
                        && log.Messages[index].IndexOf(
                            substring, StringComparison.Ordinal) >= 0)
                    {
                        count++;
                    }
                }
            }
            return count;
        }

        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new InvalidOperationException(message);
        }

        private sealed class FakeLog : MarshalByRefObject, ILogSinkV1
        {
            internal readonly List<string> Messages = new List<string>();

            public void Write(string message)
            {
                lock (Messages) { Messages.Add(message); }
            }

            public override object InitializeLifetimeService()
            {
                return null;
            }
        }

        private sealed class FakeGame : MarshalByRefObject, INativeReadOnlyV1
        {
            public ulong Time { get { return 0UL; } }
            public ulong FrameCount { get { return 0UL; } }
            public double FrameTime { get { return 0.0; } }

            public override object InitializeLifetimeService()
            {
                return null;
            }
        }

        // Fake world: every enumeration answers an empty Unsupported
        // query (the current live_host outcome: no semantically proven
        // reader/writer). Every other entry point only counts the call
        // and returns Unsupported, so any unexpected contact is visible
        // in the counters asserted above.
        private class FakeUnsupportedWorld : MarshalByRefObject,
            IWorldServiceV1, IEntityWorldServiceV1
        {
            internal int GetEntitiesCalls;
            internal readonly List<EntityKindV1> GetEntitiesKinds =
                new List<EntityKindV1>();
            internal int GetEntityStateCalls;
            internal int GetPlayerEntitiesCalls;
            internal int MutateEntityCalls;
            internal int OtherWorldCalls;

            public EntityQueryV1 GetEntities(EntityKindV1 kind)
            {
                GetEntitiesCalls++;
                GetEntitiesKinds.Add(kind);
                return Query(kind);
            }

            protected virtual EntityQueryV1 Query(EntityKindV1 kind)
            {
                return new EntityQueryV1(
                    NativeCallStatus.Unsupported, new EntitySnapshotV1[0]);
            }

            public EntityStateV1 GetEntityState(
                ulong entityGeneration, ulong entityIssuance)
            {
                GetEntityStateCalls++;
                return ReadState(entityGeneration, entityIssuance);
            }

            protected virtual EntityStateV1 ReadState(ulong entityGeneration, ulong entityIssuance)
            {
                EntityStateV1 state = new EntityStateV1();
                state.Snapshot = new EntitySnapshotV1(
                    entityGeneration, entityIssuance,
                    NativeCallStatus.Unsupported);
                return state;
            }

            public EntityQueryV1 GetPlayerEntities()
            {
                GetPlayerEntitiesCalls++;
                return new EntityQueryV1(
                    NativeCallStatus.Unsupported, new EntitySnapshotV1[0]);
            }

            public NativeCallStatus MutateEntity(EntityMutationV1 mutation)
            {
                MutateEntityCalls++;
                return NativeCallStatus.Unsupported;
            }

            public WorldRequestV1 RequestModel(
                ulong modelKey, uint timeoutMilliseconds)
            {
                OtherWorldCalls++;
                return UnsupportedRequest(modelKey);
            }

            public ModelReadinessV1 GetModelReadiness(ulong modelKey)
            {
                OtherWorldCalls++;
                return new ModelReadinessV1(
                    modelKey, false, NativeCallStatus.Unsupported);
            }

            public WorldRequestV1 SpawnPed(ulong modelKey,
                WorldPositionV1 position, float headingDegrees,
                uint timeoutMilliseconds)
            {
                OtherWorldCalls++;
                return UnsupportedRequest(modelKey);
            }

            public WorldRequestV1 SpawnVehicle(ulong modelKey,
                WorldPositionV1 position, float headingDegrees,
                uint timeoutMilliseconds)
            {
                OtherWorldCalls++;
                return UnsupportedRequest(modelKey);
            }

            public WorldRequestV1 Poll(ulong ownerGeneration, ulong requestId)
            {
                OtherWorldCalls++;
                return UnsupportedRequest(0);
            }

            public WorldRequestV1 Cancel(
                ulong ownerGeneration, ulong requestId)
            {
                OtherWorldCalls++;
                return UnsupportedRequest(0);
            }

            private static WorldRequestV1 UnsupportedRequest(ulong modelKey)
            {
                return new WorldRequestV1(0, 0, RequestStateV1.Failed,
                    NativeCallStatus.Unsupported, modelKey, 0, 0);
            }

            public override object InitializeLifetimeService()
            {
                return null;
            }
        }

        private sealed class FakeViseWorld : FakeUnsupportedWorld, IViseWorldServiceV1
        {
            private readonly Queue<int> _headingStatuses;
            internal int PendingPedQueries;
            internal bool RefuseBudget;
            internal int PendingPedSnapshots;
            internal bool EmptyVehicleQuery;
            internal int HeadingCalls;

            internal FakeViseWorld(params int[] statuses) { _headingStatuses = new Queue<int>(statuses); }

            public bool IsViseMode { get { return true; } }

            public NativeCallStatus VerifyPlayerPedHeading(ulong generation, ulong issuance)
            {
                HeadingCalls++;
                Assert(generation == 21UL && issuance == 31UL, "heading request used a different ped reference");
                Assert(_headingStatuses.Count > 0, "heading request continued past its planned status");
                return (NativeCallStatus)_headingStatuses.Dequeue();
            }

            protected override EntityQueryV1 Query(EntityKindV1 kind)
            {
                if (kind == EntityKindV1.Ped && PendingPedQueries > 0)
                {
                    PendingPedQueries--;
                    return new EntityQueryV1(NativeCallStatus.NotReady, new EntitySnapshotV1[0]);
                }
                if (RefuseBudget)
                    return new EntityQueryV1(NativeCallStatus.LimitExceeded, new EntitySnapshotV1[0]);
                if (kind == EntityKindV1.Object) return base.Query(kind);
                if (kind == EntityKindV1.Vehicle && EmptyVehicleQuery)
                    return new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[0]);
                return new EntityQueryV1(NativeCallStatus.Ok, new[] { Snapshot(kind) });
            }

            protected override EntityStateV1 ReadState(ulong generation, ulong issuance)
            {
                Assert(generation == 21UL && (issuance == 31UL || issuance == 32UL), "snapshot used an unissued identity");
                if (issuance == 31UL && PendingPedSnapshots > 0)
                {
                    PendingPedSnapshots--;
                    return new EntityStateV1
                    {
                        Snapshot = new EntitySnapshotV1(generation, issuance, NativeCallStatus.NotReady)
                    };
                }
                return new EntityStateV1
                {
                    Snapshot = Snapshot(issuance == 31UL ? EntityKindV1.Ped : EntityKindV1.Vehicle),
                    Fields = EntityFieldsV1.Health | EntityFieldsV1.Speed | EntityFieldsV1.Rotation | EntityFieldsV1.Exists,
                    Health = 80,
                    Speed = 3.25f,
                    RotationDegrees = new WorldPositionV1(10f, 20f, 30f),
                    Exists = true
                };
            }

            private static EntitySnapshotV1 Snapshot(EntityKindV1 kind)
            {
                return new EntitySnapshotV1(21UL, 30UL + (ulong)kind, NativeCallStatus.Ok, kind,
                    0xF1234567UL, new WorldPositionV1(1.5f, -2.5f, 3.25f), 45.5f);
            }
        }
    }
}
