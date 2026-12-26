// Built-assembly fixture: test source only; references Contract, PluginApi,
// Rage and ReaderFixture. Built and run by managed\run-hardening-tests.ps1
// (group ReaderFixtureRoutingTests) after managed\build.ps1.
//
// Proves the diagnostic reader fixture's routing contract against a fake
// bound INativeCallServiceV1, driven through the real IManagedProgramV1
// lifecycle (OnLoad -> OnTick... -> OnUnload on the Rage.Plugin base),
// with a deterministic injected monotonic clock (no sleeping, no wall
// waits):
//   * identity: built assembly Sentinel.Managed.ReaderFixture, public
//     parameterless entry type, ReaderRva == 0x03E85810, policy constants
//     timeout 60000 / max 3 attempts / 1000ms cooldown / 180s deadline;
//   * every attempt, and ONLY attempts, sends the exact tagged record
//     NativeId 0x5256410000000000 | 0x03E85810 with 0 arguments / 1
//     return, Flags/Status/Reserved 0, zero argument slots, and the
//     expected clamped TimeoutMilliseconds (the fake records every
//     request, so selector/shape/timeout are checked over all calls);
//   * no call on OnLoad or OnUnload; every tick returns YieldNextTick
//     (ManagedStatus.Ok, status 0), before and after the terminal
//     outcome, with heartbeats throttled to ticks 1/120/240... and
//     exactly one terminal line;
//   * retry ONLY after NotReady/TimedOut with StartedFlag clear, after
//     a 1000ms cooldown measured from call COMPLETION (the fake service
//     advances the clock during the call), at most 3 attempts;
//   * never retry after Ok (even StartedFlag clear), any
//     possibly-started response, a permanent refusal (including absent
//     service), a malformed response (NativeCalls surfaces it as
//     BadState with Started set), or ANY thrown call -- including a
//     thrown Rage.Native.NativeCallException with MayHaveStarted=false,
//     because a throwing transport call is still uncertain;
//   * the 180s admission deadline: no call at/after it, and the
//     per-call timeout is min(60000, remaining budget);
//   * success/failure logs carry status/may_have_started/raw, and the
//     production global_match field is always "unavailable".
using System;
using System.Collections.Generic;
using Sentinel;
using Sentinel.Managed.Contract;
using Sentinel.Managed.ReaderFixture;

namespace Sentinel.Managed.Tests
{
    internal static class ReaderFixtureRoutingTests
    {
        private const ulong ExpectedNativeId = 0x5256410000000000UL | 0x03E85810UL;

        private static int _assertions;

        public static int Main()
        {
            try
            {
                Identity();
                SuccessFirstAttemptDefaultClock();
                RetryableNotReadyCooldownThenSuccess();
                CooldownRunsFromCompletionNotAdmission();
                TimedOutRetryableExhaustsMaxAttempts();
                MaybeStartedTerminal(NativeCallStatus.NotReady);
                MaybeStartedTerminal(NativeCallStatus.TimedOut);
                PermanentRefusalNoService();
                PermanentRefusalStatus();
                ThrowingServiceNeverRetries();
                ThrownNativeCallExceptionStillStops();
                ExceptionAfterRetryableStops();
                MalformedResponseStops();
                DeadlineBeforeFirstCall();
                DeadlineExpiresDuringCooldown();
                RemainingBudgetClipsTimeout();
                HeartbeatAfterTerminalKeepsYieldingStatus0();
                GlobalMatchFormatter();
                System.Console.WriteLine(
                    "PASS reader fixture routing ({0} assertions)", _assertions);
                return 0;
            }
            catch (Exception ex)
            {
                System.Console.Error.WriteLine("FAIL reader fixture routing: " + ex);
                return 1;
            }
        }

        // ------------------------------------------------------------------
        // Identity / entry-shape checks (what the child loader requires).
        // ------------------------------------------------------------------

        private static void Identity()
        {
            Assert(typeof(ReaderFixturePlugin).Assembly.GetName().Name
                == "Sentinel.Managed.ReaderFixture",
                "entry type did not come from Sentinel.Managed.ReaderFixture");
            Assert(ReaderFixturePlugin.ReaderRva == 0x03E85810UL,
                "ReaderRva changed");
            Assert(ReaderFixturePlugin.ReaderNativeId == ExpectedNativeId,
                "ReaderNativeId is not the exact tagged selector");
            Assert(typeof(IManagedProgramV1).IsAssignableFrom(typeof(ReaderFixturePlugin)),
                "entry type is not IManagedProgramV1");
            Assert(typeof(ReaderFixturePlugin).GetConstructor(Type.EmptyTypes) != null,
                "entry type has no public parameterless constructor");
            Assert(typeof(ReaderFixturePlugin).GetConstructor(
                    new Type[] { typeof(Func<long>) }) != null,
                "entry type has no public Func<long> clock constructor");
            Assert(typeof(Rage.Plugin).IsAssignableFrom(typeof(ReaderFixturePlugin)),
                "entry type does not derive from Rage.Plugin");
            Assert(ReaderFixturePlugin.PerCallTimeoutMilliseconds == 60000
                && ReaderFixturePlugin.PerCallTimeoutMilliseconds
                    == NativeCallV1.MaximumTimeoutMilliseconds,
                "per-call timeout cap changed");
            Assert(ReaderFixturePlugin.MaxAttempts == 3, "MaxAttempts changed");
            Assert(ReaderFixturePlugin.RetryCooldownMilliseconds == 1000,
                "RetryCooldownMilliseconds changed");
            Assert(ReaderFixturePlugin.AdmissionDeadlineMilliseconds == 180000,
                "AdmissionDeadlineMilliseconds changed");
            Assert(ReaderFixturePlugin.HeartbeatTickInterval == 120,
                "HeartbeatTickInterval changed");
        }

