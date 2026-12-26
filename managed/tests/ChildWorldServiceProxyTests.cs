// Compilation: this file + Sentinel.Managed.Bootstrap\*.cs sources, Contract DLL (x64 exe, C#5).
// Focused regressions for ChildWorldServiceProxy's optional companions
// (IEntitySnapshotServiceV1 + IEntityWorldServiceV1): verbatim forwarding of
// all five operations, precise Unsupported when the underlying service lacks
// the companion (or is null), BadState without service contact once the
// owner admission is closed, Fault on a throwing service, BadState on null /
// wrong-version / unknown-status / null-Entities results, and the world-call
// counter returning to zero after success, fault, and malformed results.
// The owner is a real ChildLoader that is never Initialize()d: TryBeginWorld
// admits calls until TryCleanup closes admission, so no plugin is launched.
// ChildWorldServiceProxy and ChildLoader are internal to the Bootstrap
// sources compiled into this exe, so the child proxy under test is the real
// production code; the fake services are MarshalByRefObject companions in
// the same domain.
using System;
using System.Collections.Generic;
using System.Reflection;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    public static class ChildWorldServiceProxyTests
    {
        private const ulong Generation = 987654321UL;
        private const ulong Issuance = 13579UL;
        private const ulong ModelKey = 0x5EED5EEDUL;
        private const int WaitMs = 5000;

        private static int _assertions;

        private static readonly FieldInfo ActiveWorldCallsField =
            typeof(ChildLoader).GetField("_activeWorldCalls",
                BindingFlags.NonPublic | BindingFlags.Instance);

        public static int Main()
        {
            List<KeyValuePair<string, Action>> tests = new List<KeyValuePair<string, Action>>();
            tests.Add(T("ForwardsAllOptionalOperationsOnce", ForwardsAllOptionalOperationsOnce));
            tests.Add(T("LiveDiscoveryWrapsServiceInChildAdmission", LiveDiscoveryWrapsServiceInChildAdmission));
            tests.Add(T("AbsentCompanionAndNullServiceUnsupported", AbsentCompanionAndNullServiceUnsupported));
            tests.Add(T("ClosedAdmissionBadStateWithoutServiceContact", ClosedAdmissionBadStateWithoutServiceContact));
            tests.Add(T("ThrownServiceFaultsAndReleasesWorldCall", ThrownServiceFaultsAndReleasesWorldCall));
            tests.Add(T("MalformedResultsBecomeBadState", MalformedResultsBecomeBadState));
            tests.Add(T("PendingActiveCallRetainsClosedUntilReleased", PendingActiveCallRetainsClosedUntilReleased));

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
            Console.WriteLine("ChildWorldServiceProxyTests tests=" + tests.Count
                + " passed=" + (tests.Count - failures) + " failed=" + failures
                + " assertions=" + _assertions);
            return failures == 0 ? 0 : 1;
        }

        private static KeyValuePair<string, Action> T(string name, Action test)
        {
            return new KeyValuePair<string, Action>(name, test);
        }

        private static void LiveDiscoveryWrapsServiceInChildAdmission()
        {
            ChildLoader loader = new ChildLoader();
            FakeWorldService live = ConfigureValidFake();
            FakeLiveProvider provider = new FakeLiveProvider();
            ILiveWorldProviderV1 proxy = new ChildWorldServiceProxy(loader, provider);
            IWorldServiceV1 selected;
            Assert(proxy.GetLiveWorld(out selected) == NativeCallStatus.NotReady && selected == null,
                "a pending provider exposed a live service");
            provider.Live = new PlainWorldService();
            Assert(proxy.GetLiveWorld(out selected) == NativeCallStatus.BadState && selected == null,
                "the child wrapper hid the lack of live readback and lifecycle");
            provider.Live = live;
            Assert(proxy.GetLiveWorld(out selected) == NativeCallStatus.Ok && selected != null
                && !object.ReferenceEquals(live, selected), "live discovery escaped child admission");
            IWorldServiceV1 repeated;
            Assert(proxy.GetLiveWorld(out repeated) == NativeCallStatus.Ok
                && object.ReferenceEquals(selected, repeated), "live discovery changed the child service identity");
            IEntityWorldServiceV1 observations = (IEntityWorldServiceV1)selected;
            Assert(observations.GetEntityState(Generation, Issuance).Snapshot.Status == NativeCallStatus.Ok
                && live.StateCalls == 1, "the admitted live read did not reach the selected service");
            Assert(((IEntityLifecycleServiceV1)selected).DeleteEntity(Generation, Issuance, 500)
                == NativeCallStatus.Ok && live.DeleteCalls == 1, "live deletion missed its service");
            AssertActiveWorldCalls(loader, 0);

            ulong attempts;
            string error;
            Assert(loader.TryCleanup(0, out attempts, out error) == Status.Ok, "cleanup failed: " + error);
            int discoveries = provider.Discoveries;
            Assert(proxy.GetLiveWorld(out repeated) == NativeCallStatus.BadState && repeated == null
                && provider.Discoveries == discoveries, "closed discovery reentered the host");
            Assert(observations.GetEntityState(Generation, Issuance).Snapshot.Status == NativeCallStatus.BadState
                && live.StateCalls == 1, "cached live service bypassed child shutdown");
            Assert(((IEntityLifecycleServiceV1)selected).DeleteEntity(Generation, Issuance, 500)
                == NativeCallStatus.BadState && live.DeleteCalls == 1, "live deletion bypassed child shutdown");
            AssertActiveWorldCalls(loader, 0);
        }

        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new InvalidOperationException(message);
        }

        // ----------------------------------------------------------------
        // 1. Happy path: each optional operation reaches the companion
        //    exactly once with the caller's identity/input, and well-formed
        //    results (including status) come back verbatim.
        // ----------------------------------------------------------------

        private static void ForwardsAllOptionalOperationsOnce()
        {
            ChildLoader loader = new ChildLoader();
            FakeWorldService fake = ConfigureValidFake();
            ChildWorldServiceProxy proxy = new ChildWorldServiceProxy(loader, fake);

            EntitySnapshotV1 snapshot = proxy.GetEntitySnapshot(Generation, Issuance);
            Assert(fake.SnapshotCalls == 1, "snapshot calls=" + fake.SnapshotCalls);
            Assert(fake.LastSnapshotGeneration == Generation && fake.LastSnapshotIssuance == Issuance,
                "snapshot identity not preserved");
            Assert(snapshot.Status == NativeCallStatus.Ok
                && snapshot.EntityGeneration == Generation && snapshot.EntityIssuance == Issuance
                && snapshot.Size == EntitySnapshotV1.ByteSize && snapshot.Version == EntitySnapshotV1.RecordVersion
                && snapshot.Kind == EntityKindV1.Ped && snapshot.ModelKey == ModelKey
                && snapshot.Position.X == 11.5f && snapshot.Position.Y == -22.25f && snapshot.Position.Z == 33.75f
                && snapshot.HeadingDegrees == 270.5f,
                "snapshot result not preserved: status=" + snapshot.Status + " kind=" + snapshot.Kind
                + " model=" + snapshot.ModelKey + " pos=" + snapshot.Position.X + "," + snapshot.Position.Y
                + "," + snapshot.Position.Z + " heading=" + snapshot.HeadingDegrees);
            AssertActiveWorldCalls(loader, 0);

            EntityStateV1 state = proxy.GetEntityState(Generation, Issuance);
            Assert(fake.StateCalls == 1, "state calls=" + fake.StateCalls);
            Assert(fake.LastStateGeneration == Generation && fake.LastStateIssuance == Issuance,
                "state identity not preserved");
            Assert(object.ReferenceEquals(state, fake.StateResult), "valid state not forwarded verbatim");
            Assert(state.Version == 1 && state.Snapshot.Status == NativeCallStatus.Ok
                && state.Snapshot.EntityGeneration == Generation && state.Snapshot.EntityIssuance == Issuance
                && state.Fields == (EntityFieldsV1.Exists | EntityFieldsV1.Rotation)
                && state.RotationDegrees.X == 1f && state.RotationDegrees.Y == 2f && state.RotationDegrees.Z == 3f
                && state.Health == 77,
                "state payload not preserved: fields=" + state.Fields + " health=" + state.Health);
            AssertActiveWorldCalls(loader, 0);

            EntityQueryV1 entities = proxy.GetEntities(EntityKindV1.Ped);
            Assert(fake.EntitiesCalls == 1, "entities calls=" + fake.EntitiesCalls);
            Assert(fake.LastKind == EntityKindV1.Ped, "entities kind not preserved: " + fake.LastKind);
            Assert(object.ReferenceEquals(entities, fake.EntitiesResult), "valid query not forwarded verbatim");
            Assert(entities.Status == NativeCallStatus.Ok && entities.Entities.Length == 2
                && entities.Entities[0].EntityIssuance == Issuance
                && entities.Entities[1].EntityIssuance == Issuance + 1UL
                && entities.Entities[1].Kind == EntityKindV1.Vehicle,
                "entities payload not preserved: status=" + entities.Status
                + " count=" + (entities.Entities == null ? -1 : entities.Entities.Length));
            AssertActiveWorldCalls(loader, 0);

            EntityQueryV1 players = proxy.GetPlayerEntities();
            Assert(fake.PlayerEntitiesCalls == 1, "player entities calls=" + fake.PlayerEntitiesCalls);
            Assert(object.ReferenceEquals(players, fake.PlayerEntitiesResult),
                "valid player query not forwarded verbatim");
            Assert(players.Status == NativeCallStatus.Ok && players.Entities.Length == 1
                && players.Entities[0].EntityGeneration == Generation
                && players.Entities[0].EntityIssuance == Issuance
                && players.Entities[0].Kind == EntityKindV1.Ped,
                "player entities payload not preserved");
            AssertActiveWorldCalls(loader, 0);

            EntityMutationV1 mutation = new EntityMutationV1(Generation, Issuance,
                EntityMutationKindV1.SetHealth, new WorldPositionV1(), 55, 0, false);
            Assert(proxy.MutateEntity(mutation) == NativeCallStatus.Ok, "mutation status not preserved");
            Assert(fake.MutateCalls == 1, "mutation calls=" + fake.MutateCalls);
            Assert(fake.LastMutation.Version == 1
                && fake.LastMutation.EntityGeneration == Generation
                && fake.LastMutation.EntityIssuance == Issuance
                && fake.LastMutation.Kind == EntityMutationKindV1.SetHealth
                && fake.LastMutation.Integer == 55
                && fake.LastMutation.ModelKey == 0 && !fake.LastMutation.Boolean,
                "mutation input not preserved: kind=" + fake.LastMutation.Kind
                + " integer=" + fake.LastMutation.Integer);
            AssertActiveWorldCalls(loader, 0);
        }

        // ----------------------------------------------------------------
        // 2. No companion: a plain IWorldServiceV1 (and a null service)
        //    yields precise Unsupported with the requested identity echoed.
        // ----------------------------------------------------------------

        private static void AbsentCompanionAndNullServiceUnsupported()
        {
            ChildLoader loader = new ChildLoader();
            ChildWorldServiceProxy proxy = new ChildWorldServiceProxy(loader, new PlainWorldService());

            AssertErrorSnapshot(proxy.GetEntitySnapshot(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.Unsupported, "snapshot no companion");
            AssertErrorState(proxy.GetEntityState(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.Unsupported, "state no companion");
            AssertEmptyQuery(proxy.GetEntities(EntityKindV1.Vehicle),
                NativeCallStatus.Unsupported, "entities no companion");
            AssertEmptyQuery(proxy.GetPlayerEntities(),
                NativeCallStatus.Unsupported, "player entities no companion");
            Assert(proxy.MutateEntity(ValidMutation()) == NativeCallStatus.Unsupported,
                "mutation no companion not Unsupported");
            AssertActiveWorldCalls(loader, 0);

            ChildLoader nullLoader = new ChildLoader();
            ChildWorldServiceProxy nullProxy = new ChildWorldServiceProxy(nullLoader, null);
            AssertErrorSnapshot(nullProxy.GetEntitySnapshot(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.Unsupported, "snapshot null service");
            AssertErrorState(nullProxy.GetEntityState(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.Unsupported, "state null service");
            AssertEmptyQuery(nullProxy.GetEntities(EntityKindV1.Ped),
                NativeCallStatus.Unsupported, "entities null service");
            AssertEmptyQuery(nullProxy.GetPlayerEntities(),
                NativeCallStatus.Unsupported, "player entities null service");
            Assert(nullProxy.MutateEntity(ValidMutation()) == NativeCallStatus.Unsupported,
                "mutation null service not Unsupported");
            AssertActiveWorldCalls(nullLoader, 0);
        }

        // ----------------------------------------------------------------
        // 3. Closed admission: after cleanup the proxy refuses every
        //    operation as BadState and never contacts the service.
        // ----------------------------------------------------------------

        private static void ClosedAdmissionBadStateWithoutServiceContact()
        {
            ChildLoader loader = new ChildLoader();
            FakeWorldService fake = ConfigureValidFake();
            ChildWorldServiceProxy proxy = new ChildWorldServiceProxy(loader, fake);

            ulong attempts;
            string error;
            Assert(loader.TryCleanup(0, out attempts, out error) == Status.Ok,
                "idle loader cleanup: " + error);
            Assert(attempts == 1, "cleanup attempts=" + attempts);

            AssertErrorSnapshot(proxy.GetEntitySnapshot(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.BadState, "snapshot closed");
            AssertErrorState(proxy.GetEntityState(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.BadState, "state closed");
            AssertEmptyQuery(proxy.GetEntities(EntityKindV1.Ped),
                NativeCallStatus.BadState, "entities closed");
            AssertEmptyQuery(proxy.GetPlayerEntities(),
                NativeCallStatus.BadState, "player entities closed");
            Assert(proxy.MutateEntity(ValidMutation()) == NativeCallStatus.BadState,
                "mutation closed not BadState");

            Assert(fake.SnapshotCalls == 0 && fake.StateCalls == 0 && fake.EntitiesCalls == 0
                && fake.PlayerEntitiesCalls == 0 && fake.MutateCalls == 0,
                "closed proxy contacted service: snapshot=" + fake.SnapshotCalls
                + " state=" + fake.StateCalls + " entities=" + fake.EntitiesCalls
                + " players=" + fake.PlayerEntitiesCalls + " mutate=" + fake.MutateCalls);
            AssertActiveWorldCalls(loader, 0);
        }

        // ----------------------------------------------------------------
        // 4. Throwing companion: every operation surfaces Fault, the call
        //    still reached the service exactly once, and the world-call
        //    counter is released after each fault.
        // ----------------------------------------------------------------

        private static void ThrownServiceFaultsAndReleasesWorldCall()
        {
            ChildLoader loader = new ChildLoader();
            FakeWorldService fake = ConfigureValidFake();
            fake.Throw = true;
            ChildWorldServiceProxy proxy = new ChildWorldServiceProxy(loader, fake);

            AssertErrorSnapshot(proxy.GetEntitySnapshot(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.Fault, "snapshot fault");
            Assert(fake.SnapshotCalls == 1, "snapshot calls=" + fake.SnapshotCalls);
            AssertActiveWorldCalls(loader, 0);

            AssertErrorState(proxy.GetEntityState(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.Fault, "state fault");
            Assert(fake.StateCalls == 1, "state calls=" + fake.StateCalls);
            AssertActiveWorldCalls(loader, 0);

            AssertEmptyQuery(proxy.GetEntities(EntityKindV1.Ped),
                NativeCallStatus.Fault, "entities fault");
            Assert(fake.EntitiesCalls == 1, "entities calls=" + fake.EntitiesCalls);
            AssertActiveWorldCalls(loader, 0);

            AssertEmptyQuery(proxy.GetPlayerEntities(),
                NativeCallStatus.Fault, "player entities fault");
            Assert(fake.PlayerEntitiesCalls == 1, "player entities calls=" + fake.PlayerEntitiesCalls);
            AssertActiveWorldCalls(loader, 0);

            Assert(proxy.MutateEntity(ValidMutation()) == NativeCallStatus.Fault,
                "mutation fault not Fault");
            Assert(fake.MutateCalls == 1, "mutation calls=" + fake.MutateCalls);
            AssertActiveWorldCalls(loader, 0);
        }

        // ----------------------------------------------------------------
        // 5. Malformed companion results: null state/query, unknown
        //    statuses, wrong record versions, and a null Entities array
        //    all become BadState. A null Entities array must never be
        //    normalized into a successful empty observation.
        // ----------------------------------------------------------------

        private static void MalformedResultsBecomeBadState()
        {
            ChildLoader loader = new ChildLoader();
            FakeWorldService fake = ConfigureValidFake();
            ChildWorldServiceProxy proxy = new ChildWorldServiceProxy(loader, fake);

            // Null state.
            fake.ResetCounters();
            fake.StateResult = null;
            AssertErrorState(proxy.GetEntityState(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.BadState, "state null result");
            Assert(fake.StateCalls == 1, "state calls=" + fake.StateCalls);
            AssertActiveWorldCalls(loader, 0);

            // Unknown snapshot status inside a state: rebuilt against the
            // requested identity, not the service's echoed one.
            fake.ResetCounters();
            EntityStateV1 unknownStatusState = new EntityStateV1();
            unknownStatusState.Snapshot = new EntitySnapshotV1(Generation, Issuance + 777UL,
                (NativeCallStatus)999, EntityKindV1.Ped, ModelKey, new WorldPositionV1(), 0f);
            fake.StateResult = unknownStatusState;
            AssertErrorState(proxy.GetEntityState(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.BadState, "state unknown status");
            Assert(fake.StateCalls == 1, "state calls=" + fake.StateCalls);
            AssertActiveWorldCalls(loader, 0);

            // Wrong state record version.
            fake.ResetCounters();
            fake.StateResult = ValidState();
            fake.StateResult.Version = 2;
            AssertErrorState(proxy.GetEntityState(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.BadState, "state wrong version");
            Assert(fake.StateCalls == 1, "state calls=" + fake.StateCalls);
            AssertActiveWorldCalls(loader, 0);

            // Unknown snapshot status from the snapshot companion.
            fake.ResetCounters();
            fake.SnapshotResult = new EntitySnapshotV1(Generation, Issuance + 777UL,
                (NativeCallStatus)999);
            AssertErrorSnapshot(proxy.GetEntitySnapshot(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.BadState, "snapshot unknown status");
            Assert(fake.SnapshotCalls == 1, "snapshot calls=" + fake.SnapshotCalls);
            AssertActiveWorldCalls(loader, 0);

            // Null query.
            fake.ResetCounters();
            fake.EntitiesResult = null;
            AssertEmptyQuery(proxy.GetEntities(EntityKindV1.Ped),
                NativeCallStatus.BadState, "entities null result");
            Assert(fake.EntitiesCalls == 1, "entities calls=" + fake.EntitiesCalls);
            AssertActiveWorldCalls(loader, 0);

            // Null player query.
            fake.ResetCounters();
            fake.PlayerEntitiesResult = null;
            AssertEmptyQuery(proxy.GetPlayerEntities(),
                NativeCallStatus.BadState, "player entities null result");
            Assert(fake.PlayerEntitiesCalls == 1, "player entities calls=" + fake.PlayerEntitiesCalls);
            AssertActiveWorldCalls(loader, 0);

            // Unknown query status with a payload: replaced, not forwarded.
            fake.ResetCounters();
            fake.EntitiesResult = new EntityQueryV1((NativeCallStatus)999,
                new EntitySnapshotV1[] { ValidSnapshot(Generation, Issuance) });
            AssertEmptyQuery(proxy.GetEntities(EntityKindV1.Ped),
                NativeCallStatus.BadState, "entities unknown status");
            Assert(fake.EntitiesCalls == 1, "entities calls=" + fake.EntitiesCalls);
            AssertActiveWorldCalls(loader, 0);

            // Wrong query record version.
            fake.ResetCounters();
            fake.PlayerEntitiesResult = new EntityQueryV1(NativeCallStatus.Ok,
                new EntitySnapshotV1[] { ValidSnapshot(Generation, Issuance) });
            fake.PlayerEntitiesResult.Version = 0;
            AssertEmptyQuery(proxy.GetPlayerEntities(),
                NativeCallStatus.BadState, "player entities wrong version");
            Assert(fake.PlayerEntitiesCalls == 1, "player entities calls=" + fake.PlayerEntitiesCalls);
            AssertActiveWorldCalls(loader, 0);

            // Null Entities on an Ok query: BadState, never an empty success.
            fake.ResetCounters();
            fake.EntitiesResult = new EntityQueryV1(NativeCallStatus.Ok, null);
            EntityQueryV1 nullEntities = proxy.GetEntities(EntityKindV1.Ped);
            Assert(nullEntities.Entities != null && nullEntities.Entities.Length == 0
                && nullEntities.Status == NativeCallStatus.BadState,
                "null Entities must be BadState empty, got status=" + nullEntities.Status
                + " entities=" + (nullEntities.Entities == null ? "<null>" : nullEntities.Entities.Length.ToString()));
            Assert(fake.EntitiesCalls == 1, "entities calls=" + fake.EntitiesCalls);
            AssertActiveWorldCalls(loader, 0);

            // Null Entities on an Ok player query.
            fake.ResetCounters();
            fake.PlayerEntitiesResult = new EntityQueryV1(NativeCallStatus.Ok, null);
            AssertEmptyQuery(proxy.GetPlayerEntities(),
                NativeCallStatus.BadState, "player entities null array");
            Assert(fake.PlayerEntitiesCalls == 1, "player entities calls=" + fake.PlayerEntitiesCalls);
            AssertActiveWorldCalls(loader, 0);

            fake.StateResult = ValidState();
            fake.StateResult.Occupants = new EntitySnapshotV1[EntityQueryV1.MaximumEntities + 1];
            AssertErrorState(proxy.GetEntityState(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.BadState, "state over row cap");
            AssertActiveWorldCalls(loader, 0);
            fake.EntitiesResult = new EntityQueryV1(NativeCallStatus.Ok,
                new EntitySnapshotV1[EntityQueryV1.MaximumEntities + 1]);
            AssertEmptyQuery(proxy.GetEntities(EntityKindV1.Ped),
                NativeCallStatus.BadState, "query over row cap");
            AssertActiveWorldCalls(loader, 0);

            // Unknown mutation status.
            fake.ResetCounters();
            fake.MutateResult = (NativeCallStatus)999;
            Assert(proxy.MutateEntity(ValidMutation()) == NativeCallStatus.BadState,
                "mutation unknown status not BadState");
            Assert(fake.MutateCalls == 1, "mutation calls=" + fake.MutateCalls);
            AssertActiveWorldCalls(loader, 0);
        }

        // ----------------------------------------------------------------
        // 6. A world call admitted before close stays counted while it is
        //    blocked in the companion: TryCleanup(0) retains the closed
        //    generation without adopting cleanup, new calls are BadState
        //    with no service contact, the admitted call completes Ok after
        //    release, the counter drains to zero, and a cleanup retry
        //    then succeeds exactly once.
        // ----------------------------------------------------------------

        private static void PendingActiveCallRetainsClosedUntilReleased()
        {
            ChildLoader loader = new ChildLoader();
            FakeWorldService fake = ConfigureValidFake();
            fake.BlockEvent = new ManualResetEvent(false);
            fake.EnteredEvent = new ManualResetEvent(false);
            ChildWorldServiceProxy proxy = new ChildWorldServiceProxy(loader, fake);

            EntityStateV1 workerResult = null;
            Exception workerError = null;
            Thread worker = new Thread(new ThreadStart(delegate
            {
                try { workerResult = proxy.GetEntityState(Generation, Issuance); }
                catch (Exception ex) { workerError = ex; }
            }));
            worker.IsBackground = true;
            worker.Start();

            Assert(fake.EnteredEvent.WaitOne(WaitMs), "worker did not enter the fake service");
            AssertActiveWorldCalls(loader, 1);
            Assert(fake.StateCalls == 1, "state calls=" + fake.StateCalls);

            ulong attempts;
            string error;
            int cleanup = loader.TryCleanup(0, out attempts, out error);
            Assert(cleanup == Status.RetainedClosed,
                "TryCleanup with an active call: expected RetainedClosed got " + cleanup + " err=" + error);
            Assert(attempts == 0, "cleanup attempts while retained=" + attempts);
            AssertActiveWorldCalls(loader, 1);

            AssertErrorSnapshot(proxy.GetEntitySnapshot(Generation, Issuance),
                Generation, Issuance, NativeCallStatus.BadState, "snapshot during retained close");
            Assert(fake.SnapshotCalls == 0, "late call contacted service, snapshot calls=" + fake.SnapshotCalls);

            fake.BlockEvent.Set();
            Assert(worker.Join(WaitMs), "worker did not finish after release");
            Assert(workerError == null, "worker error: " + ErrorText(workerError));
            Assert(workerResult != null && workerResult.Version == 1
                && workerResult.Snapshot.Status == NativeCallStatus.Ok
                && workerResult.Snapshot.EntityGeneration == Generation
                && workerResult.Snapshot.EntityIssuance == Issuance,
                "call admitted before close must complete with the forwarded Ok state");
            Assert(fake.StateCalls == 1, "state calls after release=" + fake.StateCalls);
            AssertActiveWorldCalls(loader, 0);

            cleanup = loader.TryCleanup(WaitMs, out attempts, out error);
            Assert(cleanup == Status.Ok, "cleanup retry: expected Ok got " + cleanup + " err=" + error);
            Assert(attempts == 1, "cleanup attempts after retry=" + attempts);
            AssertActiveWorldCalls(loader, 0);
        }

        // ----------------------------------------------------------------
        // Factories, assertions, reflection state inspection
        // ----------------------------------------------------------------

        private static FakeWorldService ConfigureValidFake()
        {
            FakeWorldService fake = new FakeWorldService();
            fake.SnapshotResult = ValidSnapshot(Generation, Issuance);
            fake.StateResult = ValidState();
            fake.EntitiesResult = new EntityQueryV1(NativeCallStatus.Ok, new EntitySnapshotV1[]
            {
                ValidSnapshot(Generation, Issuance),
                new EntitySnapshotV1(Generation, Issuance + 1UL, NativeCallStatus.Ok,
                    EntityKindV1.Vehicle, ModelKey + 1UL, new WorldPositionV1(-1f, 2f, -3f), 45f)
            });
            fake.PlayerEntitiesResult = new EntityQueryV1(NativeCallStatus.Ok,
                new EntitySnapshotV1[] { ValidSnapshot(Generation, Issuance) });
            fake.MutateResult = NativeCallStatus.Ok;
            return fake;
        }

        private static EntitySnapshotV1 ValidSnapshot(ulong generation, ulong issuance)
        {
            return new EntitySnapshotV1(generation, issuance, NativeCallStatus.Ok, EntityKindV1.Ped,
                ModelKey, new WorldPositionV1(11.5f, -22.25f, 33.75f), 270.5f);
        }

        private static EntityStateV1 ValidState()
        {
            EntityStateV1 state = new EntityStateV1();
            state.Snapshot = ValidSnapshot(Generation, Issuance);
            state.Fields = EntityFieldsV1.Exists | EntityFieldsV1.Rotation;
            state.RotationDegrees = new WorldPositionV1(1f, 2f, 3f);
            state.Health = 77;
            return state;
        }

        private static EntityMutationV1 ValidMutation()
        {
            return new EntityMutationV1(Generation, Issuance, EntityMutationKindV1.SetHealth,
                new WorldPositionV1(), 55, 0, false);
        }

        private static void AssertErrorSnapshot(EntitySnapshotV1 s, ulong generation, ulong issuance,
            NativeCallStatus status, string label)
        {
            Assert(s.Status == status && s.EntityGeneration == generation && s.EntityIssuance == issuance
                && s.Kind == EntityKindV1.None && s.ModelKey == 0,
                label + ": expected error snapshot " + status + " (" + generation + "," + issuance
                + ") got status=" + s.Status + " gen=" + s.EntityGeneration + " issuance=" + s.EntityIssuance
                + " kind=" + s.Kind + " model=" + s.ModelKey);
        }

        private static void AssertErrorState(EntityStateV1 state, ulong generation, ulong issuance,
            NativeCallStatus status, string label)
        {
            Assert(state != null, label + ": state null");
            Assert(state.Version == 1, label + ": state version=" + state.Version);
            AssertErrorSnapshot(state.Snapshot, generation, issuance, status, label);
        }

        private static void AssertEmptyQuery(EntityQueryV1 query, NativeCallStatus status, string label)
        {
            Assert(query != null, label + ": query null");
            Assert(query.Version == 1 && query.Status == status
                && query.Entities != null && query.Entities.Length == 0,
                label + ": expected empty " + status + " query got version=" + query.Version
                + " status=" + query.Status + " entities="
                + (query.Entities == null ? "<null>" : query.Entities.Length.ToString()));
        }

        private static void AssertActiveWorldCalls(ChildLoader loader, int expected)
        {
            Assert(ActiveWorldCallsField != null, "reflection: ChildLoader._activeWorldCalls not found");
            int actual = (int)ActiveWorldCallsField.GetValue(loader);
            Assert(actual == expected,
                "active world calls: expected " + expected + " got " + actual);
        }

        private static string ErrorText(Exception ex)
        {
            return ex == null ? "<null>" : ex.GetType().FullName + ": " + ex.Message;
        }

        // ----------------------------------------------------------------
        // Fakes
        // ----------------------------------------------------------------

        // Full companion fake: configurable results, exact call counters,
        // last-input capture, controlled faults, and an optional blocking
        // gate inside GetEntityState for the pending-active test.
        private class FakeWorldService : MarshalByRefObject,
            IWorldServiceV1, IEntitySnapshotServiceV1, IEntityWorldServiceV1, IEntityLifecycleServiceV1
        {
            internal int SnapshotCalls;
            internal int StateCalls;
            internal int EntitiesCalls;
            internal int PlayerEntitiesCalls;
            internal int MutateCalls;
            internal int DeleteCalls;
            internal ulong LastSnapshotGeneration;
            internal ulong LastSnapshotIssuance;
            internal ulong LastStateGeneration;
            internal ulong LastStateIssuance;
            internal EntityKindV1 LastKind;
            internal EntityMutationV1 LastMutation;
            internal bool Throw;
            internal EntitySnapshotV1 SnapshotResult;
            internal EntityStateV1 StateResult;
            internal EntityQueryV1 EntitiesResult;
            internal EntityQueryV1 PlayerEntitiesResult;
            internal NativeCallStatus MutateResult;
            internal ManualResetEvent BlockEvent;
            internal ManualResetEvent EnteredEvent;

            public override object InitializeLifetimeService()
            {
                return null;
            }

            internal void ResetCounters()
            {
                SnapshotCalls = 0;
                StateCalls = 0;
                EntitiesCalls = 0;
                PlayerEntitiesCalls = 0;
                MutateCalls = 0;
            }

            private void ThrowIfFaulting()
            {
                if (Throw) throw new InvalidOperationException("controlled companion fault");
            }

            public EntitySnapshotV1 GetEntitySnapshot(ulong entityGeneration, ulong entityIssuance)
            {
                SnapshotCalls++;
                LastSnapshotGeneration = entityGeneration;
                LastSnapshotIssuance = entityIssuance;
                ThrowIfFaulting();
                return SnapshotResult;
            }

            public EntityStateV1 GetEntityState(ulong entityGeneration, ulong entityIssuance)
            {
                StateCalls++;
                LastStateGeneration = entityGeneration;
                LastStateIssuance = entityIssuance;
                if (EnteredEvent != null) EnteredEvent.Set();
                if (BlockEvent != null) BlockEvent.WaitOne(10000);
                ThrowIfFaulting();
                return StateResult;
            }

            public EntityQueryV1 GetEntities(EntityKindV1 kind)
            {
                EntitiesCalls++;
                LastKind = kind;
                ThrowIfFaulting();
                return EntitiesResult;
            }

            public EntityQueryV1 GetPlayerEntities()
            {
                PlayerEntitiesCalls++;
                ThrowIfFaulting();
                return PlayerEntitiesResult;
            }

            public NativeCallStatus MutateEntity(EntityMutationV1 mutation)
            {
                MutateCalls++;
                LastMutation = mutation;
                ThrowIfFaulting();
                return MutateResult;
            }

            public NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance, uint timeoutMilliseconds)
            {
                DeleteCalls++;
                return NativeCallStatus.Ok;
            }

            public WorldRequestV1 RequestModel(ulong modelKey, uint timeoutMilliseconds)
            {
                return Failure(modelKey);
            }

            public ModelReadinessV1 GetModelReadiness(ulong modelKey)
            {
                return new ModelReadinessV1(modelKey, false, NativeCallStatus.Unsupported);
            }

            public WorldRequestV1 SpawnPed(ulong modelKey, WorldPositionV1 position,
                float headingDegrees, uint timeoutMilliseconds)
            {
                return Failure(modelKey);
            }

            public WorldRequestV1 SpawnVehicle(ulong modelKey, WorldPositionV1 position,
                float headingDegrees, uint timeoutMilliseconds)
            {
                return Failure(modelKey);
            }

            public WorldRequestV1 Poll(ulong ownerGeneration, ulong requestId)
            {
                return Failure(0);
            }

            public WorldRequestV1 Cancel(ulong ownerGeneration, ulong requestId)
            {
                return Failure(0);
            }

            private static WorldRequestV1 Failure(ulong modelKey)
            {
                return new WorldRequestV1(0, 0, RequestStateV1.Failed,
                    NativeCallStatus.Unsupported, modelKey, 0, 0);
            }
        }

        private sealed class FakeLiveProvider : FakeWorldService, ILiveWorldProviderV1
        {
            internal IWorldServiceV1 Live;
            internal int Discoveries;

            public NativeCallStatus GetLiveWorld(out IWorldServiceV1 service)
            {
                Discoveries++;
                service = Live;
                return service == null ? NativeCallStatus.NotReady : NativeCallStatus.Ok;
            }
        }

        // IWorldServiceV1 only: proves the child proxy reports precise
        // Unsupported for the optional companions instead of discarding or
        // inventing them.
        private sealed class PlainWorldService : MarshalByRefObject, IWorldServiceV1
        {
            public override object InitializeLifetimeService()
            {
                return null;
            }

            public WorldRequestV1 RequestModel(ulong modelKey, uint timeoutMilliseconds)
            {
                return Failure(modelKey);
            }

            public ModelReadinessV1 GetModelReadiness(ulong modelKey)
            {
                return new ModelReadinessV1(modelKey, false, NativeCallStatus.Unsupported);
            }

            public WorldRequestV1 SpawnPed(ulong modelKey, WorldPositionV1 position,
                float headingDegrees, uint timeoutMilliseconds)
            {
                return Failure(modelKey);
            }

            public WorldRequestV1 SpawnVehicle(ulong modelKey, WorldPositionV1 position,
                float headingDegrees, uint timeoutMilliseconds)
            {
                return Failure(modelKey);
            }

            public WorldRequestV1 Poll(ulong ownerGeneration, ulong requestId)
            {
                return Failure(0);
            }

            public WorldRequestV1 Cancel(ulong ownerGeneration, ulong requestId)
            {
                return Failure(0);
            }

            private static WorldRequestV1 Failure(ulong modelKey)
            {
                return new WorldRequestV1(0, 0, RequestStateV1.Failed,
                    NativeCallStatus.Unsupported, modelKey, 0, 0);
            }
        }
    }
}
