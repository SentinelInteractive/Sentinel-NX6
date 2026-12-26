using System;
using System.Collections.Generic;
using System.Globalization;
using System.Runtime.InteropServices;
using System.Text.RegularExpressions;
using Sentinel.Managed.Bootstrap;
using Sentinel.Managed.Contract;
using Sentinel.Managed.Controls;
using Rage.Native;

namespace Sentinel.Tests
{
    public static class NightPlayerObservationTests
    {
        private static int assertions;
        private static void Assert(bool value, string message)
        {
            assertions++;
            if (!value) throw new InvalidOperationException(message);
        }

        public static int Main()
        {
            Action[] tests = { CoherentCopiesAndUnsupportedStatistics, StatusDistinctions,
                RejectMalformedWords, ExactOptInAndPendingFrame, LateTransportDelivery,
                ReloadAndChildUnload, BoundedSampleStates, LateChildDelivery, DelayedTransportIsNotFresh };
            int failed = 0;
            foreach (Action test in tests)
            {
                try { test(); Console.WriteLine("PASS " + test.Method.Name); }
                catch (Exception error) { failed++; Console.WriteLine("FAIL " + test.Method.Name + " " + error); }
            }
            Console.WriteLine("NightPlayerObservationTests tests=" + tests.Length + " passed="
                + (tests.Length - failed) + " failed=" + failed + " assertions=" + assertions);
            return failed == 0 ? 0 : 1;
        }

        private sealed class Frames : MarshalByRefObject, INativeReadOnlyV1
        {
            public ulong Time { get { return 999; } }
            public ulong FrameCount { get { return 42; } }
            public double FrameTime { get { return 0.25; } }
        }

        private sealed class Log : MarshalByRefObject, ILogSinkV1
        {
            internal readonly List<string> Lines = new List<string>();
            public void Write(string text) { Lines.Add(text); }
        }

        private sealed class Feed : MarshalByRefObject, IFacadeNativeCallbackV1
        {
            internal int Status;
            internal int Calls;
            internal Action<ulong[]> Mutate;
            internal ulong Sequence = 2;
            internal ulong Frame = 77;
            public int Invoke(uint operation, ulong[] words, byte[] payload, out ulong[] result)
            {
                Assert(operation == 40, "only a read-only observation operation is sent");
                Assert(payload == null, "no payload");
                Calls++;
                result = new ulong[16];
                result[0] = 1; result[1] = Sequence; result[2] = Frame; result[3] = 23;
                result[4] = 0xfedcba9876543210UL;
                result[5] = FacadeWordCodec.FloatToBits(13); result[6] = FacadeWordCodec.FloatToBits(24);
                result[7] = FacadeWordCodec.FloatToBits(30); result[8] = FacadeWordCodec.FloatToBits(54);
                result[9] = 250; result[15] = words[15];
                if (Mutate != null) Mutate(result);
                return Status;
            }
            public int InvokeCleanup(uint operation, ulong[] words, byte[] payload, out ulong[] result)
            { result = null; throw new InvalidOperationException("observation cannot request cleanup"); }
        }

        private sealed class TestDeliveryClock : IPlayerObservationDeliveryTimerFactory
        {
            internal ulong Now;

            public IPlayerObservationDeliveryTimer StartNew()
            {
                return new TestDeliveryTimer(this, Now);
            }

            private sealed class TestDeliveryTimer : IPlayerObservationDeliveryTimer
            {
                private readonly TestDeliveryClock _clock;
                private readonly ulong _startedAt;

                internal TestDeliveryTimer(TestDeliveryClock clock, ulong startedAt)
                {
                    _clock = clock;
                    _startedAt = startedAt;
                }

                public ulong ElapsedMilliseconds { get { return _clock.Now - _startedAt; } }
                public void Stop() { }
            }
        }

        private static PlayerServiceProxy Service(Feed feed, ulong generation,
            IPlayerObservationDeliveryTimerFactory timerFactory = null)
        {
            ResidentPlayerObservationSource source = timerFactory == null
                ? new ResidentPlayerObservationSource(feed, generation)
                : new ResidentPlayerObservationSource(feed, generation, timerFactory);
            return new PlayerServiceProxy(source.Read, null, null);
        }

        private static void Refuses(Action action, NativeCallStatus expected)
        {
            try { action(); }
            catch (NativeCallException error)
            { Assert(error.Status == expected && !error.MayHaveStarted, "exact read-only refusal " + expected); return; }
            throw new InvalidOperationException("missing refusal " + expected);
        }