        // ------------------------------------------------------------------
        // Success on the first attempt via the production parameterless
        // ctor (Stopwatch clock): immediate call, Ok is terminal even
        // with StartedFlag clear, ticks keep yielding afterwards.
        // ------------------------------------------------------------------

        private static void SuccessFirstAttemptDefaultClock()
        {
            FakeLog log = new FakeLog();
            FakeNativeService native = new FakeNativeService();
            native.ReturnBits = 0xFFFFFFFFFFFFFFFBUL; // sign-extended -5
            native.Started = false;

            ReaderFixturePlugin plugin = new ReaderFixturePlugin();
            IManagedProgramV1 host = plugin;
            ulong callsBefore = ReaderFixturePlugin.CallAttemptCount;

            host.OnLoad(new PluginContextV1(log, new FakeGame(), null, native));
            Assert(native.Calls == 0, "native call happened during OnLoad");
            Assert(Contains(log,
                "reader-fixture load contract=1 rva=0x03E85810 native_id=0x5256410003E85810 timeout_ms=60000 max_attempts=3 cooldown_ms=1000 deadline_ms=180000 heartbeat_ticks=120"),
                "load log line missing or wrong");

            StepResultV1 first = Tick(host, 1);
            AssertYield(first, 1, "first tick did not yield status 0");
            Assert(native.Calls == 1, "first tick did not call the service exactly once");
            Assert(ReaderFixturePlugin.CallAttemptCount == callsBefore + 1,
                "static call-attempt counter did not move exactly once");
            AssertAllRequests(native);
            AssertTimeouts(native, 60000);
            Assert(Contains(log,
                "reader-fixture attempt tick=1 count=1 attempt=1 rva=0x03E85810 status=Ok status_code=0 may_have_started=False outcome=ok raw=-5 raw_hex=0xFFFFFFFFFFFFFFFB"),
                "success attempt log line missing or wrong");
            Assert(Contains(log, "timeout_ms=60000 global_match=unavailable"),
                "success attempt log missing timeout or claims a global match");
            Assert(!Contains(log, "global_match=match"),
                "success path fabricated a global match without host evidence");
            Assert(Contains(log,
                "reader-fixture terminal tick=1 count=1 attempt=1 status=Ok status_code=0 may_have_started=False outcome=ok reason=success"),
                "success terminal log line missing or wrong");
            Assert(CountContaining(log, "reader-fixture terminal") == 1,
                "terminal line was not emitted exactly once");

            // Later ticks keep yielding status 0 but never call again.
            AssertYield(Tick(host, 2), 2, "tick 2 did not yield status 0");
            AssertYield(Tick(host, 3), 3, "tick 3 did not yield status 0");
            Assert(native.Calls == 1, "later ticks called the service again");
            Assert(CountContaining(log, "reader-fixture attempt") == 1,
                "attempt was logged more than once");
            Assert(CountContaining(log, "reader-fixture heartbeat") == 0,
                "heartbeats before tick 120 were not throttled");
            Assert(CountContaining(log, "already_attempted") == 0,
                "stale per-tick post-attempt log line emitted");

            host.OnUnload();
            Assert(native.Calls == 1, "OnUnload called the service");
            Assert(Contains(log,
                "reader-fixture unload ticks=3 cleanup=1 attempted=True calls=")
                && Contains(log, "outcome=ok terminal=True attempts=1 reason=success"),
                "unload log line missing or wrong outcome");
            Assert(CountContaining(log, "reader-fixture unload") == 1,
                "unload log line not emitted exactly once");

            // Plugin-base lifecycle guard: a second unload is a no-op.
            host.OnUnload();
            Assert(CountContaining(log, "reader-fixture unload") == 1,
                "second OnUnload logged again");
            Assert(native.Calls == 1, "second OnUnload called the service");
        }

        // ------------------------------------------------------------------
        // Retryable NotReady (StartedFlag clear): cooldown-gated retries
        // with one wait line per cooldown window, then success.
        // ------------------------------------------------------------------

