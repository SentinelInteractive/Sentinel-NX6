// Built-assembly fixture: test source only; references Contract, PluginApi,
// Rage and TickFiberFixture. The parent harness builds/runs it after the
// TickFiberFixture implementation. This file is intentionally offline and
// never launches a game/title or touches the network, GPU, or sentinel.
//
// Intended fixture protocol (parsed by fields, not exact whole lines):
//   prefix "tick-fiber-fixture "; one load; buffered fiber transitions
//   flushed/stamped by OnTick (phase=advance) or by the originating
//   control/unload callback (phase=stop/unload); control wake/stop lines;
//   heartbeats at delivered 1,120,240,... capped at 180 plus one
//   heartbeat_suppressed; one unload line; no service use and no logs
//   from fiber threads.
using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Reflection;
using System.Text;
using System.Threading;
using Sentinel;
using Sentinel.Managed.Contract;
using Sentinel.Managed.TickFiberFixture;

namespace Sentinel.Managed.Tests
{
    internal static class TickFiberFixtureRoutingTests
    {
        private static int _assertions;
        private static int _callbackTid;

        public static int Main()
        {
            _callbackTid = Thread.CurrentThread.ManagedThreadId;
            try
            {
                Identity();
                GappedIndexesWakeStopAndAProgress();
                FrozenDeltaAndHugeParkedDelta();
                EarlyUnloadDuringTimedWait();
                UnloadBeforeFirstTickHasNoBodies();
                IdempotentUnloadAndPostUnloadTicks();
                NullAndThrowingLogSurvive();
                LogBudgetLongRun();
                System.Console.WriteLine(
                    "PASS tick fiber fixture routing ({0} assertions)", _assertions);
                return 0;
            }
            catch (Exception ex)
            {
                System.Console.Error.WriteLine("FAIL tick fiber fixture routing: " + ex);
                return 1;
            }
        }

        private static void Identity()
        {
            Assert(typeof(TickFiberFixturePlugin).Assembly.GetName().Name
                == "Sentinel.Managed.TickFiberFixture", "wrong fixture assembly");
            Assert(typeof(TickFiberFixturePlugin).IsPublic
                && typeof(TickFiberFixturePlugin).IsSealed, "fixture type must be public sealed");
            Assert(typeof(Rage.Plugin).IsAssignableFrom(typeof(TickFiberFixturePlugin)),
                "fixture does not derive from Rage.Plugin");
            Assert(typeof(IManagedProgramV1).IsAssignableFrom(typeof(TickFiberFixturePlugin)),
                "fixture is not IManagedProgramV1 through the Rage/plugin base");
            Assert(typeof(TickFiberFixturePlugin).GetConstructor(Type.EmptyTypes) != null,
                "fixture has no public parameterless constructor");
            Assert(TickFiberFixturePlugin.HeartbeatTickInterval == 120UL,
                "HeartbeatTickInterval changed");
            Assert(TickFiberFixturePlugin.MaximumHeartbeatLines == 180,
                "MaximumHeartbeatLines changed");
            Assert(TickFiberFixturePlugin.ShortWaitMilliseconds == 25,
                "ShortWaitMilliseconds changed");
            Assert(TickFiberFixturePlugin.MaximumDiagnosticBytes == 60000,
                "MaximumDiagnosticBytes changed");
            string location = typeof(TickFiberFixturePlugin).Assembly.Location;
            Assert(location != null && location.Length > 0, "fixture assembly has no location");
            string sidecar = Path.ChangeExtension(location, ".entry");
            Assert(File.Exists(sidecar), "missing TickFiberFixture .entry sidecar");
            Assert(File.ReadAllText(sidecar).Trim()
                == "Sentinel.Managed.TickFiberFixture.TickFiberFixturePlugin",
                "sidecar entry type name mismatch");
            AssertOverride("OnLoad", new Type[] { typeof(PluginContext) });
            AssertOverride("OnTick", new Type[] { typeof(Tick) });
            AssertOverride("OnUnload", Type.EmptyTypes);
        }

        private static void AssertOverride(string name, Type[] args)
        {
            MethodInfo method = typeof(TickFiberFixturePlugin).GetMethod(name, args);
            Assert(method != null
                && method.DeclaringType == typeof(TickFiberFixturePlugin),
                name + " must be overridden by TickFiberFixturePlugin");
        }