        private static void CoherentCopiesAndUnsupportedStatistics()
        {
            Feed feed = new Feed();
            TestDeliveryClock clock = new TestDeliveryClock();
            feed.Mutate = delegate { clock.Now += 7; };
            PlayerServiceProxy service = Service(feed, 91, clock);
            FacadeServiceProviderProxy provider = new FacadeServiceProviderProxy(new Frames(), service);
            using (Rage.LocalCompatibility.Enter(new Sentinel.PluginContext(null, provider)))
            {
                PlayerSnapshotV1 first = Rage.Game.GetPlayerObservation();
                Assert(feed.Calls == 1, "one callback per observation");
                Assert(first.ObservationSequence == 2, "sequence copied from observation");
                Assert(first.ObservationFrame == 77, "export frame copied from observation");
                Assert(first.ObservationAgeMilliseconds == 30, "seven milliseconds of transport are included in age");
                Assert(first.ObservationGeneration == 91, "generation copied from provider");
                Assert(first.SupportedFields == 3 && first.PlayerPedPosition.X == 13
                    && first.PlayerPedHeadingDegrees == 54 && first.ObservedHealth == 250, "supported fields copied");
                first.PlayerPedPosition = new WorldPositionV1(999, 0, 0);
                Assert(Rage.Game.GetPlayerObservation().PlayerPedPosition.X == 13, "caller mutation cannot change host");
                Refuses(delegate { GC.KeepAlive(Rage.Game.Player); }, NativeCallStatus.Unsupported);
                Refuses(delegate { GC.KeepAlive(Rage.Game.TimeScale); }, NativeCallStatus.Unsupported);
                Refuses(delegate { GC.KeepAlive(Rage.Game.MaxWantedLevel); }, NativeCallStatus.Unsupported);
                Refuses(delegate { GC.KeepAlive(Rage.Game.PlayerPedId); }, NativeCallStatus.Unsupported);
                string reason;
                Assert(service.SetWantedLevel(2, out reason) == NativeCallStatus.Unsupported, "no wanted setter");
                Assert(service.SetTimeScale(1, out reason) == NativeCallStatus.Unsupported, "no time-scale setter");
            }
            ExactMaximumAgeAndOverLimitRefusal();
        }

        private static void StatusDistinctions()
        {
            Feed feed = new Feed();
            PlayerServiceProxy service = Service(feed, 91);
            PlayerSnapshotV1 snapshot;
            string reason;
            NativeCallStatus[] statuses = { NativeCallStatus.NotReady, NativeCallStatus.NotFound,
                NativeCallStatus.StaleRequest, NativeCallStatus.Unsupported };
            string[] reasons = { PlayerServiceReasons.ObservationNotReady, PlayerServiceReasons.NoPlayer,
                PlayerServiceReasons.StaleGeneration, PlayerServiceReasons.ServiceUnavailable };
            for (int i = 0; i < statuses.Length; i++)
            {
                feed.Status = (int)statuses[i];
                Assert(service.GetPlayerSnapshot(out snapshot, out reason) == statuses[i]
                    && snapshot == null && reason == reasons[i], "distinct status " + statuses[i]);
            }
            feed.Status = -987;
            Assert(service.GetPlayerSnapshot(out snapshot, out reason) == NativeCallStatus.BadState
                && snapshot == null, "unknown status refused");
            using (Rage.LocalCompatibility.Enter(new Sentinel.PluginContext(null, new Frames())))
                Refuses(delegate { Rage.Game.GetPlayerObservation(); }, NativeCallStatus.Unsupported);
        }

        private static void RejectMalformedWords()
        {
            Feed feed = new Feed();
            PlayerServiceProxy service = Service(feed, 91);
            Action<ulong[]>[] mutations = {
                w => w[0] = 2, w => w[1] = 0, w => w[3] = 1001, w => w[4] = 0,
                w => w[5] = 1UL << 32, w => w[6] = FacadeWordCodec.FloatToBits(float.NaN),
                w => w[8] = FacadeWordCodec.FloatToBits(float.PositiveInfinity),
                w => w[9] = uint.MaxValue, w => w[10] = 1, w => w[15] = 92 };
            foreach (Action<ulong[]> mutation in mutations)
            {
                feed.Mutate = mutation;
                PlayerSnapshotV1 snapshot; string reason;
                Assert(service.GetPlayerSnapshot(out snapshot, out reason) == NativeCallStatus.BadState
                    && snapshot == null, "malformed observation discarded");
            }
        }