        private static void RetryableNotReadyCooldownThenSuccess()
        {
            FakeClock clock = new FakeClock();
            FakeLog log = new FakeLog();
            FakeNativeService native = new FakeNativeService();
            native.Started = false;
            native.ReturnBits = 42UL;
            native.StatusQueue.Enqueue(NativeCallStatus.NotReady);
            native.StatusQueue.Enqueue(NativeCallStatus.NotReady);
            native.StatusQueue.Enqueue(NativeCallStatus.Ok);

            IManagedProgramV1 host = LoadWithClock(clock, log, native);
            Assert(native.Calls == 0, "native call happened during OnLoad");

            clock.Now = 0;
            AssertYield(Tick(host, 1), 1, "tick 1 did not yield status 0");
            Assert(native.Calls == 1, "first tick did not attempt immediately");
            Assert(Contains(log,
                "reader-fixture attempt tick=1 count=1 attempt=1 rva=0x03E85810 status=NotReady status_code=-18 may_have_started=False outcome=fault"),
                "NotReady attempt log line missing or wrong");
            Assert(CountContaining(log, "reader-fixture terminal") == 0,
                "retryable failure was terminal");

            // Cooldown not yet elapsed (next attempt at 1000ms): no
            // call, exactly one wait line for this cooldown window.
            clock.Now = 999;
            AssertYield(Tick(host, 2), 2, "tick 2 did not yield status 0");
            Assert(native.Calls == 1, "retry fired before the cooldown elapsed");
            Assert(Contains(log,
                "reader-fixture wait tick=2 count=2 attempts=1 elapsed_ms=999 next_attempt_at_ms=1000 outcome=pending"),
                "wait log line missing or wrong");
            AssertYield(Tick(host, 3), 3, "tick 3 did not yield status 0");
            Assert(native.Calls == 1, "deferred tick called the service");
            Assert(CountContaining(log, "reader-fixture wait") == 1,
                "wait line was not throttled within one cooldown window");

            clock.Now = 1000;
            AssertYield(Tick(host, 4), 4, "tick 4 did not yield status 0");
            Assert(native.Calls == 2, "second attempt did not fire at cooldown end");

            clock.Now = 1500;
            AssertYield(Tick(host, 5), 5, "tick 5 did not yield status 0");
            Assert(native.Calls == 2, "retry fired before the second cooldown elapsed");
            Assert(CountContaining(log, "reader-fixture wait") == 2,
                "second cooldown window did not log its own wait line");

            clock.Now = 2000;
            AssertYield(Tick(host, 6), 6, "tick 6 did not yield status 0");
            Assert(native.Calls == 3, "third attempt did not fire at cooldown end");
            Assert(Contains(log,
                "status=Ok status_code=0 may_have_started=False outcome=ok raw=42"),
                "retry success log line missing raw value");
            Assert(Contains(log, "reason=success"),
                "success after retries was not terminal-success");
            Assert(CountContaining(log, "reader-fixture terminal") == 1,
                "terminal line was not emitted exactly once");

            clock.Now = 100000;
            AssertYield(Tick(host, 7), 7, "tick 7 did not yield status 0");
            Assert(native.Calls == 3, "call made after terminal success");
            AssertAllRequests(native);
            AssertTimeouts(native, 60000, 60000, 60000);

            host.OnUnload();
            Assert(native.Calls == 3, "OnUnload called the service");
            Assert(Contains(log, "outcome=ok terminal=True attempts=3 reason=success"),
                "unload log line missing retry-success outcome");
        }

        // ------------------------------------------------------------------
        // Cooldown runs from call COMPLETION: the fake service advances
        // the clock by 5000ms during the first call, so the retry is due
        // at 6000ms, not at admission+1000ms.
        // ------------------------------------------------------------------

        private static void CooldownRunsFromCompletionNotAdmission()
        {
            FakeClock clock = new FakeClock();
            FakeLog log = new FakeLog();
            FakeNativeService native = new FakeNativeService();
            native.Started = false;
            native.Clock = clock;
            native.AdvanceMillisecondsPerCall = 5000;
            native.StatusQueue.Enqueue(NativeCallStatus.NotReady);
            native.StatusQueue.Enqueue(NativeCallStatus.Ok);

            IManagedProgramV1 host = LoadWithClock(clock, log, native);

            clock.Now = 0;
            AssertYield(Tick(host, 1), 1, "tick 1 did not yield status 0");
            Assert(native.Calls == 1, "first tick did not attempt immediately");
            Assert(clock.Now == 5000, "fake service did not advance the clock");

            // 1000ms after admission but only 4000ms before the
            // completion-based due time: must NOT retry yet.
            clock.Now = 1000;
            AssertYield(Tick(host, 2), 2, "tick 2 did not yield status 0");
            Assert(native.Calls == 1,
                "retry fired on an admission-based cooldown instead of completion-based");
            clock.Now = 5999;
            AssertYield(Tick(host, 3), 3, "tick 3 did not yield status 0");
            Assert(native.Calls == 1, "retry fired before completion+cooldown");

            clock.Now = 6000;
            AssertYield(Tick(host, 4), 4, "tick 4 did not yield status 0");
            Assert(native.Calls == 2, "retry did not fire at completion+cooldown");
            Assert(Contains(log, "reason=success"),
                "post-cooldown retry success was not terminal");
            AssertAllRequests(native);
            AssertTimeouts(native, 60000, 60000);

            host.OnUnload();
            Assert(native.Calls == 2, "OnUnload called the service");
        }

        // ------------------------------------------------------------------
        // TimedOut with StartedFlag clear is retryable, but attempts are
        // capped at 3; the third failure is terminal (exhausted).
        // ------------------------------------------------------------------