        // Indexes jump by 100. Delivered is never the index: 100/1, 200/2...
        // First delta is frozen, so the 25ms wait expires on the third
        // following 10ms tick (delivered 4, cumulative 30ms), then parks.
        private static void GappedIndexesWakeStopAndAProgress()
        {
            FakeLog log = new FakeLog(); Hostiles hostile = new Hostiles();
            WithLoaded(hostile.Context(log), delegate(TickFiberFixturePlugin plugin, IManagedProgramV1 host)
            {
                Tick(host, 100, 0.0, 1);
                List<ParsedLine> lines = Parse(log); AssertLoad(lines);
                ParsedLine a = Trans(lines, "advance", "A", "yielding", 1);
                AssertU(a, "index", 100); AssertU(a, "delivered", 1);
                ParsedLine b = Trans(lines, "advance", "B", "timed_wait", 1);
                AssertU(b, "index", 100); AssertU(b, "delivered", 1);
                AssertElapsed(b, 0.0, 0.0);
                AssertHeartbeat(HeartbeatAt(lines, 1), 100, 1, 0.0, 1, 1, "timed_wait", 0, 0, 0.0, 0.0);
                AssertTransitionShape(lines); AssertCallbackLogs(log);

                Tick(host, 200, 0.01, 2); Tick(host, 300, 0.01, 3);
                lines = Parse(log);
                Assert(CountFiber(lines, "B") == 1, "B left timed_wait before 25ms elapsed");
                Assert(Count(lines, "heartbeat", null) == 1, "unexpected early heartbeat");

                Tick(host, 400, 0.01, 4);
                lines = Parse(log);
                ParsedLine parked = Trans(lines, "advance", "B", "parked", 2);
                AssertU(parked, "index", 400); AssertU(parked, "delivered", 4);
                AssertParkedWait(parked, 0.03);
                Assert(Count(lines, "control", null) == 0,
                    "wake issued in the same tick that first observed parked");

                Tick(host, 500, 0.01, 5);
                lines = Parse(log);
                ParsedLine wake = One(lines, "control",
                    delegate(ParsedLine l) { return F(l, "action") == "wake"; }, "wake control");
                AssertU(wake, "index", 500); AssertU(wake, "delivered", 5);
                AssertLong(wake, "tid", _callbackTid); AssertLong(wake, "b_slices", 2);
                Assert(CountMatching(lines, delegate(ParsedLine l)
                { return F(l, "fiber") == "B" && F(l, "slices") == "3"; }) == 0,
                    "B resumed during the wake-issuing tick");

                Tick(host, 600, 0.01, 6);
                lines = Parse(log);
                ParsedLine stopWait = Trans(lines, "advance", "B", "stop_wait", 3);
                AssertU(stopWait, "index", 600); AssertU(stopWait, "delivered", 6);
                ParsedLine bStopped = Trans(lines, "stop", "B", "stopped", 3);
                AssertU(bStopped, "index", 600); AssertU(bStopped, "delivered", 6);
                ParsedLine stop = One(lines, "control",
                    delegate(ParsedLine l) { return F(l, "action") == "stop"; }, "stop control");
                AssertU(stop, "index", 600); AssertU(stop, "delivered", 6);
                AssertLong(stop, "tid", _callbackTid); AssertLong(stop, "b_slices", 3);
                AssertBool(stop, "b_alive", false);
                Assert(CountFiberState(lines, "A", "stopped") == 0, "A stopped when only B stopped");

                for (ulong delivered = 7; delivered <= 120; delivered++)
                    Tick(host, delivered * 100UL, 0.01, delivered);
                lines = Parse(log);
                AssertHeartbeat(HeartbeatAt(lines, 120), 12000, 120, 0.01, 120, 3, "stopped", 1, 1, 1.19, 30.0);
                Assert(Count(lines, "heartbeat", null) == 2, "heartbeat cadence 1/120 broken");

                host.OnUnload();
                lines = Parse(log);
                AssertUnload(lines, 12000, 120, 120, 3, 1, 1, "stopped", 1, 1, 2, false, 1.19, 30.0);
                AssertAdvanceStamps(lines, 100);
                ParsedLine aStopped = Trans(lines, "unload", "A", "stopped", 120);
                AssertU(aStopped, "last_index", 12000); AssertU(aStopped, "delivered", 120);
                Assert(F(aStopped, "index") == null, "unload-finally claimed a current index");
                Assert(CountFiberState(lines, "A", "yielding") == 1, "A yielding transition repeated");
                Assert(CountFiberState(lines, "B", "stopped") == 1, "B finally did not run exactly once");
                AssertTransitionShape(lines); AssertCallbackLogs(log);
            });
            hostile.AssertZero();
        }