        private static void ExactMaximumAgeAndOverLimitRefusal()
        {
            TestDeliveryClock exactClock = new TestDeliveryClock();
            Feed exactFeed = new Feed();
            exactFeed.Mutate = delegate(ulong[] words) {
                words[3] = PlayerObservationFields.MaximumAgeMilliseconds;
            };
            PlayerSnapshotV1 snapshot; string reason;
            Assert(Service(exactFeed, 91, exactClock).GetPlayerSnapshot(out snapshot, out reason)
                == NativeCallStatus.Ok, "an observation at the exact maximum age is accepted");
            Assert(snapshot != null && snapshot.ObservationAgeMilliseconds == PlayerObservationFields.MaximumAgeMilliseconds,
                "exact maximum age is preserved");

            TestDeliveryClock overLimitClock = new TestDeliveryClock();
            Feed overLimitFeed = new Feed();
            overLimitFeed.Mutate = delegate(ulong[] words) {
                words[3] = PlayerObservationFields.MaximumAgeMilliseconds;
                overLimitClock.Now++;
            };
            Assert(Service(overLimitFeed, 91, overLimitClock).GetPlayerSnapshot(out snapshot, out reason)
                == NativeCallStatus.NotReady, "positive transport beyond the maximum is refused");
            Assert(snapshot == null && reason == PlayerServiceReasons.ObservationNotReady,
                "over-limit observation exposes no snapshot");
        }

        private static void ExactOptInAndPendingFrame()
        {
            string saved = Environment.GetEnvironmentVariable("SENTINEL_PLAYER_OBSERVATIONS");
            try
            {
                foreach (string value in new string[] { null, "0", "true", " 1", "1 ", "1" })
                {
                    Environment.SetEnvironmentVariable("SENTINEL_PLAYER_OBSERVATIONS", value);
                    Feed feed = new Feed();
                    ResidentFacadeServices bundle = new ResidentFacadeServices(new Frames(), feed, null, 91);
                    PlayerSnapshotV1 snapshot; FrameSnapshotV1 frame; string reason;
                    NativeCallStatus status = bundle.PlayerService.GetPlayerSnapshot(out snapshot, out reason);
                    Assert(status == (value == "1" ? NativeCallStatus.Ok : NativeCallStatus.NotReady), "exact opt-in");
                    Assert(feed.Calls == (value == "1" ? 1 : 0), "disabled path sends no observation traffic");
                    Assert(bundle.FrameService.GetFrameSnapshot(out frame, out reason) == NativeCallStatus.NotReady
                        && frame == null && reason == FrameServiceReasons.PendingHost, "frame clock remains pending");
                    Assert(bundle.FrameCount == 42 && bundle.Time == 999, "synthetic counters are unchanged");
                }
            }
            finally { Environment.SetEnvironmentVariable("SENTINEL_PLAYER_OBSERVATIONS", saved); }
        }

        private sealed class NativeFeed : IDisposable
        {
            private readonly IntPtr table = Marshal.AllocHGlobal(288);
            private readonly FacadeCallbackV1Delegate callback;
            internal Action During;
            internal int Calls;
            internal ulong LastOwner;
            internal readonly HostFacadeCallbacks Captured;
            internal NativeFeed()
            {
                callback = delegate(IntPtr context, uint operation, IntPtr words, uint count, IntPtr payload, uint length) {
                    Calls++;
                    LastOwner = unchecked((ulong)Marshal.ReadInt64(words, 120));
                    if (During != null) During();
                    return 0;
                };
                for (int i = 0; i < 288; i++) Marshal.WriteByte(table, i, 0);
                Marshal.WriteInt32(table, 264, 1); Marshal.WriteInt32(table, 268, 288);
                Marshal.WriteIntPtr(table, 280, Marshal.GetFunctionPointerForDelegate(callback));
                Assert(HostFacadeCallbacks.TryCapture(table, 288, out Captured), "native callback captured");
            }
            public void Dispose() { GC.KeepAlive(callback); Marshal.FreeHGlobal(table); }
        }

        private static void LateTransportDelivery()
        {
            using (NativeFeed native = new NativeFeed())
            {
                ResidentFacadeCallbackProxy transport = new ResidentFacadeCallbackProxy(native.Captured, 91);
                native.During = transport.Close;
                ulong[] result;
                Assert(transport.Invoke(40, new ulong[16], null, out result) == (int)NativeCallStatus.StaleRequest,
                    "late success is refused after close");
                Assert(Array.TrueForAll(result, w => w == 0) && transport.IsIdle, "late result cleared and drained");
                int before = native.Calls;
                Assert(transport.Invoke(40, new ulong[16], null, out result) == (int)NativeCallStatus.StaleRequest
                    && native.Calls == before, "retained generation cannot call host");
            }
        }