        private static void TimedOutRetryableExhaustsMaxAttempts()
        {
            FakeClock clock = new FakeClock();
            FakeLog log = new FakeLog();
            FakeNativeService native = new FakeNativeService();
            native.Status = NativeCallStatus.TimedOut;
            native.Started = false;

            IManagedProgramV1 host = LoadWithClock(clock, log, native);

            clock.Now = 0;
            AssertYield(Tick(host, 1), 1, "tick 1 did not yield status 0");
            Assert(native.Calls == 1, "attempt 1 missing");
            clock.Now = 1000;
            AssertYield(Tick(host, 2), 2, "tick 2 did not yield status 0");
            Assert(native.Calls == 2, "attempt 2 missing after cooldown");
            clock.Now = 2000;
            AssertYield(Tick(host, 3), 3, "tick 3 did not yield status 0");
            Assert(native.Calls == 3, "attempt 3 missing after cooldown");
            Assert(CountContaining(log,
                "status=TimedOut status_code=-10 may_have_started=False outcome=fault raw=unavailable") == 3,
                "TimedOut attempt lines missing or wrong");
            Assert(Contains(log,
                "reader-fixture terminal tick=3 count=3 attempt=3 status=TimedOut status_code=-10 may_have_started=False outcome=fault reason=attempts_exhausted"),
                "exhaustion terminal line missing or wrong");

            clock.Now = 10000;
            AssertYield(Tick(host, 4), 4, "tick 4 did not yield status 0");
            Assert(native.Calls == 3, "fourth attempt made after exhaustion");
            Assert(CountContaining(log, "reader-fixture terminal") == 1,
                "terminal line was not emitted exactly once");
            AssertAllRequests(native);
            AssertTimeouts(native, 60000, 60000, 60000);

            host.OnUnload();
            Assert(Contains(log, "outcome=fault terminal=True attempts=3 reason=attempts_exhausted"),
                "unload log line missing exhaustion outcome");
        }

        // ------------------------------------------------------------------
        // Possibly-started (StartedFlag set): never retry, for both
        // retryable-named and any other statuses.
        // ------------------------------------------------------------------

        private static void MaybeStartedTerminal(NativeCallStatus status)
        {
            FakeClock clock = new FakeClock();
            FakeLog log = new FakeLog();
            FakeNativeService native = new FakeNativeService();
            native.Status = status;
            native.Started = true;

            IManagedProgramV1 host = LoadWithClock(clock, log, native);
            Assert(native.Calls == 0, "native call happened during OnLoad");

            clock.Now = 0;
            AssertYield(Tick(host, 1), 1, "tick 1 did not yield status 0");
            Assert(native.Calls == 1, "first tick did not attempt exactly once");
            Assert(Contains(log,
                "status=" + status.ToString() + " status_code=" + ((int)status).ToString()
                + " may_have_started=True outcome=fault"),
                "possibly-started attempt log line missing or wrong");
            Assert(Contains(log, "reason=maybe_started"),
                "possibly-started outcome was not terminal maybe_started");
            Assert(!Contains(log, "global_match=match"),
                "fault path fabricated a global match");

            clock.Now = 60000;
            AssertYield(Tick(host, 2), 2, "tick 2 did not yield status 0");
            Assert(native.Calls == 1, "possibly-started call was retried");
            Assert(CountContaining(log, "reader-fixture attempt") == 1,
                "possibly-started call was attempted/logged twice");
            AssertAllRequests(native);

            host.OnUnload();
            Assert(native.Calls == 1, "OnUnload called the service");
            Assert(Contains(log, "outcome=fault terminal=True attempts=1 reason=maybe_started"),
                "unload log line missing maybe-started outcome");
        }

        // ------------------------------------------------------------------
        // Permanent refusals: absent service (Unsupported, Started
        // clear, produced by NativeCalls itself) and a service-returned
        // Fault. Both terminal, never retried.
        // ------------------------------------------------------------------

        private static void PermanentRefusalNoService()
        {
            FakeClock clock = new FakeClock();
            FakeLog log = new FakeLog();

            IManagedProgramV1 host = LoadWithClock(clock, log, null);

            clock.Now = 0;
            AssertYield(Tick(host, 1), 1, "tick 1 did not yield status 0");
            Assert(Contains(log,
                "reader-fixture attempt tick=1 count=1 attempt=1 rva=0x03E85810 status=Unsupported status_code=-6 may_have_started=False outcome=fault raw=unavailable"),
                "absent-service attempt log line missing or wrong");
            Assert(Contains(log, "reason=permanent_status"),
                "absent-service outcome was not terminal permanent_status");

            clock.Now = 60000;
            AssertYield(Tick(host, 2), 2, "tick 2 did not yield status 0");
            Assert(CountContaining(log, "reader-fixture attempt") == 1,
                "absent-service refusal was retried or logged twice");

            host.OnUnload();
            Assert(Contains(log, "outcome=fault terminal=True attempts=1 reason=permanent_status"),
                "unload log line missing fault outcome");
        }

