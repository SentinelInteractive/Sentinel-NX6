// Compilation: this file + all Sentinel.Rage sources + the player/frame
// bootstrap proxy sources, Contract/PluginApi binaries (x64 exe, C#5).
// Standalone regressions for Rage.Game.Player / Player / frame snapshot
// services, Invalid snapshots, mutation validation and the opt-in
// Bootstrap proxies. No live title state is claimed: every service is a
// local fake or a callback-recording proxy double.
using System;
using System.Collections.Generic;
using Sentinel.Managed.Bootstrap;
using Sentinel.Managed.Contract;

namespace Sentinel.Tests
{
    public static class GamePlayerServiceTests
    {
        private static int _assertions;

        // Bootstrap proxy callback doubles (static state, reset per test).
        private static PlayerSnapshotV1 _cbSnapshot;
        private static NativeCallStatus _cbGetStatus;
        private static string _cbGetReason;
        private static bool _cbThrowOnGet;
        private static int _cbGetCalls;
        private static NativeCallStatus _cbSetWantedStatus;
        private static string _cbSetWantedReason;
        private static bool _cbThrowOnSetWanted;
        private static int _cbSetWantedCalls;
        private static int _cbLastWanted;
        private static NativeCallStatus _cbSetTimeScaleStatus;
        private static string _cbSetTimeScaleReason;
        private static bool _cbThrowOnSetTimeScale;
        private static int _cbSetTimeScaleCalls;
        private static float _cbLastTimeScale;
        private static FrameSnapshotV1 _cbFrameSnapshot;
        private static NativeCallStatus _cbFrameStatus;
        private static string _cbFrameReason;
        private static bool _cbThrowOnFrame;
        private static int _cbFrameCalls;