        // Zero deltas contribute no tick-clock time. After B parks, a
        // 3600s delta in the Advance before the wake callback still does
        // not resume the indefinite Wait; it resumes on the next tick.
        private static void FrozenDeltaAndHugeParkedDelta()
        {
            FakeLog log = new FakeLog(); Hostiles hostile = new Hostiles();
            WithLoaded(hostile.Context(log), delegate(TickFiberFixturePlugin plugin, IManagedProgramV1 host)
            {
                Tick(host, 1, 0.0, 1); Tick(host, 2, 0.0, 2); Tick(host, 3, 0.0, 3);
                Tick(host, 4, 0.01, 4); Tick(host, 5, 0.01, 5);
                List<ParsedLine> lines = Parse(log);
                Assert(CountFiberState(lines, "B", "timed_wait") == 1
                    && CountFiberState(lines, "B", "parked") == 0,
                    "frozen/incomplete 20ms expired the 25ms wait");

                Tick(host, 6, 0.01, 6);
                lines = Parse(log);
                ParsedLine parked = Trans(lines, "advance", "B", "parked", 2);
                AssertParkedWait(parked, 0.03);
                Assert(Count(lines, "control", null) == 0, "early wake after parked");

                Tick(host, 7, 3600.0, 7);
                lines = Parse(log);
                Assert(CountMatching(lines, delegate(ParsedLine l)
                { return F(l, "fiber") == "B" && F(l, "slices") == "3"; }) == 0,
                    "indefinite Wait expired on a huge delta");
                ParsedLine wake = One(lines, "control",
                    delegate(ParsedLine l) { return F(l, "action") == "wake"; }, "huge-delta wake");
                AssertU(wake, "delivered", 7); AssertLong(wake, "b_slices", 2);

                Tick(host, 8, 0.01, 8);
                lines = Parse(log);
                Trans(lines, "advance", "B", "stop_wait", 3);
                Trans(lines, "stop", "B", "stopped", 3);
                Assert(CountFiberState(lines, "B", "stopped") == 1, "B finally count after stop");

                host.OnUnload();
                lines = Parse(log);
                AssertUnload(lines, 8, 8, 8, 3, 1, 1, "stopped", 1, 1, 1, false, 3600.04, 30.0);
                AssertTransitionShape(lines); AssertCallbackLogs(log);
            });
            hostile.AssertZero();
        }

        private static void EarlyUnloadDuringTimedWait()
        {
            FakeLog log = new FakeLog(); Hostiles hostile = new Hostiles();
            WithLoaded(hostile.Context(log), delegate(TickFiberFixturePlugin plugin, IManagedProgramV1 host)
            {
                Tick(host, 10, 0.01, 1); Tick(host, 20, 0.01, 2);
                host.OnUnload();
                List<ParsedLine> lines = Parse(log); AssertLoad(lines);
                AssertUnload(lines, 20, 2, 2, 1, 1, 1, "stopped", 0, 0, 1, false, 0.02, 0.0);
                ParsedLine aStopped = Trans(lines, "unload", "A", "stopped", 2);
                ParsedLine bStopped = Trans(lines, "unload", "B", "stopped", 1);
                AssertU(aStopped, "last_index", 20); AssertU(bStopped, "last_index", 20);
                Assert(F(aStopped, "index") == null && F(bStopped, "index") == null,
                    "unload-finally claimed a current index");
                Assert(Count(lines, "control", null) == 0, "control line on early unload");
                AssertTransitionShape(lines); AssertCallbackLogs(log);
            });
            hostile.AssertZero();
        }

        private static void UnloadBeforeFirstTickHasNoBodies()
        {
            FakeLog log = new FakeLog(); Hostiles hostile = new Hostiles();
            WithLoaded(hostile.Context(log), delegate(TickFiberFixturePlugin plugin, IManagedProgramV1 host)
            {
                host.OnUnload();
                List<ParsedLine> lines = Parse(log);
                Assert(lines.Count == 2, "no-tick unload should have only load+unload lines");
                AssertLoad(lines);
                AssertUnload(lines, 0, 0, 0, 0, 0, 0, "not_started", 0, 0, 0, false, 0.0, 0.0);
                Assert(Count(lines, "transition", null) == 0, "unstarted body emitted a transition");
                AssertTransitionShape(lines); AssertCallbackLogs(log);
            });
            hostile.AssertZero();
        }