        private static void PermanentRefusalStatus()
        {
            FakeClock clock = new FakeClock();
            FakeLog log = new FakeLog();
            FakeNativeService native = new FakeNativeService();
            native.Status = NativeCallStatus.Fault;
            native.Started = false;

            IManagedProgramV1 host = LoadWithClock(clock, log, native);

            clock.Now = 0;
            AssertYield(Tick(host, 1), 1, "tick 1 did not yield status 0");
            Assert(native.Calls == 1, "first tick did not attempt exactly once");
            Assert(Contains(log,
                "status=Fault status_code=-5 may_have_started=False outcome=fault"),
                "Fault attempt log line missing or wrong");
            Assert(Contains(log, "reason=permanent_status"),
                "Fault outcome was not terminal permanent_status");

            clock.Now = 60000;
            AssertYield(Tick(host, 2), 2, "tick 2 did not yield status 0");
            Assert(native.Calls == 1, "permanent refusal was retried");
            AssertAllRequests(native);

            host.OnUnload();
            Assert(native.Calls == 1, "OnUnload called the service");
        }

        // ------------------------------------------------------------------
        // Throwing service: possibly started, terminal, never retried.
        // This includes a thrown NativeCallException that CLAIMS
        // MayHaveStarted=false: the fixture only catches Exception, and
        // a thrown transport call is always treated as uncertain.
        // ------------------------------------------------------------------

        private static void ThrowingServiceNeverRetries()
        {
            FakeClock clock = new FakeClock();
            FakeLog log = new FakeLog();
            FakeNativeService native = new FakeNativeService();
            native.Throw = true;

            IManagedProgramV1 host = LoadWithClock(clock, log, native);

            clock.Now = 0;
            AssertYield(Tick(host, 1), 1, "tick 1 did not yield status 0");
            Assert(native.Calls == 1, "throwing tick did not reach the service exactly once");
            Assert(Contains(log,
                "status=Unknown status_code=unavailable may_have_started=unknown outcome=fault error=InvalidOperationException raw=unavailable"),
                "throwing-service attempt log line missing or wrong");
            Assert(Contains(log, "reason=service_exception"),
                "throwing-service outcome was not terminal service_exception");
            AssertAllRequests(native);

            clock.Now = 60000;
            AssertYield(Tick(host, 2), 2, "tick 2 did not yield status 0");
            Assert(native.Calls == 1, "service exception was retried on a later tick");

            host.OnUnload();
            Assert(native.Calls == 1, "OnUnload called the service after fault");
            Assert(Contains(log, "outcome=fault terminal=True attempts=1 reason=service_exception"),
                "unload log line missing fault outcome");
        }

        private static void ThrownNativeCallExceptionStillStops()
        {
            FakeClock clock = new FakeClock();
            FakeLog log = new FakeLog();
            FakeNativeService native = new FakeNativeService();
            native.ThrowNativeCallException = true;

            IManagedProgramV1 host = LoadWithClock(clock, log, native);

            clock.Now = 0;
            AssertYield(Tick(host, 1), 1, "tick 1 did not yield status 0");
            Assert(native.Calls == 1, "throwing tick did not reach the service exactly once");
            Assert(Contains(log,
                "may_have_started=unknown outcome=fault error=NativeCallException"),
                "thrown NativeCallException was not logged as uncertain");
            Assert(Contains(log, "reason=service_exception"),
                "thrown NativeCallException claiming not-started was retried or not terminal");

            clock.Now = 60000;
            AssertYield(Tick(host, 2), 2, "tick 2 did not yield status 0");
            Assert(native.Calls == 1,
                "thrown NativeCallException (MayHaveStarted=false) was retried");

            host.OnUnload();
            Assert(native.Calls == 1, "OnUnload called the service after fault");
        }

        // ------------------------------------------------------------------
        // A retryable failure followed by a throwing attempt: the throw
        // ends the fixture immediately (2 calls total).
        // ------------------------------------------------------------------

        private static void ExceptionAfterRetryableStops()
        {
            FakeClock clock = new FakeClock();
            FakeLog log = new FakeLog();
            FakeNativeService native = new FakeNativeService();
            native.Started = false;
            native.Status = NativeCallStatus.NotReady;
            native.ThrowOnCall = 2;

            IManagedProgramV1 host = LoadWithClock(clock, log, native);

            clock.Now = 0;
            AssertYield(Tick(host, 1), 1, "tick 1 did not yield status 0");
            Assert(native.Calls == 1, "attempt 1 missing");
            Assert(CountContaining(log, "reader-fixture terminal") == 0,
                "retryable first failure was terminal");

            clock.Now = 1000;
            AssertYield(Tick(host, 2), 2, "tick 2 did not yield status 0");
            Assert(native.Calls == 2, "attempt 2 did not reach the service");
            Assert(Contains(log, "error=InvalidOperationException"),
                "second-attempt exception log line missing");
            Assert(Contains(log, "reason=service_exception"),
                "exception after retryable failure was not terminal");

            clock.Now = 60000;
            AssertYield(Tick(host, 3), 3, "tick 3 did not yield status 0");
            Assert(native.Calls == 2, "call made after exception terminal");
            AssertAllRequests(native);
            AssertTimeouts(native, 60000, 60000);

            host.OnUnload();
            Assert(native.Calls == 2, "OnUnload called the service");
        }

        // ------------------------------------------------------------------
        // Malformed response: the fake corrupts the echoed NativeId, so
        // NativeCalls.Call(NativeCallV1) itself converts the response to
        // BadState with Started set. The fixture sees possibly-started
        // and stops; no retry.
        // ------------------------------------------------------------------