        private static void ReloadAndChildUnload()
        {
            using (NativeFeed native = new NativeFeed())
            {
                ResidentFacadeCallbackProxy old = new ResidentFacadeCallbackProxy(native.Captured, 91);
                old.Close();
                ResidentFacadeCallbackProxy replacement = new ResidentFacadeCallbackProxy(native.Captured, 92);
                ulong[] result;
                Assert(replacement.Invoke(40, new ulong[16], null, out result) == 0 && native.LastOwner == 92,
                    "replacement stamps its own generation");
                Assert(old.Invoke(40, new ulong[16], null, out result) == (int)NativeCallStatus.StaleRequest,
                    "replacement does not revive old generation");
            }
            ChildLoader child = new ChildLoader();
            Feed feed = new Feed();
            ChildPlayerServiceProxy wrapper = new ChildPlayerServiceProxy(child, Service(feed, 91));
            ulong attempts; string reason; PlayerSnapshotV1 snapshot;
            Assert(child.TryCleanup(1000, out attempts, out reason) == 0, "child cleanup completes");
            Assert(wrapper.GetPlayerSnapshot(out snapshot, out reason) != NativeCallStatus.Ok
                && snapshot == null && feed.Calls == 0, "unloaded child refuses retained service");
        }

        private static void LateChildDelivery()
        {
            ChildLoader child = new ChildLoader(); Feed feed = new Feed();
            feed.Mutate = delegate(ulong[] words) {
                ulong attempts; string reason;
                Assert(child.TryCleanup(0, out attempts, out reason) == 4,
                    "cleanup retains while read is active");
            };
            ChildPlayerServiceProxy wrapper = new ChildPlayerServiceProxy(child, Service(feed, 91));
            PlayerSnapshotV1 snapshot; string observedReason;
            Assert(wrapper.GetPlayerSnapshot(out snapshot, out observedReason) == NativeCallStatus.StaleRequest
                && snapshot == null, "late child result is discarded after cleanup admission closes");
            ulong cleanup; string error;
            Assert(child.TryCleanup(1000, out cleanup, out error) == 0, "late child call drains");
        }

        private static void DelayedTransportIsNotFresh()
        {
            Feed feed = new Feed();
            feed.Mutate = delegate(ulong[] words) { System.Threading.Thread.Sleep(1100); };
            PlayerSnapshotV1 snapshot; string reason;
            Assert(Service(feed, 91).GetPlayerSnapshot(out snapshot, out reason) == NativeCallStatus.NotReady
                && snapshot == null && reason == PlayerServiceReasons.ObservationNotReady,
                "transport time is included in freshness refusal");
        }

        private static void BoundedSampleStates()
        {
            string saved = Environment.GetEnvironmentVariable("SENTINEL_PLAYER_OBSERVATIONS");
            Environment.SetEnvironmentVariable("SENTINEL_PLAYER_OBSERVATIONS", "1");
            try
            {
                Feed feed = new Feed(); Log log = new Log();
                TestDeliveryClock clock = new TestDeliveryClock();
                feed.Mutate = delegate { clock.Now += 7; };
                PlayerObservationSample sample = new PlayerObservationSample();
                using (Rage.LocalCompatibility.Enter(new Sentinel.PluginContext(log, new Frames()))) sample.Tick(log, 1);
                FacadeServiceProviderProxy provider = new FacadeServiceProviderProxy(new Frames(), Service(feed, 91, clock));
                using (Rage.LocalCompatibility.Enter(new Sentinel.PluginContext(log, provider)))
                {
                    feed.Status = (int)NativeCallStatus.NotReady; sample.Tick(log, 121);
                    feed.Status = (int)NativeCallStatus.NotFound; sample.Tick(log, 241);
                    feed.Status = (int)NativeCallStatus.StaleRequest; sample.Tick(log, 361);
                    feed.Status = 0;
                    for (ulong i = 4; i < 20; i++) sample.Tick(log, 1 + 120 * i);
                }
                Assert(log.Lines.Count == 12, "bounded sample attempts");
                Assert(log.Lines[0].Contains("missing-provider") && log.Lines[1].Contains("not-ready")
                    && log.Lines[2].Contains("no-player") && log.Lines[3].Contains("stale-generation"), "distinct sample states");
                Match ageToken = Regex.Match(log.Lines[4], @"(?:^|\s)age_ms=(\d+)(?=\s|$)");
                ulong parsedAge;
                Assert(ageToken.Success && ulong.TryParse(ageToken.Groups[1].Value,
                    NumberStyles.None, CultureInfo.InvariantCulture, out parsedAge) && parsedAge == 30,
                    "sample reports the exact parsed age token including transport time");
                Assert(log.Lines[4].Contains("supported=pose,health") && log.Lines[4].Contains("export_frame=77"),
                    "sample reports supported fields and export frame");
            }
            finally { Environment.SetEnvironmentVariable("SENTINEL_PLAYER_OBSERVATIONS", saved); }
        }
    }
}