        private static void IdempotentUnloadAndPostUnloadTicks()
        {
            FakeLog log = new FakeLog(); Hostiles hostile = new Hostiles();
            WithLoaded(hostile.Context(log), delegate(TickFiberFixturePlugin plugin, IManagedProgramV1 host)
            {
                Tick(host, 77, 0.0, 1);
                host.OnUnload();
                List<ParsedLine> lines = Parse(log);
                AssertUnload(lines, 77, 1, 1, 1, 1, 1, "stopped", 0, 0, 1, false, 0.0, 0.0);
                int before = log.Snapshot().Length;
                int threadsBefore = log.ThreadSnapshot().Length;

                host.OnUnload();
                plugin.OnUnload();
                StepResult direct = plugin.OnTick(new Tick(999, 0.01, 0));
                Assert(direct.IsCompleted && direct.Kind == StepResultKind.Completed
                    && direct.Status == ManagedStatus.Completed && direct.TickCount == 1,
                    "direct OnTick after unload must return Completed(delivered)");
                Throws<InvalidOperationException>(
                    delegate { host.OnTick(new TickV1(1000, 0.01, 0)); });
                StepResult afterRejected = plugin.OnTick(new Tick(1001, 0.01, 0));
                Assert(afterRejected.IsCompleted && afterRejected.TickCount == 1,
                    "rejected lifecycle tick changed the final delivered count");
                Assert(log.Snapshot().Length == before, "post-unload call logged");
                Assert(log.ThreadSnapshot().Length == threadsBefore, "post-unload log attempt");
                Assert(Count(Parse(log), "unload", null) == 1, "unload line repeated");
            });
            hostile.AssertZero();
        }

        private static void NullAndThrowingLogSurvive()
        {
            Hostiles nullHostile = new Hostiles();
            WithLoaded(nullHostile.Context(null), delegate(TickFiberFixturePlugin plugin, IManagedProgramV1 host)
            { DriveBasic(host); });
            nullHostile.AssertZero();

            FakeLog throwing = new FakeLog(); throwing.ThrowOnWrite = true;
            Hostiles throwingHostile = new Hostiles();
            WithLoaded(throwingHostile.Context(throwing),
                delegate(TickFiberFixturePlugin plugin, IManagedProgramV1 host) { DriveBasic(host); });
            Assert(throwing.Attempts > 0 && throwing.Attempts <= 191,
                "throwing-log attempts unbounded or lifecycle never reached the log");
            AssertCallbackLogs(throwing);
            throwingHostile.AssertZero();
        }

        // Candidates are delivered 1,120,240,...: #180 is 21480 and the
        // next candidate, 21600, is the sole suppression. A still gains
        // one slice per delivered tick after suppression.
        private static void LogBudgetLongRun()
        {
            FakeLog log = new FakeLog(); Hostiles hostile = new Hostiles();
            WithLoaded(hostile.Context(log), delegate(TickFiberFixturePlugin plugin, IManagedProgramV1 host)
            {
                for (ulong delivered = 1; delivered <= 22000; delivered++)
                    Tick(host, delivered + 5000UL, 0.01, delivered);
            });

            List<ParsedLine> lines = Parse(log); AssertLoad(lines);
            List<ParsedLine> heartbeats = All(lines, "heartbeat");
            Assert(heartbeats.Count == 180, "heartbeat cap must be exactly 180 in the long run");
            for (int i = 0; i < heartbeats.Count; i++)
            {
                ulong expected = i == 0 ? 1UL : 120UL * (ulong)i;
                AssertU(heartbeats[i], "delivered", expected);
                AssertU(heartbeats[i], "index", expected + 5000UL);
                AssertLong(heartbeats[i], "a_slices", (long)expected);
            }
            AssertHeartbeat(heartbeats[0], 5001, 1, 0.01, 1, 1, "timed_wait", 0, 0, 0.01, 0.0);
            AssertHeartbeat(heartbeats[1], 5120, 120, 0.01, 120, 3, "stopped", 1, 1, 1.2, 30.0);
            AssertHeartbeat(heartbeats[heartbeats.Count - 1], 26480, 21480, 0.01,
                21480, 3, "stopped", 1, 1, 214.8, 30.0);

            ParsedLine suppressed = One(lines, "heartbeat_suppressed", null, "suppressed heartbeat");
            AssertU(suppressed, "index", 26600); AssertU(suppressed, "delivered", 21600);
            AssertLong(suppressed, "limit", 180);
            Assert(Count(lines, "transition", null) == 6, "long run emitted unbounded transitions");
            Trans(lines, "advance", "A", "yielding", 1);
            Trans(lines, "advance", "B", "timed_wait", 1);
            ParsedLine parked = Trans(lines, "advance", "B", "parked", 2);
            AssertParkedWait(parked, 0.04);
            Trans(lines, "advance", "B", "stop_wait", 3);
            Trans(lines, "stop", "B", "stopped", 3);
            ParsedLine aStopped = Trans(lines, "unload", "A", "stopped", 22000);
            AssertU(aStopped, "last_index", 27000); AssertU(aStopped, "delivered", 22000);
            AssertUnload(lines, 27000, 22000, 22000, 3, 1, 1, "stopped", 1, 1, 180, true, 220.0, 30.0);

            int bytes = 0;
            string[] raw = log.Snapshot();
            for (int i = 0; i < raw.Length; i++) bytes += Encoding.ASCII.GetByteCount(raw[i]) + 1;
            Assert(lines.Count <= 191 && lines.Count <= 256, "fixture line budget exceeded");
            Assert(bytes <= 60000 && bytes <= 65536, "fixture byte budget exceeded");
            AssertTransitionShape(lines); AssertCallbackLogs(log);
            hostile.AssertZero();
        }