        private static void MalformedResponseStops()
        {
            FakeClock clock = new FakeClock();
            FakeLog log = new FakeLog();
            FakeNativeService native = new FakeNativeService();
            native.Status = NativeCallStatus.Ok;
            native.Started = false;
            native.ReturnBits = 7UL;
            native.CorruptResponse = true;

            IManagedProgramV1 host = LoadWithClock(clock, log, native);

            clock.Now = 0;
            AssertYield(Tick(host, 1), 1, "tick 1 did not yield status 0");
            Assert(native.Calls == 1, "malformed-response tick did not reach the service exactly once");
            Assert(Contains(log,
                "status=BadState status_code=-7 may_have_started=True outcome=fault"),
                "malformed response was not surfaced as BadState/started");
            Assert(Contains(log, "reason=maybe_started"),
                "malformed response was not terminal maybe_started");
            AssertAllRequests(native);

            clock.Now = 60000;
            AssertYield(Tick(host, 2), 2, "tick 2 did not yield status 0");
            Assert(native.Calls == 1, "malformed response was retried");

            host.OnUnload();
            Assert(native.Calls == 1, "OnUnload called the service");
        }

        // ------------------------------------------------------------------
        // Admission deadline: at exactly 180000ms elapsed no call is
        // admitted (remaining budget <= 0), including when the deadline
        // passes during a retry cooldown.
        // ------------------------------------------------------------------

        private static void DeadlineBeforeFirstCall()
        {
            FakeClock clock = new FakeClock();
            FakeLog log = new FakeLog();
            FakeNativeService native = new FakeNativeService();

            IManagedProgramV1 host = LoadWithClock(clock, log, native);
            Assert(native.Calls == 0, "native call happened during OnLoad");

            clock.Now = 180000;
            AssertYield(Tick(host, 1), 1, "tick 1 did not yield status 0");
            Assert(native.Calls == 0, "call admitted at the admission deadline");
            Assert(Contains(log,
                "reader-fixture terminal tick=1 count=1 attempt=0 status=DeadlineExpired status_code=0 may_have_started=False outcome=fault reason=deadline_expired"),
                "deadline-expired terminal line missing or wrong");
            Assert(CountContaining(log, "reader-fixture attempt") == 0,
                "attempt logged for a call that was never admitted");

            clock.Now = 181000;
            AssertYield(Tick(host, 2), 2, "tick 2 did not yield status 0");
            Assert(native.Calls == 0, "call admitted after the deadline");

            host.OnUnload();
            Assert(native.Calls == 0, "OnUnload called the service");
            Assert(Contains(log,
                "reader-fixture unload ticks=2 cleanup=1 attempted=False calls=")
                && Contains(log, "outcome=fault terminal=True attempts=0 reason=deadline_expired"),
                "unload log line missing deadline outcome");
        }

        private static void DeadlineExpiresDuringCooldown()
        {
            FakeClock clock = new FakeClock();
            FakeLog log = new FakeLog();
            FakeNativeService native = new FakeNativeService();
            native.Status = NativeCallStatus.NotReady;
            native.Started = false;
            native.Clock = clock;
            native.AdvanceMillisecondsPerCall = 500;

            IManagedProgramV1 host = LoadWithClock(clock, log, native);

            // Attempt admitted at 179500ms (timeout clipped to 500ms);
            // the call completes at the deadline, so its cooldown would
            // end at 181000ms -- past the deadline.
            clock.Now = 179500;
            AssertYield(Tick(host, 1), 1, "tick 1 did not yield status 0");
            Assert(native.Calls == 1, "attempt 1 missing");
            Assert(clock.Now == 180000,
                "fake service did not advance the clock to the deadline");

            // The deadline is checked before the cooldown on every
            // tick: terminal now, not at cooldown end (181000ms).
            AssertYield(Tick(host, 2), 2, "tick 2 did not yield status 0");
            Assert(native.Calls == 1, "retry admitted at/after the deadline");
            Assert(Contains(log,
                "reader-fixture terminal tick=2 count=2 attempt=1 status=DeadlineExpired status_code=0 may_have_started=False outcome=fault reason=deadline_expired"),
                "deadline-during-cooldown terminal line missing or wrong");
            Assert(CountContaining(log, "reader-fixture wait") == 0,
                "wait line logged instead of immediate deadline terminal");
            AssertAllRequests(native);
            AssertTimeouts(native, 500);

            host.OnUnload();
            Assert(native.Calls == 1, "OnUnload called the service");
        }

        // ------------------------------------------------------------------
        // Per-call timeout is min(60000, remaining budget): 150000ms
        // elapsed -> 30000; 179999ms -> 1 (last admissible millisecond);
        // a retry admitted at 179000ms -> 1000.
        // ------------------------------------------------------------------

