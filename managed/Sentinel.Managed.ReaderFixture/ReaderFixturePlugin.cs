using System;
using System.Diagnostics;
using System.Globalization;
using System.Threading;
using Sentinel;
using Sentinel.Managed.Contract;

[assembly: SentinelPlugin("Sentinel.Managed.ReaderFixture", Version = "0.1.0")]
[assembly: Rage.Attributes.Plugin("Sentinel.Managed.ReaderFixture")]

namespace Sentinel.Managed.ReaderFixture
{
    /// <summary>
    /// Diagnostic reader fixture; its only native operation is the tagged
    /// explicit-RVA call for ReaderRva (0x03E85810) as a copied NativeCallV1
    /// (0 args, 1 return) via the bound INativeCallServiceV1. Transport:
    /// NativeFunction.Call hardcodes a 5000ms timeout (no overload) and the
    /// typed NativeCalls.Call(NativeId,...) needs a catalog entry the tagged
    /// selector lacks, so the fixture sends the record itself through the
    /// public NativeCalls.Call(NativeCallV1), the Rage facade's own transport.
    /// Policy: attempt on tick 1, at most 3 attempts, per-call timeout
    /// min(60000, remaining budget), retry after 1s only on NotReady/TimedOut
    /// with StartedFlag clear; all else terminal. No admission at/after the
    /// 180s deadline from OnLoad; timeouts are host-honored request fields,
    /// an in-flight synchronous call cannot be interrupted by the fixture.
    /// Ticks always yield; logs: attempts, one wait/cooldown, heartbeats at
    /// 1/120/240..., one terminal line. global_match stays unavailable.
    /// </summary>
    public sealed class ReaderFixturePlugin : Rage.Plugin
    {
        /// <summary>The only RVA this fixture ever calls (zero arguments, one scalar return).</summary>
        public const ulong ReaderRva = 0x03E85810UL;

        /// <summary>Wire NativeId: fixed tag 0x5256410000000000 | (uint)ReaderRva.</summary>
        public const ulong ReaderNativeId = 0x5256410000000000UL | ReaderRva;

        /// <summary>Per-call timeout cap; equals NativeCallV1.MaximumTimeoutMilliseconds.</summary>
        public const uint PerCallTimeoutMilliseconds = 60000;

        /// <summary>Maximum service calls per plugin instance.</summary>
        public const int MaxAttempts = 3;

        /// <summary>Monotonic cooldown between a provably-not-started failure and its retry.</summary>
        public const long RetryCooldownMilliseconds = 1000;

        /// <summary>Hard total admission budget from OnLoad; no call starts at or after it.</summary>
        public const long AdmissionDeadlineMilliseconds = 180000;

        /// <summary>Heartbeat log cadence, in delivered ticks.</summary>
        public const ulong HeartbeatTickInterval = 120;

        private static long _tickCountStatic;
        private static long _cleanupAttemptCountStatic;
        private static long _callAttemptCountStatic;

        private readonly Stopwatch _stopwatch = new Stopwatch();
        private readonly Func<long> _elapsedMilliseconds;

        private PluginContext _context;
        private long _loadElapsedMilliseconds;
        private ulong _tickCount;
        private ulong _cleanupAttempts;
        private int _attempts;
        private bool _terminal;
        private string _outcome;
        private string _terminalReason;
        private long _nextAttemptAtMilliseconds;
        private bool _waitLogged;

        /// <summary>Production entry point: monotonic Stopwatch clock from OnLoad.</summary>
        public ReaderFixturePlugin()
            : this(null)
        {
        }

        /// <summary>
        /// Diagnostic constructor: injects the monotonic millisecond
        /// clock read at OnLoad and on every tick (must be monotonic
        /// and must not throw). Null selects the default Stopwatch.
        /// The production entry point remains the parameterless ctor.
        /// </summary>
        public ReaderFixturePlugin(Func<long> elapsedMillisecondsProvider)
        {
            if (elapsedMillisecondsProvider != null)
            {
                _elapsedMilliseconds = elapsedMillisecondsProvider;
            }
            else
            {
                _elapsedMilliseconds = () => _stopwatch.ElapsedMilliseconds;
            }
        }

        /// <summary>Total ticks seen by any instance in this AppDomain.</summary>
        public static ulong TickCount
        {
            get { return (ulong)Interlocked.Read(ref _tickCountStatic); }
        }

        /// <summary>Total OnUnload calls seen in this AppDomain.</summary>
        public static ulong CleanupAttemptCount
        {
            get { return (ulong)Interlocked.Read(ref _cleanupAttemptCountStatic); }
        }

        /// <summary>Total native calls started in this AppDomain (at most MaxAttempts per instance).</summary>
        public static ulong CallAttemptCount
        {
            get { return (ulong)Interlocked.Read(ref _callAttemptCountStatic); }
        }