        private static void WithLoaded(PluginContextV1 context,
            Action<TickFiberFixturePlugin, IManagedProgramV1> body)
        {
            TickFiberFixturePlugin plugin = new TickFiberFixturePlugin();
            IManagedProgramV1 host = plugin;
            host.OnLoad(context);
            try { body(plugin, host); }
            finally { host.OnUnload(); }
        }

        private static StepResultV1 Tick(IManagedProgramV1 host, ulong index,
            double delta, ulong expectedDelivered)
        {
            StepResultV1 result = host.OnTick(new TickV1(index, delta, 0));
            Assert(result.Size == 16 && result.Status == ManagedStatus.Ok
                && result.TickCount == expectedDelivered,
                "OnTick must yield status 0 with TickCount=delivered, not index");
            return result;
        }

        private static void DriveBasic(IManagedProgramV1 host)
        {
            Tick(host, 1, 0.0, 1); Tick(host, 2, 0.01, 2); Tick(host, 3, 0.01, 3);
            Tick(host, 4, 0.01, 4); Tick(host, 5, 0.01, 5); Tick(host, 6, 0.01, 6);
        }

        private static void Throws<T>(Action action) where T : Exception
        {
            try { action(); }
            catch (T) { _assertions++; return; }
            _assertions++; throw new InvalidOperationException("expected " + typeof(T).Name);
        }

        private static List<ParsedLine> Parse(FakeLog log)
        {
            string[] messages = log.Snapshot(); List<ParsedLine> lines = new List<ParsedLine>();
            for (int i = 0; i < messages.Length; i++)
            {
                string raw = messages[i]; bool ascii = true;
                Assert(raw.StartsWith("tick-fiber-fixture ", StringComparison.Ordinal),
                    "log line missing fixture prefix: " + raw);
                for (int c = 0; c < raw.Length; c++) if (raw[c] > 127) ascii = false;
                Assert(ascii, "log line is not ASCII: " + raw);
                ParsedLine line = new ParsedLine(); line.Raw = raw;
                string[] tokens = raw.Split(' ');
                line.Kind = tokens.Length > 1 ? tokens[1] : "";
                for (int p = 2; p < tokens.Length; p++)
                {
                    int eq = tokens[p].IndexOf('=');
                    if (eq > 0) line.Fields[tokens[p].Substring(0, eq)] = tokens[p].Substring(eq + 1);
                }
                lines.Add(line);
            }
            return lines;
        }

        private static string F(ParsedLine line, string key)
        { string value; return line.Fields.TryGetValue(key, out value) ? value : null; }

        private static string Req(ParsedLine line, string key)
        {
            string value;
            Assert(line.Fields.TryGetValue(key, out value),
                "missing field " + key + " in: " + line.Raw);
            return value;
        }

        private static long L(ParsedLine line, string key)
        { return long.Parse(Req(line, key), CultureInfo.InvariantCulture); }

        private static ulong U(ParsedLine line, string key)
        { return ulong.Parse(Req(line, key), CultureInfo.InvariantCulture); }

        private static void AssertStr(ParsedLine line, string key, string expected)
        { Assert(Req(line, key) == expected, key + " mismatch in: " + line.Raw); }