        private static void RemainingBudgetClipsTimeout()
        {
            // First-attempt clipping.
            FakeClock clockA = new FakeClock();
            FakeLog logA = new FakeLog();
            FakeNativeService nativeA = new FakeNativeService();
            nativeA.ReturnBits = 1UL;
            IManagedProgramV1 hostA = LoadWithClock(clockA, logA, nativeA);
            clockA.Now = 150000;
            AssertYield(Tick(hostA, 1), 1, "clip-A tick 1 did not yield status 0");
            Assert(nativeA.Calls == 1, "clip-A attempt missing");
            AssertTimeouts(nativeA, 30000);
            Assert(Contains(logA, "timeout_ms=30000 global_match=unavailable"),
                "clip-A attempt log missing clamped timeout");
            hostA.OnUnload();

            // Boundary: 1ms of budget remains, timeout exactly 1.
            FakeClock clockB = new FakeClock();
            FakeLog logB = new FakeLog();
            FakeNativeService nativeB = new FakeNativeService();
            nativeB.ReturnBits = 2UL;
            IManagedProgramV1 hostB = LoadWithClock(clockB, logB, nativeB);
            clockB.Now = 179999;
            AssertYield(Tick(hostB, 1), 1, "clip-B tick 1 did not yield status 0");
            Assert(nativeB.Calls == 1, "clip-B attempt at 179999ms was not admitted");
            AssertTimeouts(nativeB, 1);
            hostB.OnUnload();

            // Retry clipping.
            FakeClock clockC = new FakeClock();
            FakeLog logC = new FakeLog();
            FakeNativeService nativeC = new FakeNativeService();
            nativeC.Started = false;
            nativeC.StatusQueue.Enqueue(NativeCallStatus.NotReady);
            nativeC.StatusQueue.Enqueue(NativeCallStatus.Ok);
            IManagedProgramV1 hostC = LoadWithClock(clockC, logC, nativeC);
            clockC.Now = 0;
            AssertYield(Tick(hostC, 1), 1, "clip-C tick 1 did not yield status 0");
            clockC.Now = 179000;
            AssertYield(Tick(hostC, 2), 2, "clip-C tick 2 did not yield status 0");
            Assert(nativeC.Calls == 2, "clip-C retry missing");
            AssertTimeouts(nativeC, 60000, 1000);
            Assert(Contains(logC, "reason=success"),
                "clip-C retry success was not terminal");
            hostC.OnUnload();
            Assert(nativeC.Calls == 2, "OnUnload called the service");
        }

        // ------------------------------------------------------------------
        // After the terminal outcome the fixture keeps returning
        // YieldNextTick (ManagedStatus.Ok = 0) forever, logs a heartbeat
        // only every 120 delivered ticks, and never calls again.
        // ------------------------------------------------------------------

        private static void HeartbeatAfterTerminalKeepsYieldingStatus0()
        {
            FakeClock clock = new FakeClock();
            FakeLog log = new FakeLog();
            FakeNativeService native = new FakeNativeService();
            native.ReturnBits = 9UL;
            native.Started = false;

            IManagedProgramV1 host = LoadWithClock(clock, log, native);
            Assert(native.Calls == 0, "native call happened during OnLoad");

            clock.Now = 0;
            AssertYield(Tick(host, 1), 1, "tick 1 did not yield status 0");
            Assert(native.Calls == 1, "first tick did not attempt exactly once");
            Assert(CountContaining(log, "reader-fixture heartbeat") == 0,
                "heartbeat logged on the attempt tick itself");

            for (ulong index = 2; index <= 241; index++)
            {
                AssertYield(Tick(host, index), index,
                    "post-terminal tick did not yield status 0");
            }
            Assert(native.Calls == 1, "post-terminal ticks called the service");
            Assert(CountContaining(log, "reader-fixture attempt") == 1,
                "attempt logged more than once");
            Assert(CountContaining(log, "reader-fixture terminal") == 1,
                "terminal line was not emitted exactly once");
            Assert(CountContaining(log, "reader-fixture heartbeat") == 2,
                "heartbeats at ticks 120 and 240 missing (throttle broken)");
            Assert(Contains(log, "reader-fixture heartbeat tick=120 count=120"),
                "first heartbeat (tick 120) missing");
            Assert(Contains(log, "reader-fixture heartbeat tick=240 count=240"),
                "second heartbeat (tick 240) missing");
            Assert(CountContaining(log, "reader-fixture wait") == 0,
                "wait line logged after terminal outcome");

            host.OnUnload();
            Assert(native.Calls == 1, "OnUnload called the service");
            Assert(Contains(log,
                "reader-fixture unload ticks=241 cleanup=1 attempted=True calls=")
                && Contains(log, "outcome=ok terminal=True attempts=1 reason=success"),
                "unload log line missing or wrong after heartbeat run");
        }

        // ------------------------------------------------------------------
        // Global-match formatting only: no evidence -> "unavailable" even
        // when the supplied values happen to be equal. This formatter
        // reads nothing; production log lines always pass no evidence.
        // ------------------------------------------------------------------

        private static void GlobalMatchFormatter()
        {
            Assert(ReaderFixturePlugin.FormatGlobalMatch(42L, false, 42L) == "unavailable",
                "equal values without evidence must stay unavailable");
            Assert(ReaderFixturePlugin.FormatGlobalMatch(-5L, false, -5L) == "unavailable",
                "equal negative values without evidence must stay unavailable");
            Assert(ReaderFixturePlugin.FormatGlobalMatch(42L, true, 42L) == "match",
                "equal values with evidence must format as match");
            Assert(ReaderFixturePlugin.FormatGlobalMatch(42L, true, 43L) == "mismatch",
                "different values with evidence must format as mismatch");
        }

