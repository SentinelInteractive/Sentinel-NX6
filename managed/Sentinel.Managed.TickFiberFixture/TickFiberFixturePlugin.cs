using System;
using System.Collections.Generic;
using System.Globalization;
using System.Threading;
using Rage;
using Sentinel;

[assembly: SentinelPlugin("Sentinel.Managed.TickFiberFixture", Version = "0.1.0")]
[assembly: Rage.Attributes.Plugin("Sentinel.Managed.TickFiberFixture")]

namespace Sentinel.Managed.TickFiberFixture
{
    public sealed class TickFiberFixturePlugin : Rage.Plugin
    {
        public const int ShortWaitMilliseconds = 25;
        public const ulong HeartbeatTickInterval = 120;
        public const int MaximumHeartbeatLines = 180;
        public const int MaximumDiagnosticBytes = 60000;

        private const int FinalLogReserveBytes = 2048;
        private readonly object _callbackGate = new object();
        private readonly object _stateGate = new object();
        private readonly List<Transition> _transitions = new List<Transition>();
        private PluginContext _context;
        private GameFiber _a;
        private GameFiber _b;
        private ulong _delivered;
        private ulong _lastIndex;
        private ulong _aSlices;
        private ulong _bSlices;
        private ulong _transitionSequence;
        private ulong _parkObservedAt;
        private int _aFinally;
        private int _bFinally;
        private int _wakeCalls;
        private int _stopCalls;
        private int _heartbeatLines;
        private int _logBytes;
        private double _tickElapsedSeconds;
        private double _bWaitStartedAtSeconds;
        private double _bTimedWaitElapsedMilliseconds;
        private string _bState = "registered";
        private bool _unloaded;
        private bool _logClosed;
        private bool _heartbeatSuppressed;

        public override void OnLoad(PluginContext context)
        {
            lock (_callbackGate)
            {
                _context = context;
                TryLog(string.Format(CultureInfo.InvariantCulture,
                    "tick-fiber-fixture load contract={0} tid={1} wait_ms={2} heartbeat_ticks={3} heartbeat_limit={4} diagnostic_bytes={5}",
                    context != null ? context.ContractVersion : 0,
                    Thread.CurrentThread.ManagedThreadId, ShortWaitMilliseconds,
                    HeartbeatTickInterval, MaximumHeartbeatLines, MaximumDiagnosticBytes));
                _a = GameFiber.StartNew(RunA, "tick-fiber-A");
                _b = GameFiber.StartNew(RunB, "tick-fiber-B");
            }
        }

        public override StepResult OnTick(Tick tick)
        {
            lock (_callbackGate)
            {
                if (_unloaded) return StepResult.Completed(_delivered);
                _delivered++;
                _lastIndex = tick.Index;
                if (tick.DeltaSeconds > 0 && !double.IsInfinity(tick.DeltaSeconds))
                {
                    double sum = _tickElapsedSeconds + tick.DeltaSeconds;
                    _tickElapsedSeconds = double.IsInfinity(sum) ? double.MaxValue : sum;
                }

                // Advance precedes this callback. Only here can buffered body
                // events be stamped with the grant's actual delivered tick.
                FlushTransitions("advance", tick.Index);

                bool wake = false;
                bool stop = false;
                lock (_stateGate)
                {
                    if (_bState == "parked" && _wakeCalls == 0)
                    {
                        if (_parkObservedAt == 0) _parkObservedAt = _delivered;
                        else if (_delivered > _parkObservedAt) wake = true;
                    }
                    stop = _bState == "stop_wait" && _stopCalls == 0;
                }
                if (wake)
                {
                    _b.Wake();
                    lock (_stateGate)
                    {
                        _wakeCalls++;
                        _bState = "wake_pending";
                    }
                    TryLog(string.Format(CultureInfo.InvariantCulture,
                        "tick-fiber-fixture control action=wake index={0} delivered={1} tid={2} b_slices={3}",
                        tick.Index, _delivered, Thread.CurrentThread.ManagedThreadId, _bSlices));
                }
                if (stop)
                {
                    _stopCalls++;
                    _b.Stop();
                    FlushTransitions("stop", tick.Index);
                    TryLog(string.Format(CultureInfo.InvariantCulture,
                        "tick-fiber-fixture control action=stop index={0} delivered={1} tid={2} b_slices={3} b_alive={4}",
                        tick.Index, _delivered, Thread.CurrentThread.ManagedThreadId,
                        _bSlices, _b.IsAlive));
                }

                if (_delivered == 1 || _delivered % HeartbeatTickInterval == 0)
                {
                    Heartbeat(tick);
                }
                return StepResult.YieldNextTick(_delivered);
            }
        }

        public override void OnUnload()
        {
            lock (_callbackGate)
            {
                if (_unloaded) return;
                _unloaded = true;

                // The contract adapter already joined StopAll before calling
                // this hook. These public stops repeat cleanup idempotently.
                if (_a != null) _a.Stop();
                if (_b != null) _b.Stop();
                lock (_stateGate)
                {
                    if (_bSlices == 0) _bState = "not_started";
                }
                FlushTransitions("unload", _lastIndex);
                TryLog(string.Format(CultureInfo.InvariantCulture,
                    "tick-fiber-fixture unload last_index={0} delivered={1} tid={2} a_slices={3} b_slices={4} a_finally={5} b_finally={6} a_alive={7} b_alive={8} b_state={9} wake={10} stop={11} heartbeats={12} suppressed={13} tick_elapsed_s={14:G17} wait_elapsed_ms={15:G17}",
                    _lastIndex, _delivered, Thread.CurrentThread.ManagedThreadId,
                    _aSlices, _bSlices, _aFinally, _bFinally,
                    _a != null && _a.IsAlive, _b != null && _b.IsAlive,
                    _bState, _wakeCalls, _stopCalls, _heartbeatLines, _heartbeatSuppressed,
                    _tickElapsedSeconds, _bTimedWaitElapsedMilliseconds));
                _logClosed = true;
                _context = null;
            }
        }