        private static void AssertLong(ParsedLine line, string key, long expected)
        { Assert(L(line, key) == expected, key + " mismatch in: " + line.Raw); }

        private static void AssertU(ParsedLine line, string key, ulong expected)
        { Assert(U(line, key) == expected, key + " mismatch in: " + line.Raw); }

        private static void AssertBool(ParsedLine line, string key, bool expected)
        {
            Assert(String.Equals(Req(line, key), expected ? "True" : "False",
                StringComparison.OrdinalIgnoreCase), key + " mismatch in: " + line.Raw);
        }

        private static List<ParsedLine> All(List<ParsedLine> lines, string kind)
        {
            List<ParsedLine> result = new List<ParsedLine>();
            for (int i = 0; i < lines.Count; i++) if (lines[i].Kind == kind) result.Add(lines[i]);
            return result;
        }

        private static int Count(List<ParsedLine> lines, string kind, Func<ParsedLine, bool> pred)
        {
            int count = 0;
            for (int i = 0; i < lines.Count; i++)
                if (lines[i].Kind == kind && (pred == null || pred(lines[i]))) count++;
            return count;
        }

        private static int CountMatching(List<ParsedLine> lines, Func<ParsedLine, bool> pred)
        {
            int count = 0;
            for (int i = 0; i < lines.Count; i++) if (pred(lines[i])) count++;
            return count;
        }

        private static ParsedLine One(List<ParsedLine> lines, string kind,
            Func<ParsedLine, bool> pred, string what)
        {
            ParsedLine found = null; int count = 0;
            for (int i = 0; i < lines.Count; i++)
            {
                if (lines[i].Kind == kind && (pred == null || pred(lines[i])))
                { found = lines[i]; count++; }
            }
            Assert(count == 1, what + ": expected one " + kind + ", actual " + count);
            return found;
        }

        private static int CountFiber(List<ParsedLine> lines, string fiber)
        {
            return CountMatching(lines, delegate(ParsedLine l)
            { return l.Kind == "transition" && F(l, "fiber") == fiber; });
        }

        private static int CountFiberState(List<ParsedLine> lines, string fiber, string state)
        {
            return CountMatching(lines, delegate(ParsedLine l)
            { return l.Kind == "transition" && F(l, "fiber") == fiber && F(l, "state") == state; });
        }

        private static ParsedLine Trans(List<ParsedLine> lines, string phase,
            string fiber, string state, long slices)
        {
            return One(lines, "transition", delegate(ParsedLine l)
            {
                return F(l, "phase") == phase && F(l, "fiber") == fiber
                    && F(l, "state") == state && F(l, "slices") != null && L(l, "slices") == slices;
            }, "transition " + phase + "/" + fiber + "/" + state + "/" + slices);
        }

        private static ParsedLine HeartbeatAt(List<ParsedLine> lines, ulong delivered)
        {
            return One(lines, "heartbeat", delegate(ParsedLine l)
            { return F(l, "delivered") != null && U(l, "delivered") == delivered; },
                "heartbeat delivered=" + delivered);
        }

        private static void AssertLoad(List<ParsedLine> lines)
        {
            Assert(lines.Count > 0 && lines[0].Kind == "load", "first log line is not load");
            ParsedLine load = One(lines, "load", null, "load line");
            AssertLong(load, "contract", 1); AssertLong(load, "tid", _callbackTid);
            AssertLong(load, "wait_ms", 25); AssertLong(load, "heartbeat_ticks", 120);
            AssertLong(load, "heartbeat_limit", 180);
            AssertLong(load, "diagnostic_bytes", 60000);
        }

        private static double D(ParsedLine line, string key)
        { return double.Parse(Req(line, key), CultureInfo.InvariantCulture); }

        private static void AssertApprox(ParsedLine line, string key, double expected)
        {
            double actual = D(line, key);
            Assert(Math.Abs(actual - expected)
                <= Math.Max(1e-6, Math.Abs(expected) * 1e-9),
                key + " mismatch in: " + line.Raw);
        }

        private static void AssertElapsed(ParsedLine line, double tickElapsed, double waitElapsed)
        {
            AssertApprox(line, "tick_elapsed_s", tickElapsed);
            AssertApprox(line, "wait_elapsed_ms", waitElapsed);
        }