        public static int Main()
        {
            List<KeyValuePair<string, Action>> tests = new List<KeyValuePair<string, Action>>();
            tests.Add(T("NoServiceRefusals", NoServiceRefusals));
            tests.Add(T("PlayerSuccessFieldsAndMutations", PlayerSuccessFieldsAndMutations));
            tests.Add(T("PlayerVehicleAbsent", PlayerVehicleAbsent));
            tests.Add(T("PlayerPedIdRules", PlayerPedIdRules));
            tests.Add(T("InvalidPlayerSnapshots", InvalidPlayerSnapshots));
            tests.Add(T("PlayerServiceStatusMapping", PlayerServiceStatusMapping));
            tests.Add(T("MutationValidationAndFailures", MutationValidationAndFailures));
            tests.Add(T("PlayerBindingIdentityAndObservedMax", PlayerBindingIdentityAndObservedMax));
            tests.Add(T("FrameSuccessAndRefusals", FrameSuccessAndRefusals));
            tests.Add(T("AggregatorAsContextGameAndBrokenProvider", AggregatorAsContextGameAndBrokenProvider));
            tests.Add(T("HashKeyStaysUnsupported", HashKeyStaysUnsupported));
            tests.Add(T("PlayerServiceProxyBehavior", PlayerServiceProxyBehavior));
            tests.Add(T("FrameServiceProxyBehavior", FrameServiceProxyBehavior));

            int failures = 0;
            foreach (KeyValuePair<string, Action> test in tests)
            {
                try
                {
                    test.Value();
                    Console.WriteLine("PASS " + test.Key);
                }
                catch (Exception exception)
                {
                    failures++;
                    Console.WriteLine("FAIL " + test.Key + ": " + exception.GetType().FullName + ": " + exception.Message);
                    Console.Error.WriteLine(exception.ToString());
                }
            }
            Console.WriteLine("GamePlayerServiceTests tests=" + tests.Count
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

        private static Rage.Native.NativeCallException ExpectRefusal(Action action,
            NativeCallStatus status, string operation, string reason, bool mayHaveStarted, string message)
        {
            try
            {
                action();
            }
            catch (Rage.Native.NativeCallException error)
            {
                Assert(error.Status == status, message + ": status was " + error.Status);
                Assert(error.Operation == operation, message + ": operation was " + error.Operation);
                Assert((string)error.Data["Reason"] == reason,
                    message + ": reason was [" + error.Data["Reason"] + "]");
                Assert(error.MayHaveStarted == mayHaveStarted, message + ": MayHaveStarted mismatch");
                return error;
            }
            throw new InvalidOperationException(message + ": did not throw NativeCallException");
        }

        private static void ExpectRawFault(Action action, string expectedMessage, string message)
        {
            bool threw = false;
            try
            {
                action();
            }
            catch (Rage.Native.NativeCallException)
            {
                Assert(false, message + ": service exception was wrapped");
            }
            catch (InvalidOperationException ex)
            {
                threw = ex.Message == expectedMessage;
            }
            Assert(threw, message + ": raw service exception did not propagate once");
        }

        // ----------------------------------------------------------------
        // Factories and fakes
        // ----------------------------------------------------------------

        private static PlayerSnapshotV1 ValidSnapshot()
        {
            return new PlayerSnapshotV1
            {
                HasPlayerPedId = true,
                PlayerPedId = 987654,
                PlayerPedGeneration = 11UL,
                PlayerPedIssuance = 22UL,
                PlayerPedModelKey = 0x1234UL,
                PlayerPedPosition = new WorldPositionV1(1f, 2f, 3f),
                PlayerPedHeadingDegrees = 45f,
                HasVehicle = true,
                VehicleGeneration = 33UL,
                VehicleIssuance = 44UL,
                VehicleModelKey = 0x5678UL,
                VehiclePosition = new WorldPositionV1(4f, 5f, 6f),
                VehicleHeadingDegrees = 90f,
                Money = 777,
                WantedLevel = 2,
                MaxWantedLevel = 6,
                TimeScale = 1.5f,
                IsInvincible = true
            };
        }

        private static FrameSnapshotV1 ValidFrame()
        {
            return new FrameSnapshotV1
            {
                IsPaused = true,
                IsLoading = false,
                HasGameTimeMilliseconds = true,
                GameTimeMilliseconds = 123456U,
                HasTickCount = true,
                TickCount = 789UL
            };
        }

        private sealed class Harness
        {
            internal readonly FakeGameReadOnly Game = new FakeGameReadOnly();
            internal readonly FakePlayerService PlayerSvc = new FakePlayerService();
            internal readonly FakeFrameService FrameSvc = new FakeFrameService();
            internal readonly FakeProvider Provider = new FakeProvider();
            internal readonly Sentinel.PluginContext Context;
            internal readonly FakeAggregator Aggregator;

            internal Harness()
            {
                PlayerSvc.Snapshot = ValidSnapshot();
                FrameSvc.Snapshot = ValidFrame();
                Provider.Player = PlayerSvc;
                Provider.Frame = FrameSvc;
                Context = new Sentinel.PluginContext(null, Game);
                Aggregator = new FakeAggregator(Game, PlayerSvc, FrameSvc);
            }

            internal Sentinel.PluginContext ContextWithBoth()
            {
                return Context;
            }
        }

        private sealed class FakeGameReadOnly : MarshalByRefObject, INativeReadOnlyV1
        {
            internal ulong FrameCountValue = 42UL;
            internal double FrameTimeValue = 0.25;
            internal ulong TimeValue = 43UL;

            public ulong Time { get { return TimeValue; } }
            public ulong FrameCount { get { return FrameCountValue; } }
            public double FrameTime { get { return FrameTimeValue; } }

            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class FakePlayerService : MarshalByRefObject, IPlayerServiceV1
        {
            internal PlayerSnapshotV1 Snapshot;
            internal NativeCallStatus GetStatus = NativeCallStatus.Ok;
            internal string GetReason;
            internal bool ThrowOnGet;
            internal NativeCallStatus SetWantedStatus = NativeCallStatus.Ok;
            internal string SetWantedReason;
            internal bool ThrowOnSetWanted;
            internal NativeCallStatus SetTimeScaleStatus = NativeCallStatus.Ok;
            internal string SetTimeScaleReason;
            internal bool ThrowOnSetTimeScale;
            internal int GetCalls;
            internal int SetWantedCalls;
            internal int SetTimeScaleCalls;
            internal int LastWantedLevel;
            internal float LastTimeScale;

            public NativeCallStatus GetPlayerSnapshot(out PlayerSnapshotV1 snapshot, out string reason)
            {
                GetCalls++;
                if (ThrowOnGet)
                {
                    snapshot = null;
                    reason = null;
                    throw new InvalidOperationException("synthetic player fault");
                }
                snapshot = Snapshot;
                reason = GetReason;
                return GetStatus;
            }

            public NativeCallStatus SetWantedLevel(int wantedLevel, out string reason)
            {
                SetWantedCalls++;
                LastWantedLevel = wantedLevel;
                reason = SetWantedReason;
                if (ThrowOnSetWanted) throw new InvalidOperationException("synthetic player fault");
                if (SetWantedStatus == NativeCallStatus.Ok && Snapshot != null)
                {
                    Snapshot.WantedLevel = wantedLevel;
                }
                return SetWantedStatus;
            }

            public NativeCallStatus SetTimeScale(float timeScale, out string reason)
            {
                SetTimeScaleCalls++;
                LastTimeScale = timeScale;
                reason = SetTimeScaleReason;
                if (ThrowOnSetTimeScale) throw new InvalidOperationException("synthetic player fault");
                if (SetTimeScaleStatus == NativeCallStatus.Ok && Snapshot != null)
                {
                    Snapshot.TimeScale = timeScale;
                }
                return SetTimeScaleStatus;
            }

            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class FakeFrameService : MarshalByRefObject, IFrameServiceV1
        {
            internal FrameSnapshotV1 Snapshot;
            internal NativeCallStatus GetStatus = NativeCallStatus.Ok;
            internal string GetReason;
            internal bool ThrowOnGet;
            internal int GetCalls;

            public NativeCallStatus GetFrameSnapshot(out FrameSnapshotV1 snapshot, out string reason)
            {
                GetCalls++;
                if (ThrowOnGet)
                {
                    snapshot = null;
                    reason = null;
                    throw new InvalidOperationException("synthetic frame fault");
                }
                snapshot = Snapshot;
                reason = GetReason;
                return GetStatus;
            }

            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class FakeProvider : MarshalByRefObject, IFacadeServiceProviderV1
        {
            internal object Player;
            internal object Frame;
            internal int Calls;
            internal string LastName;

            public object GetService(string interfaceName)
            {
                Calls++;
                LastName = interfaceName;
                if (interfaceName == typeof(IPlayerServiceV1).FullName) return Player;
                if (interfaceName == typeof(IFrameServiceV1).FullName) return Frame;
                return null;
            }

            public override object InitializeLifetimeService() { return null; }
        }

        // Test-local aggregator shaped like the Bootstrap aggregator:
        // installed as the context Game service it must serve the
        // player/frame services through the plain-Enter fallback while
        // still forwarding the read-only frame values.
        private sealed class FakeAggregator : MarshalByRefObject,
            IFacadeServiceProviderV1, INativeReadOnlyV1
        {
            private readonly INativeReadOnlyV1 _frames;
            private readonly object _player;
            private readonly object _frame;

            internal FakeAggregator(INativeReadOnlyV1 frames, object player, object frame)
            {
                _frames = frames;
                _player = player;
                _frame = frame;
            }

            public object GetService(string interfaceName)
            {
                if (interfaceName == typeof(IPlayerServiceV1).FullName) return _player;
                if (interfaceName == typeof(IFrameServiceV1).FullName) return _frame;
                return null;
            }

            public ulong Time { get { return _frames.Time; } }
            public ulong FrameCount { get { return _frames.FrameCount; } }
            public double FrameTime { get { return _frames.FrameTime; } }

            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class BrokenProvider : MarshalByRefObject, IFacadeServiceProviderV1
        {
            public object GetService(string interfaceName) { return "not-a-service"; }
            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class CopiedProvider : IFacadeServiceProviderV1
        {
            public object GetService(string interfaceName) { return null; }
        }

        // ----------------------------------------------------------------
        // No service anywhere
        // ----------------------------------------------------------------

        private static void NoServiceRefusals()
        {
            Harness h = new Harness();
            const string playerAbsent =
                "Game.Player requires an optional host player service; no host player service was supplied.";
            const string pedIdAbsent =
                "Game.PlayerPedId requires an explicitly observed integer host ped id from the host player service; no host player service was supplied.";
            const string timeScaleAbsent =
                "Game.TimeScale requires the host player service; no host player service was supplied.";
            const string maxWantedAbsent =
                "Game.MaxWantedLevel requires the host player service; no host player service was supplied.";
            const string setTimeScaleAbsent =
                "Game.SetTimeScale requires the host player service; no host player service was supplied.";
            const string pausedAbsent =
                "Game.IsPaused requires an explicit host frame snapshot service; no host frame service was supplied.";
            const string loadingAbsent =
                "Game.IsLoading requires an explicit host frame snapshot service; no host frame service was supplied.";
            const string gameTimeAbsent =
                "Game.GameTime requires an explicit millisecond game clock from the host frame service; no host frame service was supplied.";
            const string tickAbsent =
                "Game.TickCount requires an explicit host tick sequence from the host frame service; no host frame service was supplied.";

            // Outside any binding.
            ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.Player); },
                NativeCallStatus.Unsupported, "Game.Player", playerAbsent, false, "unbound Game.Player");
            ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.IsPaused); },
                NativeCallStatus.Unsupported, "Game.IsPaused", pausedAbsent, false, "unbound Game.IsPaused");

            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.Player); },
                    NativeCallStatus.Unsupported, "Game.Player", playerAbsent, false, "plain Enter Game.Player");
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.PlayerPedId); },
                    NativeCallStatus.Unsupported, "Game.PlayerPedId", pedIdAbsent, false, "plain Enter Game.PlayerPedId");
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.TimeScale); },
                    NativeCallStatus.Unsupported, "Game.TimeScale", timeScaleAbsent, false, "plain Enter Game.TimeScale");
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.MaxWantedLevel); },
                    NativeCallStatus.Unsupported, "Game.MaxWantedLevel", maxWantedAbsent, false, "plain Enter Game.MaxWantedLevel");
                ExpectRefusal(delegate { Rage.Game.SetTimeScale(1f); },
                    NativeCallStatus.Unsupported, "Game.SetTimeScale", setTimeScaleAbsent, false, "plain Enter Game.SetTimeScale");
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.GameTime); },
                    NativeCallStatus.Unsupported, "Game.GameTime", gameTimeAbsent, false, "plain Enter Game.GameTime");
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.TickCount); },
                    NativeCallStatus.Unsupported, "Game.TickCount", tickAbsent, false, "plain Enter Game.TickCount");
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.IsLoading); },
                    NativeCallStatus.Unsupported, "Game.IsLoading", loadingAbsent, false, "plain Enter Game.IsLoading");
                // FrameCount/FrameTime keep their existing source.
                Assert(Rage.Game.FrameCount == 42u, "plain Enter FrameCount preserved");
                Assert(Rage.Game.FrameTime == 0.25f, "plain Enter FrameTime preserved");
            }

            // Provider installed but exposing neither service.
            FakeProvider empty = new FakeProvider();
            using (Rage.LocalCompatibility.Enter(h.Context, empty))
            {
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.Player); },
                    NativeCallStatus.Unsupported, "Game.Player", playerAbsent, false, "empty provider Game.Player");
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.IsPaused); },
                    NativeCallStatus.Unsupported, "Game.IsPaused", pausedAbsent, false, "empty provider Game.IsPaused");
            }
            Assert(h.PlayerSvc.GetCalls == 0 && h.PlayerSvc.SetWantedCalls == 0
                && h.PlayerSvc.SetTimeScaleCalls == 0, "absent player service was contacted");
            Assert(h.FrameSvc.GetCalls == 0, "absent frame service was contacted");
        }

        // ----------------------------------------------------------------
        // Player success, fields and mutations
        // ----------------------------------------------------------------

        private static void PlayerSuccessFieldsAndMutations()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.Enter(h.ContextWithBoth(), h.Provider))
            {
                Rage.Player player = Rage.Game.Player;
                Assert(player != null, "Game.Player returned null");
                Assert(player.PlayerPed != null && player.PlayerPed.Reference.IsValid, "PlayerPed reference valid");
                Assert(player.PlayerPed.SpawnSnapshot.Model.Value == 0x1234UL, "PlayerPed model");
                Assert(player.PlayerPed.SpawnSnapshot.Position.X == 1f
                    && player.PlayerPed.SpawnSnapshot.Position.Y == 2f
                    && player.PlayerPed.SpawnSnapshot.Position.Z == 3f, "PlayerPed position");
                Assert(player.PlayerPed.SpawnSnapshot.HeadingDegrees == 45f, "PlayerPed heading");
                Rage.Vehicle observedVehicle;
                Assert(player.TryGetVehicle(out observedVehicle) && observedVehicle == player.Vehicle, "cached vehicle identity");
                Assert(player.Vehicle != null && player.Vehicle.Reference.IsValid, "Vehicle reference valid");
                Assert(player.Vehicle.SpawnSnapshot.Model.Value == 0x5678UL, "Vehicle model");
                Assert(player.Vehicle.SpawnSnapshot.Position.X == 4f
                    && player.Vehicle.SpawnSnapshot.Position.Y == 5f
                    && player.Vehicle.SpawnSnapshot.Position.Z == 6f, "Vehicle position");
                Assert(player.Vehicle.SpawnSnapshot.HeadingDegrees == 90f, "Vehicle heading");
                Assert(player.Money == 777, "Money");
                Assert(player.WantedLevel == 2, "WantedLevel");
                Assert(player.MaxWantedLevel == 6, "Player.MaxWantedLevel");
                Assert(player.TimeScale == 1.5f, "Player.TimeScale");
                Assert(player.IsInvincible, "IsInvincible");
                Assert(typeof(Rage.Player).GetConstructors().Length == 0,
                    "Player must have no public constructor");

                Assert(Rage.Game.PlayerPedId == 987654, "Game.PlayerPedId observed id");
                Assert(h.Provider.LastName == "Sentinel.Managed.Contract.IPlayerServiceV1",
                    "provider queried by exact full interface name");
                Assert(Rage.Game.TimeScale == 1.5f, "Game.TimeScale");
                Assert(Rage.Game.MaxWantedLevel == 6, "Game.MaxWantedLevel");
                Assert(Rage.Game.FrameCount == 42u, "FrameCount preserved with services");
                Assert(Rage.Game.FrameTime == 0.25f, "FrameTime preserved with services");

                player.SetWantedLevel(3);
                Assert(h.PlayerSvc.LastWantedLevel == 3 && h.PlayerSvc.SetWantedCalls == 1,
                    "SetWantedLevel forwarded once");
                Assert(player.WantedLevel == 3, "cached WantedLevel updated on acceptance");
                Assert(h.PlayerSvc.Snapshot.WantedLevel == 3, "host snapshot WantedLevel applied");

                player.SetTimeScale(0.5f);
                Assert(h.PlayerSvc.LastTimeScale == 0.5f && h.PlayerSvc.SetTimeScaleCalls == 1,
                    "Player.SetTimeScale forwarded once");
                Assert(player.TimeScale == 0.5f, "cached TimeScale updated on acceptance");

                Rage.Game.SetTimeScale(2f);
                Assert(h.PlayerSvc.LastTimeScale == 2f && h.PlayerSvc.SetTimeScaleCalls == 2,
                    "Game.SetTimeScale forwarded once");

                Rage.Player fresh = Rage.Game.Player;
                Assert(fresh.WantedLevel == 3 && fresh.TimeScale == 2f,
                    "fresh Game.Player reads the applied host snapshot");
            }
        }

        private static void PlayerVehicleAbsent()
        {
            Harness h = new Harness();
            PlayerSnapshotV1 snapshot = ValidSnapshot();
            snapshot.HasVehicle = false;
            snapshot.VehicleGeneration = 0UL;
            snapshot.VehicleIssuance = 0UL;
            snapshot.VehicleModelKey = 0UL;
            snapshot.VehiclePosition = new WorldPositionV1();
            snapshot.VehicleHeadingDegrees = 0f;
            h.PlayerSvc.Snapshot = snapshot;
            using (Rage.LocalCompatibility.Enter(h.ContextWithBoth(), h.Provider))
            {
                Rage.Player player = Rage.Game.Player;
                Rage.Vehicle absent;
                Assert(!player.TryGetVehicle(out absent) && absent == null, "absent vehicle has no wrapper");
                Assert(player.Money == 777, "player without vehicle still readable");
                ExpectRefusal(delegate { GC.KeepAlive(player.Vehicle); },
                    NativeCallStatus.Unsupported, "Player.Vehicle",
                    "Player.Vehicle requires a host-observed current vehicle; the host player snapshot reports none.",
                    false, "absent vehicle");
            }
        }

        private static void PlayerPedIdRules()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.Enter(h.ContextWithBoth(), h.Provider))
            {
                PlayerSnapshotV1 snapshot = ValidSnapshot();
                snapshot.HasPlayerPedId = false;
                snapshot.PlayerPedId = 555;
                h.PlayerSvc.Snapshot = snapshot;
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.PlayerPedId); },
                    NativeCallStatus.Unsupported, "Game.PlayerPedId",
                    "Game.PlayerPedId requires an explicitly observed integer host ped id; the host player snapshot supplies none.",
                    false, "unobserved ped id");
                Assert(Rage.Game.Player.Money == 777,
                    "snapshot without integer id still yields a Player");

                snapshot = ValidSnapshot();
                snapshot.PlayerPedId = 0;
                h.PlayerSvc.Snapshot = snapshot;
                Assert(Rage.Game.PlayerPedId == 0,
                    "explicitly observed zero ped id is returned as observed");
            }
        }

        private static void ExpectBadPlayerSnapshot(Harness h, Action<PlayerSnapshotV1> mutate,
            string reason, string caseName)
        {
            if (mutate == null)
            {
                h.PlayerSvc.Snapshot = null;
            }
            else
            {
                PlayerSnapshotV1 snapshot = ValidSnapshot();
                mutate(snapshot);
                h.PlayerSvc.Snapshot = snapshot;
            }
            h.PlayerSvc.GetStatus = NativeCallStatus.Ok;
            h.PlayerSvc.GetReason = null;
            int before = h.PlayerSvc.GetCalls;
            ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.Player); },
                NativeCallStatus.BadState, "Game.Player", reason, false, caseName);
            Assert(h.PlayerSvc.GetCalls == before + 1, caseName + ": exactly one service call");
        }

        private static void InvalidPlayerSnapshots()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.Enter(h.ContextWithBoth(), h.Provider))
            {
                ExpectBadPlayerSnapshot(h, null,
                    "The host player service returned Ok with a null player snapshot.", "null snapshot");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.PlayerPedGeneration = 0UL; },
                    "The host player snapshot does not carry a valid opaque player-ped reference.", "ped generation zero");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.PlayerPedIssuance = 0UL; },
                    "The host player snapshot does not carry a valid opaque player-ped reference.", "ped issuance zero");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.PlayerPedModelKey = 0UL; },
                    "The host player snapshot does not carry a valid player-ped model key.", "ped model zero");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.PlayerPedPosition = new WorldPositionV1(float.NaN, 2f, 3f); },
                    "The host player snapshot carries a non-finite player-ped position.", "ped position NaN");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.PlayerPedHeadingDegrees = float.PositiveInfinity; },
                    "The host player snapshot carries a non-finite player-ped heading.", "ped heading infinite");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.VehicleGeneration = 0UL; },
                    "The host player snapshot claims a vehicle without a valid opaque vehicle reference.", "vehicle generation zero");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.VehicleModelKey = 0UL; },
                    "The host player snapshot claims a vehicle without a valid vehicle model key.", "vehicle model zero");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.VehiclePosition = new WorldPositionV1(4f, float.NaN, 6f); },
                    "The host player snapshot carries a non-finite vehicle position.", "vehicle position NaN");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.VehicleHeadingDegrees = float.NegativeInfinity; },
                    "The host player snapshot carries a non-finite vehicle heading.", "vehicle heading infinite");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s)
                    {
                        s.HasVehicle = false;
                        s.PlayerPedModelKey = 0x1234UL;
                        s.VehicleModelKey = 9UL;
                    },
                    "The host player snapshot reports no vehicle but carries stray vehicle fields.", "stray vehicle fields");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.Money = -1; },
                    "The host player snapshot carries a negative money amount.", "negative money");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.WantedLevel = -1; },
                    "The host player snapshot carries an out-of-range wanted level.", "wanted below range");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.WantedLevel = 7; },
                    "The host player snapshot carries an out-of-range wanted level.", "wanted above range");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.MaxWantedLevel = -1; },
                    "The host player snapshot carries an out-of-range maximum wanted level.", "max wanted below range");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.MaxWantedLevel = 7; },
                    "The host player snapshot carries an out-of-range maximum wanted level.", "max wanted above range");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.WantedLevel = 5; s.MaxWantedLevel = 3; },
                    "The host player snapshot carries a wanted level above its maximum wanted level.", "wanted above maximum");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.TimeScale = float.NaN; },
                    "The host player snapshot carries an invalid time scale.", "time scale NaN");
                ExpectBadPlayerSnapshot(h, delegate(PlayerSnapshotV1 s) { s.TimeScale = -1f; },
                    "The host player snapshot carries an invalid time scale.", "time scale negative");
            }
        }

        private static void PlayerServiceStatusMapping()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.Enter(h.ContextWithBoth(), h.Provider))
            {
                h.PlayerSvc.GetStatus = NativeCallStatus.Fault;
                h.PlayerSvc.GetReason = "synthetic player fault reason";
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.Player); },
                    NativeCallStatus.Fault, "Game.Player", "synthetic player fault reason", false,
                    "player read Fault passthrough");

                h.PlayerSvc.GetStatus = NativeCallStatus.Unsupported;
                h.PlayerSvc.GetReason = null;
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.Player); },
                    NativeCallStatus.Unsupported, "Game.Player",
                    "The host player service refused the operation without supplying a reason.", false,
                    "player read Unsupported fallback reason");

                h.PlayerSvc.GetStatus = (NativeCallStatus)999;
                h.PlayerSvc.GetReason = "ignored";
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.Player); },
                    NativeCallStatus.BadState, "Game.Player",
                    "The host returned an unknown NativeCallStatus.", true, "player read unknown status");

                h.PlayerSvc.GetStatus = NativeCallStatus.Ok;
                h.PlayerSvc.GetReason = null;
                h.PlayerSvc.ThrowOnGet = true;
                int before = h.PlayerSvc.GetCalls;
                ExpectRawFault(delegate { GC.KeepAlive(Rage.Game.Player); },
                    "synthetic player fault", "player read throwing service");
                Assert(h.PlayerSvc.GetCalls == before + 1, "throwing player read contacted once, no retry");
                h.PlayerSvc.ThrowOnGet = false;
            }
        }

        private static void MutationValidationAndFailures()
        {
            Harness h = new Harness();
            Rage.Player player;
            using (Rage.LocalCompatibility.Enter(h.ContextWithBoth(), h.Provider))
            {
                player = Rage.Game.Player;

                int wantedBefore = h.PlayerSvc.SetWantedCalls;
                ExpectRefusal(delegate { player.SetWantedLevel(-1); },
                    NativeCallStatus.InvalidArgument, "Player.SetWantedLevel",
                    "Player.SetWantedLevel requires a wanted level between 0 and 6.", false,
                    "wanted below range rejected locally");
                ExpectRefusal(delegate { player.SetWantedLevel(7); },
                    NativeCallStatus.InvalidArgument, "Player.SetWantedLevel",
                    "Player.SetWantedLevel requires a wanted level between 0 and 6.", false,
                    "wanted above range rejected locally");
                Assert(h.PlayerSvc.SetWantedCalls == wantedBefore && player.WantedLevel == 2,
                    "invalid wanted levels never reached the service or the cache");

                int timeBefore = h.PlayerSvc.SetTimeScaleCalls;
                ExpectRefusal(delegate { player.SetTimeScale(float.NaN); },
                    NativeCallStatus.InvalidArgument, "Player.SetTimeScale",
                    "Player.SetTimeScale requires a finite, non-negative time scale.", false,
                    "NaN time scale rejected locally");
                ExpectRefusal(delegate { player.SetTimeScale(float.PositiveInfinity); },
                    NativeCallStatus.InvalidArgument, "Player.SetTimeScale",
                    "Player.SetTimeScale requires a finite, non-negative time scale.", false,
                    "infinite time scale rejected locally");
                ExpectRefusal(delegate { player.SetTimeScale(-0.5f); },
                    NativeCallStatus.InvalidArgument, "Player.SetTimeScale",
                    "Player.SetTimeScale requires a finite, non-negative time scale.", false,
                    "negative time scale rejected locally");
                ExpectRefusal(delegate { Rage.Game.SetTimeScale(-1f); },
                    NativeCallStatus.InvalidArgument, "Game.SetTimeScale",
                    "Game.SetTimeScale requires a finite, non-negative time scale.", false,
                    "Game negative time scale rejected locally");
                Assert(h.PlayerSvc.SetTimeScaleCalls == timeBefore && player.TimeScale == 1.5f,
                    "invalid time scales never reached the service or the cache");

                h.PlayerSvc.SetWantedStatus = NativeCallStatus.InvalidArgument;
                h.PlayerSvc.SetWantedReason = "synthetic wanted refusal";
                ExpectRefusal(delegate { player.SetWantedLevel(4); },
                    NativeCallStatus.InvalidArgument, "Player.SetWantedLevel",
                    "synthetic wanted refusal", false, "service wanted refusal passthrough");
                Assert(player.WantedLevel == 2 && h.PlayerSvc.Snapshot.WantedLevel == 2,
                    "refused wanted mutation had no effect");

                h.PlayerSvc.SetWantedStatus = NativeCallStatus.Fault;
                h.PlayerSvc.SetWantedReason = "synthetic wanted fault";
                ExpectRefusal(delegate { player.SetWantedLevel(4); },
                    NativeCallStatus.Fault, "Player.SetWantedLevel",
                    "synthetic wanted fault", true, "service wanted Fault may have started");
                Assert(player.WantedLevel == 2, "faulted wanted mutation left cache unchanged");

                h.PlayerSvc.SetWantedStatus = (NativeCallStatus)999;
                h.PlayerSvc.SetWantedReason = "ignored";
                ExpectRefusal(delegate { player.SetWantedLevel(4); },
                    NativeCallStatus.BadState, "Player.SetWantedLevel",
                    "The host returned an unknown NativeCallStatus.", true, "service wanted unknown status");

                h.PlayerSvc.SetWantedStatus = NativeCallStatus.Ok;
                h.PlayerSvc.SetWantedReason = null;
                h.PlayerSvc.ThrowOnSetWanted = true;
                int throwBefore = h.PlayerSvc.SetWantedCalls;
                ExpectRawFault(delegate { player.SetWantedLevel(4); },
                    "synthetic player fault", "throwing wanted service");
                Assert(h.PlayerSvc.SetWantedCalls == throwBefore + 1 && player.WantedLevel == 2,
                    "throwing wanted service contacted once, cache unchanged");
                h.PlayerSvc.ThrowOnSetWanted = false;

                h.PlayerSvc.SetTimeScaleStatus = NativeCallStatus.Fault;
                h.PlayerSvc.SetTimeScaleReason = "synthetic time fault";
                ExpectRefusal(delegate { Rage.Game.SetTimeScale(3f); },
                    NativeCallStatus.Fault, "Game.SetTimeScale",
                    "synthetic time fault", true, "Game.SetTimeScale Fault may have started");
                h.PlayerSvc.SetTimeScaleStatus = NativeCallStatus.Ok;
                h.PlayerSvc.SetTimeScaleReason = null;
            }

            // Mutations through a snapshot object outside its binding
            // scope have no service and no effect.
            int wantedAfter = h.PlayerSvc.SetWantedCalls;
            int timeAfter = h.PlayerSvc.SetTimeScaleCalls;
            ExpectRefusal(delegate { player.SetWantedLevel(1); },
                NativeCallStatus.Unsupported, "Player.SetWantedLevel",
                "Player.SetWantedLevel requires the host player service; no host player service was supplied.",
                false, "out-of-scope wanted mutation");
            ExpectRefusal(delegate { player.SetTimeScale(1f); },
                NativeCallStatus.Unsupported, "Player.SetTimeScale",
                "Player.SetTimeScale requires the host player service; no host player service was supplied.",
                false, "out-of-scope time scale mutation");
            Assert(h.PlayerSvc.SetWantedCalls == wantedAfter && h.PlayerSvc.SetTimeScaleCalls == timeAfter,
                "out-of-scope mutations never reached the service");
            Assert(player.WantedLevel == 2 && player.TimeScale == 1.5f,
                "out-of-scope mutations left the snapshot unchanged");
        }

        private static void PlayerBindingIdentityAndObservedMax()
        {
            Harness h1 = new Harness();
            Harness h2 = new Harness();
            const string contextReason =
                "Player mutations require the originating binding context; the current binding context differs from the context that produced this Player.";
            const string serviceReason =
                "Player mutations require the originating host player service; the current binding supplied a different player service instance.";

            Rage.Player player;
            using (Rage.LocalCompatibility.Enter(h1.Context, h1.Provider))
            {
                player = Rage.Game.Player;
            }

            // Foreign context and foreign provider: neither host is
            // contacted and the snapshot cache does not change.
            using (Rage.LocalCompatibility.Enter(h2.Context, h2.Provider))
            {
                ExpectRefusal(delegate { player.SetWantedLevel(3); },
                    NativeCallStatus.StaleRequest, "Player.SetWantedLevel", contextReason, false,
                    "foreign context wanted mutation");
                ExpectRefusal(delegate { player.SetTimeScale(1f); },
                    NativeCallStatus.StaleRequest, "Player.SetTimeScale", contextReason, false,
                    "foreign context time scale mutation");
                ExpectRefusal(delegate { player.SetWantedLevel(9); },
                    NativeCallStatus.InvalidArgument, "Player.SetWantedLevel",
                    "Player.SetWantedLevel requires a wanted level between 0 and 6.", false,
                    "invalid argument precedes binding identity check");
            }
            Assert(h2.PlayerSvc.SetWantedCalls == 0 && h2.PlayerSvc.SetTimeScaleCalls == 0,
                "foreign binding services were never contacted");
            Assert(h1.PlayerSvc.SetWantedCalls == 0 && h1.PlayerSvc.SetTimeScaleCalls == 0,
                "originating service was not contacted under a foreign binding");
            Assert(player.WantedLevel == 2 && player.TimeScale == 1.5f,
                "snapshot cache unchanged under a foreign binding");

            // Originating context, foreign provider/service instance.
            using (Rage.LocalCompatibility.Enter(h1.Context, h2.Provider))
            {
                ExpectRefusal(delegate { player.SetWantedLevel(3); },
                    NativeCallStatus.StaleRequest, "Player.SetWantedLevel", serviceReason, false,
                    "originating context foreign service");
            }
            Assert(h2.PlayerSvc.SetWantedCalls == 0, "foreign service instance was never contacted");

            // Foreign context, originating provider/service instance.
            using (Rage.LocalCompatibility.Enter(h2.Context, h1.Provider))
            {
                ExpectRefusal(delegate { player.SetWantedLevel(3); },
                    NativeCallStatus.StaleRequest, "Player.SetWantedLevel", contextReason, false,
                    "foreign context originating service");
            }
            Assert(h1.PlayerSvc.SetWantedCalls == 0,
                "originating service was not contacted under a foreign context");

            // Back under the originating binding the mutation applies.
            using (Rage.LocalCompatibility.Enter(h1.Context, h1.Provider))
            {
                player.SetWantedLevel(3);
                Assert(player.WantedLevel == 3 && h1.PlayerSvc.SetWantedCalls == 1,
                    "originating binding mutation applies to its own host");
            }

            // Observed maximum wanted level caps mutations locally.
            Harness h3 = new Harness();
            PlayerSnapshotV1 capped = ValidSnapshot();
            capped.WantedLevel = 1;
            capped.MaxWantedLevel = 3;
            h3.PlayerSvc.Snapshot = capped;
            using (Rage.LocalCompatibility.Enter(h3.Context, h3.Provider))
            {
                Rage.Player cappedPlayer = Rage.Game.Player;
                ExpectRefusal(delegate { cappedPlayer.SetWantedLevel(4); },
                    NativeCallStatus.InvalidArgument, "Player.SetWantedLevel",
                    "Player.SetWantedLevel requires a wanted level no greater than the observed maximum wanted level 3.",
                    false, "wanted above observed maximum");
                Assert(h3.PlayerSvc.SetWantedCalls == 0 && cappedPlayer.WantedLevel == 1,
                    "above-observed-max wanted never reached the service or the cache");
                cappedPlayer.SetWantedLevel(3);
                Assert(cappedPlayer.WantedLevel == 3 && h3.PlayerSvc.SetWantedCalls == 1,
                    "wanted at the observed maximum is accepted");
                ExpectRefusal(delegate { cappedPlayer.SetWantedLevel(7); },
                    NativeCallStatus.InvalidArgument, "Player.SetWantedLevel",
                    "Player.SetWantedLevel requires a wanted level between 0 and 6.", false,
                    "wanted above the shared range");
            }
        }

        // ----------------------------------------------------------------
        // Frame service
        // ----------------------------------------------------------------

        private static void FrameSuccessAndRefusals()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.Enter(h.ContextWithBoth(), h.Provider))
            {
                Assert(Rage.Game.IsPaused, "IsPaused true from snapshot");
                Assert(!Rage.Game.IsLoading, "IsLoading false from snapshot");
                Assert(h.Provider.LastName == "Sentinel.Managed.Contract.IFrameServiceV1",
                    "provider queried by exact frame interface name");
                h.FrameSvc.Snapshot.IsPaused = false;
                h.FrameSvc.Snapshot.IsLoading = true;
                Assert(!Rage.Game.IsPaused && Rage.Game.IsLoading,
                    "frame snapshot fields are read live per access");
                Assert(Rage.Game.GameTime == 123456u, "GameTime milliseconds");
                Assert(Rage.Game.TickCount == 789UL, "TickCount host sequence");

                h.FrameSvc.Snapshot.HasGameTimeMilliseconds = false;
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.GameTime); },
                    NativeCallStatus.Unsupported, "Game.GameTime",
                    "Game.GameTime requires an explicit millisecond clock unit from the host; the host frame snapshot supplies no millisecond game time.",
                    false, "GameTime without millisecond clock");
                Assert(Rage.Game.TickCount == 789UL, "TickCount unaffected by missing clock");

                h.FrameSvc.Snapshot.HasGameTimeMilliseconds = true;
                h.FrameSvc.Snapshot.HasTickCount = false;
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.TickCount); },
                    NativeCallStatus.Unsupported, "Game.TickCount",
                    "Game.TickCount requires an explicit host tick sequence; the host frame snapshot supplies no tick count.",
                    false, "TickCount without tick sequence");
                h.FrameSvc.Snapshot.HasTickCount = true;

                h.FrameSvc.Snapshot = null;
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.IsPaused); },
                    NativeCallStatus.BadState, "Game.IsPaused",
                    "The host frame service returned Ok with a null frame snapshot.", false,
                    "null frame snapshot");

                h.FrameSvc.Snapshot = ValidFrame();
                h.FrameSvc.GetStatus = NativeCallStatus.Fault;
                h.FrameSvc.GetReason = "synthetic frame fault";
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.IsLoading); },
                    NativeCallStatus.Fault, "Game.IsLoading", "synthetic frame fault", false,
                    "frame read Fault passthrough");

                h.FrameSvc.GetStatus = NativeCallStatus.Unsupported;
                h.FrameSvc.GetReason = null;
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.IsPaused); },
                    NativeCallStatus.Unsupported, "Game.IsPaused",
                    "The host frame service refused the operation without supplying a reason.", false,
                    "frame read Unsupported fallback reason");

                h.FrameSvc.GetStatus = (NativeCallStatus)999;
                h.FrameSvc.GetReason = "ignored";
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.TickCount); },
                    NativeCallStatus.BadState, "Game.TickCount",
                    "The host returned an unknown NativeCallStatus.", true, "frame read unknown status");

                h.FrameSvc.GetStatus = NativeCallStatus.Ok;
                h.FrameSvc.GetReason = null;
                h.FrameSvc.ThrowOnGet = true;
                int before = h.FrameSvc.GetCalls;
                ExpectRawFault(delegate { GC.KeepAlive(Rage.Game.IsPaused); },
                    "synthetic frame fault", "throwing frame service");
                Assert(h.FrameSvc.GetCalls == before + 1, "throwing frame service contacted once, no retry");
                h.FrameSvc.ThrowOnGet = false;
            }
        }

        private static void AggregatorAsContextGameAndBrokenProvider()
        {
            Harness h = new Harness();
            // The aggregator installed as the context Game service is
            // found through the plain-Enter fallback.
            using (Rage.LocalCompatibility.Enter(new Sentinel.PluginContext(null, h.Aggregator)))
            {
                Assert(Rage.Game.Player.Money == 777, "aggregator-as-Game player service");
                Assert(Rage.Game.IsPaused, "aggregator-as-Game frame service");
                Assert(Rage.Game.FrameCount == 42u, "aggregator forwards FrameCount");
            }

            using (Rage.LocalCompatibility.Enter(h.ContextWithBoth(), new BrokenProvider()))
            {
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.Player); },
                    NativeCallStatus.BadState, "Game.Player",
                    "The host supplied an incompatible service or a service that does not marshal by reference.",
                    false, "incompatible provider service");
            }

            bool threw = false;
            try
            {
                using (Rage.LocalCompatibility.Enter(h.ContextWithBoth(), new CopiedProvider()))
                {
                }
            }
            catch (ArgumentException)
            {
                threw = true;
            }
            Assert(threw, "copied (non-MarshalByRef) provider rejected by Enter");
        }

        private static void HashKeyStaysUnsupported()
        {
            string[] names = new string[] { "example", "", null };
            foreach (string name in names)
            {
                string captured = name;
                ExpectRefusal(delegate { GC.KeepAlive(Rage.Game.GetHashKey(captured)); },
                    NativeCallStatus.Unsupported, "Game.GetHashKey",
                    "The repository does not prove the exact name-hash algorithm, encoding and case rules against known pairs.",
                    false, "Game.GetHashKey refusal");
            }
        }

        // ----------------------------------------------------------------
        // Bootstrap proxies
        // ----------------------------------------------------------------

        private static NativeCallStatus PlayerGetCallback(out PlayerSnapshotV1 snapshot, out string reason)
        {
            _cbGetCalls++;
            if (_cbThrowOnGet)
            {
                snapshot = null;
                reason = null;
                throw new InvalidOperationException("synthetic player callback fault");
            }
            snapshot = _cbSnapshot;
            reason = _cbGetReason;
            return _cbGetStatus;
        }

        private static NativeCallStatus PlayerSetWantedCallback(int wantedLevel, out string reason)
        {
            _cbSetWantedCalls++;
            _cbLastWanted = wantedLevel;
            reason = _cbSetWantedReason;
            if (_cbThrowOnSetWanted) throw new InvalidOperationException("synthetic player callback fault");
            return _cbSetWantedStatus;
        }

        private static NativeCallStatus PlayerSetTimeScaleCallback(float timeScale, out string reason)
        {
            _cbSetTimeScaleCalls++;
            _cbLastTimeScale = timeScale;
            reason = _cbSetTimeScaleReason;
            if (_cbThrowOnSetTimeScale) throw new InvalidOperationException("synthetic player callback fault");
            return _cbSetTimeScaleStatus;
        }

        private static NativeCallStatus FrameGetCallback(out FrameSnapshotV1 snapshot, out string reason)
        {
            _cbFrameCalls++;
            if (_cbThrowOnFrame)
            {
                snapshot = null;
                reason = null;
                throw new InvalidOperationException("synthetic frame callback fault");
            }
            snapshot = _cbFrameSnapshot;
            reason = _cbFrameReason;
            return _cbFrameStatus;
        }

        private static void ResetPlayerCallbacks()
        {
            _cbSnapshot = ValidSnapshot();
            _cbGetStatus = NativeCallStatus.Ok;
            _cbGetReason = null;
            _cbThrowOnGet = false;
            _cbGetCalls = 0;
            _cbSetWantedStatus = NativeCallStatus.Ok;
            _cbSetWantedReason = null;
            _cbThrowOnSetWanted = false;
            _cbSetWantedCalls = 0;
            _cbLastWanted = 0;
            _cbSetTimeScaleStatus = NativeCallStatus.Ok;
            _cbSetTimeScaleReason = null;
            _cbThrowOnSetTimeScale = false;
            _cbSetTimeScaleCalls = 0;
            _cbLastTimeScale = 0f;
        }

        private static void ResetFrameCallbacks()
        {
            _cbFrameSnapshot = ValidFrame();
            _cbFrameStatus = NativeCallStatus.Ok;
            _cbFrameReason = null;
            _cbThrowOnFrame = false;
            _cbFrameCalls = 0;
        }

        private static void PlayerServiceProxyBehavior()
        {
            ResetPlayerCallbacks();
            PlayerSnapshotCallback get = PlayerGetCallback;
            SetPlayerWantedLevelCallback setWanted = PlayerSetWantedCallback;
            SetPlayerTimeScaleCallback setTimeScale = PlayerSetTimeScaleCallback;
            PlayerServiceProxy proxy = new PlayerServiceProxy(get, setWanted, setTimeScale);

            PlayerSnapshotV1 snapshot;
            string reason;
            _cbGetReason = "discard on ok";
            Assert(proxy.GetPlayerSnapshot(out snapshot, out reason) == NativeCallStatus.Ok,
                "proxy snapshot Ok");
            Assert(reason == null, "proxy Ok reason is null even when the callback supplied one");
            Assert(!object.ReferenceEquals(snapshot, _cbSnapshot),
                "proxy returns a clone, not the host-owned instance");
            Assert(snapshot.Money == 777 && snapshot.WantedLevel == 2
                && snapshot.PlayerPedPosition.X == 1f, "proxy clone carries the observed fields");
            _cbSnapshot.Money = 1;
            _cbSnapshot.WantedLevel = 5;
            _cbSnapshot.PlayerPedPosition = new WorldPositionV1(9f, 9f, 9f);
            Assert(snapshot.Money == 777 && snapshot.WantedLevel == 2
                && snapshot.PlayerPedPosition.X == 1f,
                "later host mutation does not rewrite the delivered clone");
            _cbSnapshot = ValidSnapshot();
            _cbGetReason = null;
            _cbSetWantedReason = "discard on ok";
            Assert(proxy.SetWantedLevel(4, out reason) == NativeCallStatus.Ok && reason == null,
                "proxy SetWantedLevel Ok with null reason");
            _cbSetWantedReason = null;
            Assert(_cbLastWanted == 4 && _cbSetWantedCalls == 1, "proxy SetWantedLevel forwarded once");
            Assert(proxy.SetTimeScale(0.25f, out reason) == NativeCallStatus.Ok,
                "proxy SetTimeScale Ok");
            Assert(_cbLastTimeScale == 0.25f && _cbSetTimeScaleCalls == 1,
                "proxy SetTimeScale forwarded once");

            // Invalid arguments never enter the host callback.
            Assert(proxy.SetWantedLevel(7, out reason) == NativeCallStatus.InvalidArgument
                && reason == PlayerServiceReasons.InvalidWantedLevel
                && _cbSetWantedCalls == 1, "proxy rejects wanted 7 locally");
            Assert(proxy.SetWantedLevel(-1, out reason) == NativeCallStatus.InvalidArgument
                && _cbSetWantedCalls == 1, "proxy rejects wanted -1 locally");
            Assert(proxy.SetTimeScale(float.NaN, out reason) == NativeCallStatus.InvalidArgument
                && reason == PlayerServiceReasons.InvalidTimeScale
                && _cbSetTimeScaleCalls == 1, "proxy rejects NaN time scale locally");
            Assert(proxy.SetTimeScale(-1f, out reason) == NativeCallStatus.InvalidArgument
                && _cbSetTimeScaleCalls == 1, "proxy rejects negative time scale locally");

            // Non-Ok passthrough discards any payload.
            _cbGetStatus = NativeCallStatus.NotReady;
            _cbGetReason = "synthetic not ready";
            Assert(proxy.GetPlayerSnapshot(out snapshot, out reason) == NativeCallStatus.NotReady
                && snapshot == null && reason == "synthetic not ready",
                "proxy non-Ok passthrough discards payload");

            // Empty and null refusal reasons fall back to the exact string.
            _cbGetReason = "";
            Assert(proxy.GetPlayerSnapshot(out snapshot, out reason) == NativeCallStatus.NotReady
                && snapshot == null
                && reason == "The host player callback refused the operation without supplying a reason.",
                "proxy empty refusal reason falls back");
            _cbGetReason = null;
            Assert(proxy.GetPlayerSnapshot(out snapshot, out reason) == NativeCallStatus.NotReady
                && snapshot == null
                && reason == "The host player callback refused the operation without supplying a reason.",
                "proxy null refusal reason falls back");
            _cbGetStatus = NativeCallStatus.Ok;
            _cbGetReason = null;

            _cbSetWantedStatus = NativeCallStatus.NotReady;
            _cbSetWantedReason = "";
            Assert(proxy.SetWantedLevel(2, out reason) == NativeCallStatus.NotReady
                && reason == "The host player callback refused the operation without supplying a reason.",
                "proxy mutation empty refusal reason falls back");
            _cbSetWantedStatus = NativeCallStatus.Ok;
            _cbSetWantedReason = null;

            // Unknown status becomes BadState with no payload.
            _cbGetStatus = (NativeCallStatus)999;
            Assert(proxy.GetPlayerSnapshot(out snapshot, out reason) == NativeCallStatus.BadState
                && snapshot == null
                && reason == "The host player callback returned an unknown NativeCallStatus.",
                "proxy unknown snapshot status becomes BadState");
            _cbGetStatus = NativeCallStatus.Ok;

            // Ok with a null snapshot is malformed host output.
            _cbSnapshot = null;
            Assert(proxy.GetPlayerSnapshot(out snapshot, out reason) == NativeCallStatus.BadState
                && snapshot == null
                && reason == "The host player callback returned Ok with a null player snapshot.",
                "proxy Ok null snapshot becomes BadState");
            _cbSnapshot = ValidSnapshot();

            // Throwing callbacks become Fault.
            _cbThrowOnGet = true;
            Assert(proxy.GetPlayerSnapshot(out snapshot, out reason) == NativeCallStatus.Fault
                && snapshot == null && reason == "The host player callback faulted.",
                "proxy throwing snapshot callback becomes Fault");
            _cbThrowOnGet = false;
            _cbThrowOnSetTimeScale = true;
            Assert(proxy.SetTimeScale(1f, out reason) == NativeCallStatus.Fault
                && reason == "The host player callback faulted.",
                "proxy throwing mutation callback becomes Fault");
            _cbThrowOnSetTimeScale = false;

            // Null callbacks: each operation Unsupported, nothing invented.
            PlayerServiceProxy bare = new PlayerServiceProxy(null, null, null);
            Assert(bare.GetPlayerSnapshot(out snapshot, out reason) == NativeCallStatus.Unsupported
                && snapshot == null && reason == PlayerServiceReasons.ServiceUnavailable,
                "proxy null snapshot callback Unsupported");
            Assert(bare.SetWantedLevel(1, out reason) == NativeCallStatus.Unsupported
                && reason == PlayerServiceReasons.ServiceUnavailable,
                "proxy null wanted callback Unsupported");
            Assert(bare.SetTimeScale(1f, out reason) == NativeCallStatus.Unsupported
                && reason == PlayerServiceReasons.ServiceUnavailable,
                "proxy null time callback Unsupported");
        }

        private static void FrameServiceProxyBehavior()
        {
            ResetFrameCallbacks();
            FrameSnapshotCallback get = FrameGetCallback;
            FrameServiceProxy proxy = new FrameServiceProxy(get);

            FrameSnapshotV1 snapshot;
            string reason;
            _cbFrameReason = "discard on ok";
            Assert(proxy.GetFrameSnapshot(out snapshot, out reason) == NativeCallStatus.Ok,
                "proxy frame Ok");
            Assert(reason == null, "proxy frame Ok reason is null even when the callback supplied one");
            Assert(!object.ReferenceEquals(snapshot, _cbFrameSnapshot),
                "proxy frame returns a clone, not the host-owned instance");
            Assert(snapshot.IsPaused && snapshot.GameTimeMilliseconds == 123456u
                && snapshot.TickCount == 789UL, "proxy frame clone carries the observed fields");
            _cbFrameSnapshot.IsPaused = false;
            _cbFrameSnapshot.GameTimeMilliseconds = 1u;
            Assert(snapshot.IsPaused && snapshot.GameTimeMilliseconds == 123456u,
                "later host mutation does not rewrite the delivered frame clone");
            _cbFrameSnapshot = ValidFrame();
            _cbFrameReason = null;
            Assert(_cbFrameCalls == 1, "proxy frame forwarded once");

            _cbFrameStatus = NativeCallStatus.NotReady;
            _cbFrameReason = "synthetic frame not ready";
            Assert(proxy.GetFrameSnapshot(out snapshot, out reason) == NativeCallStatus.NotReady
                && snapshot == null && reason == "synthetic frame not ready",
                "proxy frame non-Ok passthrough discards payload");

            _cbFrameReason = "";
            Assert(proxy.GetFrameSnapshot(out snapshot, out reason) == NativeCallStatus.NotReady
                && snapshot == null
                && reason == "The host frame callback refused the operation without supplying a reason.",
                "proxy frame empty refusal reason falls back");
            _cbFrameReason = null;
            Assert(proxy.GetFrameSnapshot(out snapshot, out reason) == NativeCallStatus.NotReady
                && snapshot == null
                && reason == "The host frame callback refused the operation without supplying a reason.",
                "proxy frame null refusal reason falls back");
            _cbFrameStatus = NativeCallStatus.Ok;
            _cbFrameReason = null;

            _cbFrameStatus = (NativeCallStatus)999;
            Assert(proxy.GetFrameSnapshot(out snapshot, out reason) == NativeCallStatus.BadState
                && snapshot == null
                && reason == "The host frame callback returned an unknown NativeCallStatus.",
                "proxy frame unknown status becomes BadState");
            _cbFrameStatus = NativeCallStatus.Ok;

            _cbFrameSnapshot = null;
            Assert(proxy.GetFrameSnapshot(out snapshot, out reason) == NativeCallStatus.BadState
                && snapshot == null
                && reason == "The host frame callback returned Ok with a null frame snapshot.",
                "proxy frame Ok null snapshot becomes BadState");
            _cbFrameSnapshot = ValidFrame();

            _cbThrowOnFrame = true;
            Assert(proxy.GetFrameSnapshot(out snapshot, out reason) == NativeCallStatus.Fault
                && snapshot == null && reason == "The host frame callback faulted.",
                "proxy frame throwing callback becomes Fault");
            _cbThrowOnFrame = false;

            FrameServiceProxy bare = new FrameServiceProxy(null);
            Assert(bare.GetFrameSnapshot(out snapshot, out reason) == NativeCallStatus.Unsupported
                && snapshot == null && reason == FrameServiceReasons.ServiceUnavailable,
                "proxy frame null callback Unsupported");
        }
    }
}