        /// <summary>
        /// Formats a raw-vs-global comparison for a caller that supplies
        /// host evidence. Without evidence it returns "unavailable" and
        /// claims nothing; the plugin itself never supplies evidence, so
        /// its production log lines always carry global_match=unavailable.
        /// </summary>
        public static string FormatGlobalMatch(long rawValue, bool hostEvidenceAvailable, long hostGlobalValue)
        {
            if (!hostEvidenceAvailable) return "unavailable";
            return rawValue == hostGlobalValue ? "match" : "mismatch";
        }

        public override void OnLoad(PluginContext context)
        {
            _context = context;
            if (!_stopwatch.IsRunning) _stopwatch.Start();
            _loadElapsedMilliseconds = _elapsedMilliseconds();
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "reader-fixture load contract={0} rva=0x{1:X8} native_id=0x{2:X16} timeout_ms={3} max_attempts={4} cooldown_ms={5} deadline_ms={6} heartbeat_ticks={7}",
                context != null ? context.ContractVersion : 0,
                ReaderRva,
                ReaderNativeId,
                PerCallTimeoutMilliseconds,
                MaxAttempts,
                RetryCooldownMilliseconds,
                AdmissionDeadlineMilliseconds,
                HeartbeatTickInterval));
        }

        public override StepResult OnTick(Tick tick)
        {
            _tickCount++;
            ulong count = _tickCount;
            Interlocked.Increment(ref _tickCountStatic);
            long elapsed = ElapsedMilliseconds();
            bool loggedThisTick = false;

            if (!_terminal)
            {
                // Deadline first, every tick: once the budget is gone
                // the fixture ends immediately, even mid-cooldown.
                long remaining = AdmissionDeadlineMilliseconds - elapsed;
                if (remaining <= 0)
                {
                    _outcome = "fault";
                    MarkTerminal(tick, count, elapsed,
                        "DeadlineExpired", "0", "False", "deadline_expired");
                    loggedThisTick = true;
                }
                else if (_attempts == 0 || elapsed >= _nextAttemptAtMilliseconds)
                {
                    loggedThisTick = AttemptCall(tick, count);
                }
                else if (!_waitLogged)
                {
                    _waitLogged = true;
                    TryLog(string.Format(
                        CultureInfo.InvariantCulture,
                        "reader-fixture wait tick={0} count={1} attempts={2} elapsed_ms={3} next_attempt_at_ms={4} outcome=pending",
                        tick.Index, count, _attempts, elapsed, _nextAttemptAtMilliseconds));
                    loggedThisTick = true;
                }
            }

            if (!loggedThisTick
                && (count == 1 || count % HeartbeatTickInterval == 0))
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "reader-fixture heartbeat tick={0} count={1} elapsed_ms={2} attempts={3} terminal={4} outcome={5}",
                    tick.Index, count, elapsed, _attempts, _terminal,
                    _outcome ?? "pending"));
            }

            return StepResult.YieldNextTick(count);
        }

        public override void OnUnload()
        {
            _cleanupAttempts++;
            ulong cleanupAttempts = _cleanupAttempts;
            Interlocked.Increment(ref _cleanupAttemptCountStatic);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "reader-fixture unload ticks={0} cleanup={1} attempted={2} calls={3} outcome={4} terminal={5} attempts={6} reason={7}",
                _tickCount,
                cleanupAttempts,
                _attempts > 0,
                CallAttemptCount,
                _outcome ?? "not_attempted",
                _terminal,
                _attempts,
                _terminalReason ?? "none"));
        }

        private long ElapsedMilliseconds()
        {
            long elapsed = _elapsedMilliseconds() - _loadElapsedMilliseconds;
            return elapsed < 0 ? 0 : elapsed;
        }

        private bool AttemptCall(Tick tick, ulong count)
        {
            // Admission is decided on a fresh clock read; the timeout
            // is clamped to the budget remaining at that moment.
            long elapsedAtAdmission = ElapsedMilliseconds();
            long remainingMilliseconds =
                AdmissionDeadlineMilliseconds - elapsedAtAdmission;
            if (remainingMilliseconds <= 0)
            {
                _outcome = "fault";
                MarkTerminal(tick, count, elapsedAtAdmission,
                    "DeadlineExpired", "0", "False", "deadline_expired");
                return true;
            }

            _attempts++;
            int attempt = _attempts;
            Interlocked.Increment(ref _callAttemptCountStatic);
            _waitLogged = false;
            uint timeoutMilliseconds = (uint)(remainingMilliseconds < PerCallTimeoutMilliseconds
                ? remainingMilliseconds : (long)PerCallTimeoutMilliseconds);

            if (_context == null || _context.Native == null)
            {
                // Unreachable on the lifecycle path; permanent refusal.
                _outcome = "fault";
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "reader-fixture attempt tick={0} count={1} attempt={2} rva=0x{3:X8} status=Unsupported status_code={4} may_have_started=False outcome=fault error=missing_context raw=unavailable elapsed_ms={5} timeout_ms={6} global_match=unavailable",
                    tick.Index, count, attempt, ReaderRva,
                    (int)NativeCallStatus.Unsupported, elapsedAtAdmission,
                    timeoutMilliseconds));
                MarkTerminal(tick, count, ElapsedMilliseconds(),
                    "Unsupported",
                    ((int)NativeCallStatus.Unsupported).ToString(CultureInfo.InvariantCulture),
                    "False", "missing_context");
                return true;
            }

            NativeCallV1 request = new NativeCallV1();
            request.Size = NativeCallV1.ByteSize;
            request.Version = NativeCallV1.RecordVersion;
            request.NativeId = ReaderNativeId;
            request.ArgumentCount = 0;
            request.ReturnCount = 1;
            request.TimeoutMilliseconds = timeoutMilliseconds;

            NativeCallV1 response;
            try
            {
                response = _context.Native.Call(request);
            }
            catch (Exception ex)
            {
                // Any thrown call is possibly started: terminal, never
                // retried. Only the exception type is logged.
                _outcome = "fault";
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "reader-fixture attempt tick={0} count={1} attempt={2} rva=0x{3:X8} status=Unknown status_code=unavailable may_have_started=unknown outcome=fault error={4} raw=unavailable elapsed_ms={5} timeout_ms={6} global_match=unavailable",
                    tick.Index, count, attempt, ReaderRva,
                    ex.GetType().Name, elapsedAtAdmission, timeoutMilliseconds));
                MarkTerminal(tick, count, ElapsedMilliseconds(),
                    "Unknown", "unavailable", "unknown", "service_exception");
                return true;
            }

            bool started = (response.Flags & NativeCallV1.StartedFlag) != 0;
            NativeCallStatus status = (NativeCallStatus)response.Status;
            string statusCode = ((int)status).ToString(CultureInfo.InvariantCulture);
            long elapsedAfter = ElapsedMilliseconds();

            if (status == NativeCallStatus.Ok)
            {
                long raw = unchecked((long)response.Returns.Slot00);
                _outcome = "ok";
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "reader-fixture attempt tick={0} count={1} attempt={2} rva=0x{3:X8} status=Ok status_code=0 may_have_started={4} outcome=ok raw={5} raw_hex=0x{6} elapsed_ms={7} timeout_ms={8} global_match=unavailable",
                    tick.Index, count, attempt, ReaderRva, started, raw,
                    unchecked((ulong)raw).ToString("X16", CultureInfo.InvariantCulture),
                    elapsedAfter, timeoutMilliseconds));
                MarkTerminal(tick, count, elapsedAfter,
                    "Ok", "0", started.ToString(), "success");
                return true;
            }

            _outcome = "fault";
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "reader-fixture attempt tick={0} count={1} attempt={2} rva=0x{3:X8} status={4} status_code={5} may_have_started={6} outcome=fault raw=unavailable elapsed_ms={7} timeout_ms={8} global_match=unavailable",
                tick.Index, count, attempt, ReaderRva, status, statusCode,
                started, elapsedAfter, timeoutMilliseconds));

            if (started)
            {
                MarkTerminal(tick, count, elapsedAfter,
                    status.ToString(), statusCode, "True", "maybe_started");
            }
            else if (status == NativeCallStatus.NotReady
                || status == NativeCallStatus.TimedOut)
            {
                if (attempt >= MaxAttempts)
                {
                    MarkTerminal(tick, count, elapsedAfter,
                        status.ToString(), statusCode, "False",
                        "attempts_exhausted");
                }
                else
                {
                    // Cooldown from completion, not admission.
                    _nextAttemptAtMilliseconds =
                        elapsedAfter + RetryCooldownMilliseconds;
                }
            }
            else
            {
                MarkTerminal(tick, count, elapsedAfter,
                    status.ToString(), statusCode, "False",
                    "permanent_status");
            }
            return true;
        }

        private void MarkTerminal(Tick tick, ulong count, long elapsed,
            string status, string statusCode, string mayHaveStarted, string reason)
        {
            if (_terminal) return;
            _terminal = true;
            _terminalReason = reason;
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "reader-fixture terminal tick={0} count={1} attempt={2} status={3} status_code={4} may_have_started={5} outcome={6} reason={7} elapsed_ms={8} calls={9}",
                tick.Index, count, _attempts, status, statusCode,
                mayHaveStarted, _outcome ?? "fault", reason, elapsed,
                CallAttemptCount));
        }

        private void TryLog(string message)
        {
            try
            {
                if (_context != null && _context.Log != null)
                {
                    _context.Log.Write(message);
                }
            }
            catch (Exception)
            {
            }
        }
    }
}