        private static void AssertParkedWait(ParsedLine line, double tickElapsed)
        {
            double wait = D(line, "wait_elapsed_ms");
            Assert(wait >= 25.0, "parked wait_elapsed_ms below 25 in: " + line.Raw);
            AssertApprox(line, "wait_elapsed_ms", 30.0);
            AssertApprox(line, "tick_elapsed_s", tickElapsed);
        }

        private static void AssertHeartbeat(ParsedLine line, ulong index, ulong delivered,
            double delta, long aSlices, long bSlices, string bState, int wake, int stop,
            double tickElapsed, double waitElapsed)
        {
            AssertU(line, "index", index); AssertU(line, "delivered", delivered);
            AssertApprox(line, "delta_s", delta);
            AssertLong(line, "tid", _callbackTid); AssertLong(line, "a_slices", aSlices);
            AssertLong(line, "b_slices", bSlices); AssertStr(line, "b_state", bState);
            AssertLong(line, "wake", wake); AssertLong(line, "stop", stop);
            AssertElapsed(line, tickElapsed, waitElapsed);
        }

        private static void AssertUnload(List<ParsedLine> lines, ulong lastIndex, ulong delivered,
            long aSlices, long bSlices, int aFinally, int bFinally, string bState,
            int wake, int stop, int heartbeats, bool suppressed,
            double tickElapsed, double waitElapsed)
        {
            ParsedLine line = One(lines, "unload", null, "unload line");
            AssertU(line, "last_index", lastIndex); AssertU(line, "delivered", delivered);
            AssertLong(line, "tid", _callbackTid);
            AssertLong(line, "a_slices", aSlices); AssertLong(line, "b_slices", bSlices);
            AssertLong(line, "a_finally", aFinally); AssertLong(line, "b_finally", bFinally);
            AssertBool(line, "a_alive", false); AssertBool(line, "b_alive", false);
            AssertStr(line, "b_state", bState);
            AssertLong(line, "wake", wake); AssertLong(line, "stop", stop);
            AssertLong(line, "heartbeats", heartbeats); AssertBool(line, "suppressed", suppressed);
            AssertElapsed(line, tickElapsed, waitElapsed);
        }

        private static void AssertAdvanceStamps(List<ParsedLine> lines, ulong indexPerDelivered)
        {
            for (int i = 0; i < lines.Count; i++)
            {
                ParsedLine line = lines[i];
                if (line.Kind == "transition" && F(line, "phase") == "advance")
                {
                    Assert(U(line, "index") == U(line, "delivered") * indexPerDelivered,
                        "stale-frame advance stamp in: " + line.Raw);
                }
            }
        }

        private static void AssertTransitionShape(List<ParsedLine> lines)
        {
            HashSet<long> seqs = new HashSet<long>();
            long prevAdvanceSeq = 0, aTid = 0, bTid = 0;
            double prevTickElapsed = 0;
            for (int i = 0; i < lines.Count; i++)
            {
                ParsedLine line = lines[i];
                if (line.Kind != "transition") continue;
                AssertBool(line, "current", true); AssertBool(line, "can_sleep", true);
                long tid = L(line, "tid"); Assert(tid != _callbackTid,
                    "transition tid is callback thread in: " + line.Raw);
                long seq = L(line, "seq"); Assert(seqs.Add(seq), "duplicate transition seq");
                double tickElapsed = D(line, "tick_elapsed_s");
                Assert(tickElapsed >= 0 && D(line, "wait_elapsed_ms") >= 0
                    && tickElapsed >= prevTickElapsed, "bad elapsed fields in: " + line.Raw);
                prevTickElapsed = tickElapsed;
                string phase = F(line, "phase"), fiber = F(line, "fiber"), state = F(line, "state");
                Assert(state == "yielding" || state == "timed_wait" || state == "parked"
                    || state == "stop_wait" || state == "stopped", "bad transition state");
                if (phase == "advance")
                {
                    Assert(seq > prevAdvanceSeq, "advance transition seq not monotonic");
                    prevAdvanceSeq = seq;
                }
                else Assert(phase == "stop" || phase == "unload", "bad transition phase");
                if (fiber == "A") { if (aTid == 0) aTid = tid; Assert(tid == aTid, "A fiber thread migrated"); }
                else
                {
                    Assert(fiber == "B", "bad transition fiber");
                    if (bTid == 0) bTid = tid; Assert(tid == bTid, "B fiber thread migrated");
                }
            }
            Assert(aTid == 0 || bTid == 0 || aTid != bTid, "A and B share a fiber thread");
        }