        // ------------------------------------------------------------------
        // Helpers and fakes.
        // ------------------------------------------------------------------

        private static IManagedProgramV1 LoadWithClock(
            FakeClock clock, FakeLog log, FakeNativeService native)
        {
            ReaderFixturePlugin plugin =
                new ReaderFixturePlugin(clock.ElapsedMilliseconds);
            IManagedProgramV1 host = plugin;
            host.OnLoad(new PluginContextV1(log, new FakeGame(), null, native));
            return host;
        }

        private static StepResultV1 Tick(IManagedProgramV1 host, ulong index)
        {
            return host.OnTick(new TickV1(index, 0.016, 0));
        }

        private static void AssertYield(StepResultV1 result, ulong index, string what)
        {
            Assert(result.Size == 16 && result.Status == ManagedStatus.Ok
                && result.TickCount == index, what);
        }

        private static void AssertAllRequests(FakeNativeService native)
        {
            Assert(native.Requests.Count == native.Calls && native.Calls >= 1,
                "fake service request recording is inconsistent");
            for (int index = 0; index < native.Requests.Count; index++)
            {
                NativeCallV1 request = native.Requests[index];
                Assert(request.NativeId == ExpectedNativeId,
                    "fixture called something other than the single tagged reader RVA");
                Assert(request.ArgumentCount == 0 && request.ReturnCount == 1
                    && request.Size == NativeCallV1.ByteSize
                    && request.Version == NativeCallV1.RecordVersion
                    && request.Flags == 0 && request.Status == 0
                    && request.Reserved == 0,
                    "tagged reader request header is wrong on call " + (index + 1));
                Assert(request.Arguments.Equals(new NativeArgumentSlotsV1()),
                    "tagged reader request carried nonzero arguments on call " + (index + 1));
                Assert(request.TimeoutMilliseconds >= 1
                    && request.TimeoutMilliseconds <= NativeCallV1.MaximumTimeoutMilliseconds,
                    "tagged reader request timeout out of range on call " + (index + 1));
            }
        }

        private static void AssertTimeouts(FakeNativeService native,
            params uint[] expectedTimeouts)
        {
            Assert(native.Requests.Count == expectedTimeouts.Length,
                "call count does not match expected timeout list length");
            for (int index = 0; index < expectedTimeouts.Length; index++)
            {
                Assert(native.Requests[index].TimeoutMilliseconds == expectedTimeouts[index],
                    "call " + (index + 1) + " timeout was not clamped as expected");
            }
        }

        private static bool Contains(FakeLog log, string substring)
        {
            lock (log.Messages)
            {
                for (int index = 0; index < log.Messages.Count; index++)
                {
                    if (log.Messages[index] != null
                        && log.Messages[index].IndexOf(substring, StringComparison.Ordinal) >= 0)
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
                        && log.Messages[index].IndexOf(substring, StringComparison.Ordinal) >= 0)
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

        private sealed class FakeClock
        {
            internal long Now;

            internal long ElapsedMilliseconds()
            {
                return Now;
            }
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

        private sealed class FakeNativeService : MarshalByRefObject, INativeCallServiceV1
        {
            internal int Calls;
            internal readonly List<NativeCallV1> Requests = new List<NativeCallV1>();
            internal NativeCallV1 LastRequest;
            internal readonly Queue<NativeCallStatus> StatusQueue =
                new Queue<NativeCallStatus>();
            internal NativeCallStatus Status = NativeCallStatus.Ok;
            internal ulong ReturnBits;
            internal bool Started;
            internal bool Throw;
            internal int ThrowOnCall;
            internal bool ThrowNativeCallException;
            internal bool CorruptResponse;
            internal FakeClock Clock;
            internal long AdvanceMillisecondsPerCall;

            public NativeCallV1 Call(NativeCallV1 request)
            {
                Calls++;
                Requests.Add(request);
                LastRequest = request;
                if (Clock != null && AdvanceMillisecondsPerCall != 0)
                {
                    Clock.Now += AdvanceMillisecondsPerCall;
                }
                if (ThrowNativeCallException)
                {
                    // Deliberately claims MayHaveStarted=false: the
                    // fixture must still stop, because ANY thrown call
                    // is uncertain.
                    throw new Rage.Native.NativeCallException(
                        NativeCallStatus.TimedOut, "FakeNativeService.Call", false);
                }
                if (Throw || (ThrowOnCall != 0 && Calls == ThrowOnCall))
                {
                    throw new InvalidOperationException("synthetic reader service fault");
                }

                NativeCallStatus status = StatusQueue.Count > 0
                    ? StatusQueue.Dequeue() : Status;
                NativeCallV1 response = request;
                response.Returns = new NativeReturnSlotsV1();
                response.Status = (int)status;
                response.Flags = Started ? NativeCallV1.StartedFlag : 0U;
                if (status == NativeCallStatus.Ok)
                {
                    response.Returns.Slot00 = ReturnBits;
                }
                if (CorruptResponse)
                {
                    response.NativeId = request.NativeId ^ 1UL;
                }
                return response;
            }

            public override object InitializeLifetimeService()
            {
                return null;
            }
        }
    }
}