        private void RunA()
        {
            try
            {
                while (true)
                {
                    lock (_stateGate)
                    {
                        _aSlices++;
                        if (_aSlices == 1) RecordTransition("A", "yielding", _aSlices, _a);
                    }
                    GameFiber.Yield();
                }
            }
            finally
            {
                lock (_stateGate)
                {
                    _aFinally++;
                    RecordTransition("A", "stopped", _aSlices, _a);
                }
            }
        }

        private void RunB()
        {
            try
            {
                SetBState("timed_wait");
                GameFiber.Wait(ShortWaitMilliseconds);
                SetBState("parked");
                GameFiber.Wait();
                SetBState("stop_wait");
                GameFiber.Wait();
                throw new InvalidOperationException("The stop probe resumed without a stop request.");
            }
            finally
            {
                lock (_stateGate)
                {
                    _bFinally++;
                    _bState = "stopped";
                    RecordTransition("B", _bState, _bSlices, _b);
                }
            }
        }

        private void SetBState(string state)
        {
            lock (_stateGate)
            {
                _bSlices++;
                _bState = state;
                RecordTransition("B", state, _bSlices, _b);
            }
        }

        // Caller holds _stateGate; bodies never call the host's log sink.
        private void RecordTransition(string fiber, string state, ulong slices, GameFiber facade)
        {
            _transitionSequence++;
            _transitions.Add(new Transition
            {
                Sequence = _transitionSequence,
                Fiber = fiber,
                State = state,
                Slices = slices,
                ThreadId = Thread.CurrentThread.ManagedThreadId,
                Current = object.ReferenceEquals(GameFiber.Current, facade),
                CanSleep = GameFiber.CanSleepNow
            });
        }

        private void FlushTransitions(string phase, ulong index)
        {
            Transition[] pending;
            lock (_stateGate)
            {
                pending = _transitions.ToArray();
                _transitions.Clear();
            }
            for (int i = 0; i < pending.Length; i++)
            {
                Transition item = pending[i];
                if (item.Fiber == "B" && item.State == "timed_wait")
                {
                    _bWaitStartedAtSeconds = _tickElapsedSeconds;
                }
                else if (item.Fiber == "B" && item.State == "parked")
                {
                    double elapsed = (_tickElapsedSeconds - _bWaitStartedAtSeconds) * 1000;
                    _bTimedWaitElapsedMilliseconds = double.IsInfinity(elapsed) ? double.MaxValue : elapsed;
                }
                TryLog(string.Format(CultureInfo.InvariantCulture,
                    "tick-fiber-fixture transition phase={0} {1}={2} delivered={3} seq={4} fiber={5} state={6} slices={7} tid={8} current={9} can_sleep={10} tick_elapsed_s={11:G17} wait_elapsed_ms={12:G17}",
                    phase, phase == "unload" ? "last_index" : "index", index,
                    _delivered, item.Sequence, item.Fiber, item.State, item.Slices,
                    item.ThreadId, item.Current, item.CanSleep,
                    _tickElapsedSeconds, _bTimedWaitElapsedMilliseconds));
            }
        }

        private void Heartbeat(Tick tick)
        {
            if (_heartbeatSuppressed) return;
            string message;
            lock (_stateGate)
            {
                message = string.Format(CultureInfo.InvariantCulture,
                    "tick-fiber-fixture heartbeat index={0} delivered={1} delta_s={2:G17} tid={3} a_slices={4} b_slices={5} b_state={6} wake={7} stop={8} tick_elapsed_s={9:G17} wait_elapsed_ms={10:G17}",
                    tick.Index, _delivered, tick.DeltaSeconds,
                    Thread.CurrentThread.ManagedThreadId, _aSlices, _bSlices,
                    _bState, _wakeCalls, _stopCalls,
                    _tickElapsedSeconds, _bTimedWaitElapsedMilliseconds);
            }
            if (_heartbeatLines < MaximumHeartbeatLines
                && _logBytes + message.Length + 1 <= MaximumDiagnosticBytes - FinalLogReserveBytes)
            {
                _heartbeatLines++;
                TryLog(message);
            }
            else
            {
                _heartbeatSuppressed = true;
                TryLog(string.Format(CultureInfo.InvariantCulture,
                    "tick-fiber-fixture heartbeat_suppressed index={0} delivered={1} limit={2}",
                    tick.Index, _delivered, MaximumHeartbeatLines));
            }
        }

        private void TryLog(string message)
        {
            if (_logClosed) return;
            // Every field is fixed ASCII text or an invariant numeric value.
            // Count attempted writes too; a throwing sink cannot reset budget.
            _logBytes += message.Length + 1;
            try
            {
                if (_context != null && _context.Log != null) _context.Log.Write(message);
            }
            catch (Exception)
            {
            }
        }

        private sealed class Transition
        {
            internal ulong Sequence;
            internal string Fiber;
            internal string State;
            internal ulong Slices;
            internal int ThreadId;
            internal bool Current;
            internal bool CanSleep;
        }
    }
}