        private static void AssertCallbackLogs(FakeLog log)
        {
            int[] threads = log.ThreadSnapshot();
            Assert(threads.Length > 0, "no log calls captured");
            for (int i = 0; i < threads.Length; i++)
                Assert(threads[i] == _callbackTid, "log call came from a non-callback thread");
        }

        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new InvalidOperationException(message);
        }

        private sealed class ParsedLine
        {
            internal string Raw;
            internal string Kind;
            internal readonly Dictionary<string, string> Fields =
                new Dictionary<string, string>(StringComparer.Ordinal);
        }

        private sealed class FakeLog : MarshalByRefObject, ILogSinkV1
        {
            internal readonly List<string> Messages = new List<string>();
            private readonly List<int> _threads = new List<int>();
            private readonly object _gate = new object();
            internal bool ThrowOnWrite;
            internal int Attempts;

            public void Write(string message)
            {
                int tid = Thread.CurrentThread.ManagedThreadId;
                Interlocked.Increment(ref Attempts);
                lock (_gate) { _threads.Add(tid); if (!ThrowOnWrite) Messages.Add(message); }
                if (ThrowOnWrite) throw new InvalidOperationException("synthetic log fault");
            }

            internal string[] Snapshot() { lock (_gate) { return Messages.ToArray(); } }
            internal int[] ThreadSnapshot() { lock (_gate) { return _threads.ToArray(); } }
            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class Hostiles
        {
            internal readonly HostileNativeReadOnly NativeReadOnly = new HostileNativeReadOnly();
            internal readonly HostileWorld World = new HostileWorld();
            internal readonly HostileNativeCall NativeCall = new HostileNativeCall();
            internal readonly HostileConsole Console = new HostileConsole();

            internal PluginContextV1 Context(FakeLog log)
            { return new PluginContextV1(log, NativeReadOnly, World, NativeCall, Console); }

            internal void AssertZero()
            {
                Assert(NativeReadOnly.Calls == 0, "fixture called INativeReadOnlyV1");
                Assert(World.Calls == 0, "fixture called IWorldServiceV1");
                Assert(NativeCall.Calls == 0, "fixture called INativeCallServiceV1");
                Assert(Console.Calls == 0, "fixture called IConsoleServiceV1");
            }
        }

        private sealed class HostileNativeReadOnly : MarshalByRefObject, INativeReadOnlyV1
        {
            internal int Calls;
            public ulong Time { get { Bump(); return 0UL; } }
            public ulong FrameCount { get { Bump(); return 0UL; } }
            public double FrameTime { get { Bump(); return 0.0; } }
            private void Bump()
            { Interlocked.Increment(ref Calls); throw new InvalidOperationException("hostile native-read"); }
            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class HostileWorld : MarshalByRefObject, IWorldServiceV1
        {
            internal int Calls;
            public WorldRequestV1 RequestModel(ulong m, uint t) { return Bad(); }
            public ModelReadinessV1 GetModelReadiness(ulong m) { Bump(); return new ModelReadinessV1(); }
            public WorldRequestV1 SpawnPed(ulong m, WorldPositionV1 p, float h, uint t) { return Bad(); }
            public WorldRequestV1 SpawnVehicle(ulong m, WorldPositionV1 p, float h, uint t) { return Bad(); }
            public WorldRequestV1 Poll(ulong g, ulong r) { return Bad(); }
            public WorldRequestV1 Cancel(ulong g, ulong r) { return Bad(); }
            private WorldRequestV1 Bad() { Bump(); return new WorldRequestV1(); }
            private void Bump()
            { Interlocked.Increment(ref Calls); throw new InvalidOperationException("hostile world"); }
            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class HostileNativeCall : MarshalByRefObject, INativeCallServiceV1
        {
            internal int Calls;
            public NativeCallV1 Call(NativeCallV1 request)
            { Interlocked.Increment(ref Calls); throw new InvalidOperationException("hostile native call"); }
            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class HostileConsole : MarshalByRefObject, IConsoleServiceV1
        {
            internal int Calls;
            public NativeCallStatus Print(string message) { Bump(); return NativeCallStatus.Ok; }
            public NativeCallStatus GetIsOpen(out bool isOpen) { Bump(); isOpen = false; return NativeCallStatus.Ok; }
            public NativeCallStatus RequestOpen(bool open) { Bump(); return NativeCallStatus.Ok; }
            private void Bump()
            { Interlocked.Increment(ref Calls); throw new InvalidOperationException("hostile console"); }
            public override object InitializeLifetimeService() { return null; }
        }
    }
}
