using System;
using System.Threading;

namespace Sentinel
{
    // Runtime half of Rage.GameFiber. The public facade lives in the separate
    // Sentinel.Rage assembly; this type keeps the host scheduler independent
    // of that assembly and avoids a project-reference cycle.
    //
    // Invariant/limitation: this API cannot suspend one arbitrary stack to
    // run another on a single CLR thread, so each live fiber parks its own
    // ordinary managed thread and resumes that same thread only on scheduler
    // grants. Stacks never migrate; no CLR/Windows fiber switching is used.
    internal sealed class SyntheticFiber
    {
        private readonly object _gate = new object();
        private ThreadStart _body;
        private FiberScheduler _scheduler;
        private readonly object _ownerFacade;
        private Thread _thread;
        private PluginContext _context;
        private bool _started;
        private bool _stopRequested;
        private int _state;
        private ulong _notBeforeActivation;
        private ulong _activationAtGrant;
        private long _clockAtGrantTicks;
        private long _deadlineTicks;
        private ulong _grantSequence;
        private ulong _completedGrant;
        private Exception _stepError;
        private string _name;
#if SENTINEL_FIBER_TESTS
        internal static Action<SyntheticFiber> TerminalPublished;
#endif

        private const int Created = 0;
        private const int Ready = 1;
        private const int TimedWait = 2;
        private const int Parked = 3;
        private const int Running = 4;
        private const int Completed = 5;
        private const int Stopped = 6;
        private const int Faulted = 7;

        internal SyntheticFiber(ThreadStart start, FiberScheduler scheduler,
            object ownerFacade, string name)
        {
            if (start == null)
            {
                throw new ArgumentNullException("start");
            }
            if (scheduler == null)
            {
                throw new ArgumentNullException("scheduler");
            }
            _body = start;
            _scheduler = scheduler;
            _ownerFacade = ownerFacade;
            _name = name;
            _state = Created;
        }

        internal object OwnerFacade { get { return _ownerFacade; } }
        internal bool IsAlive { get { lock (_gate) { return _thread != null && _thread.IsAlive; } } }
        internal bool IsRunning { get { lock (_gate) { return _state == Running; } } }

        internal string Name
        {
            get { lock (_gate) { return _name; } }
            set { lock (_gate) { _name = value; } }
        }

        internal Exception TakeStepError()
        {
            lock (_gate)
            {
                Exception error = _stepError;
                _stepError = null;
                return error;
            }
        }

        internal bool IsFinished
        {
            get
            {
                lock (_gate)
                {
                    return _state == Completed || _state == Stopped || _state == Faulted;
                }
            }
        }

        internal void Start()
        {
            if (!object.ReferenceEquals(ManagedRuntimeContext.CurrentScheduler, _scheduler))
            {
                throw new InvalidOperationException("A managed fiber must start in its owning plugin context.");
            }
            _scheduler.Register(this);
        }

        internal void Stop()
        {
            FiberScheduler scheduler;
            lock (_gate) { scheduler = _scheduler; }
            if (scheduler != null) scheduler.RequestStop(this);
            if (ManagedRuntimeContext.CurrentFiber != null)
            {
                return;
            }
            JoinAndDispose();
        }

        // Wake only records readiness for a later grant; it never releases
        // the parked thread. False unless TimedWait/Parked.
        internal bool Wake()
        {
            FiberScheduler scheduler;
            lock (_gate) { scheduler = _scheduler; }
            return scheduler != null && scheduler.RequestWake(this);
        }

        internal bool RequestWakeLocked(ulong activationAtWake)
        {
            lock (_gate)
            {
                if (_stopRequested || (_state != TimedWait && _state != Parked))
                {
                    return false;
                }
                _state = Ready;
                _deadlineTicks = 0;
                _notBeforeActivation = activationAtWake == ulong.MaxValue
                    ? ulong.MaxValue
                    : activationAtWake + 1;
                // Deliberately no PulseAll: resuming the parked thread here
                // would let it run outside a scheduler tick grant.
                return true;
            }
        }

        internal void SuspendYield()
        {
            Suspend(0, false);
        }

        internal void SuspendTimed(int milliseconds)
        {
            Suspend(milliseconds, false);
        }

        internal void SuspendIndefinite()
        {
            Suspend(0, true);
        }

        private void Suspend(int milliseconds, bool parkIndefinitely)
        {
            if (!object.ReferenceEquals(ManagedRuntimeContext.CurrentFiber, this)
                || !object.ReferenceEquals(Thread.CurrentThread, _thread))
            {
                throw new InvalidOperationException("Only the currently running managed fiber can suspend itself.");
            }
            lock (_gate)
            {
                if (_state != Running)
                {
                    throw new InvalidOperationException("Only the currently running managed fiber can suspend itself.");
                }
                if (_stopRequested)
                {
                    throw new FiberStopRequestedException();
                }
                _notBeforeActivation = _activationAtGrant == ulong.MaxValue
                    ? ulong.MaxValue
                    : _activationAtGrant + 1;
                if (parkIndefinitely)
                {
                    _state = Parked;
                    _deadlineTicks = long.MaxValue;
                }
                else if (milliseconds > 0)
                {
                    _state = TimedWait;
                    _deadlineTicks = AddSaturated(_clockAtGrantTicks,
                        (long)milliseconds * TimeSpan.TicksPerMillisecond);
                }
                else
                {
                    // Yield, Sleep(0) and Wait(0): eligible at the next tick.
                    _state = Ready;
                    _deadlineTicks = 0;
                }
                ulong myGrant = _grantSequence;
                _completedGrant = myGrant;
                Monitor.PulseAll(_gate);
                while (!_stopRequested && _grantSequence == myGrant)
                {
                    Monitor.Wait(_gate);
                }
                if (_stopRequested)
                {
                    throw new FiberStopRequestedException();
                }
                _state = Running;
            }
        }

        internal void StartWorker(PluginContext context, FiberScheduler scheduler,
            ulong earliestActivation)
        {
            lock (_gate)
            {
                if (_started || _state != Created || !object.ReferenceEquals(scheduler, _scheduler))
                {
                    throw new InvalidOperationException("The managed fiber cannot be started in its current state.");
                }
                _started = true;
                _context = context;
                _notBeforeActivation = earliestActivation;
                _state = Ready;
                _thread = new Thread(Run);
                _thread.IsBackground = true;
                _thread.Name = string.IsNullOrEmpty(_name) ? "SentinelManagedFiber" : _name;
                try
                {
                    _thread.Start();
                }
                catch
                {
                    _state = Stopped;
                    throw;
                }
            }
        }

        internal bool IsEligible(ulong activation, long clockTicks)
        {
            lock (_gate)
            {
                return IsEligibleLocked(activation, clockTicks);
            }
        }

        private bool IsEligibleLocked(ulong activation, long clockTicks)
        {
            if (_stopRequested || activation < _notBeforeActivation)
            {
                return false;
            }
            if (_state == Ready)
            {
                return true;
            }
            if (_state == TimedWait)
            {
                return clockTicks >= _deadlineTicks;
            }
            // Parked fibers become eligible only through RequestWakeLocked,
            // which moves them to Ready; Running/Created/terminal never are.
            return false;
        }

        // One generation grant; waits for that same generation to ack by
        // suspending or terminating (state-based, so no stale signal).
        internal bool GrantStep(ulong activation, long clockTicks)
        {
            lock (_gate)
            {
                if (!IsEligibleLocked(activation, clockTicks))
                {
                    return false;
                }
                _activationAtGrant = activation;
                _clockAtGrantTicks = clockTicks;
                _grantSequence++;
                ulong grant = _grantSequence;
                Monitor.PulseAll(_gate);
                while (_completedGrant < grant)
                {
                    Monitor.Wait(_gate);
                }
                return true;
            }
        }

        // Cooperative only: sets the flag and pulses; a running body is
        // never interrupted and no grant is acked early. Parked bodies
        // unwind at their suspension point, so StopAll finally blocks run
        // concurrently across fiber threads. Swallowing the resulting
        // stop exception resumes uncontrolled running until the next
        // suspension point.
        internal void RequestStop()
        {
            lock (_gate)
            {
                if (_state == Completed || _state == Stopped || _state == Faulted)
                {
                    return;
                }
                _stopRequested = true;
                if (_state == Created)
                {
                    _state = Stopped;
                }
                Monitor.PulseAll(_gate);
            }
        }

        internal void JoinAndDispose()
        {
            Thread thread;
            lock (_gate) { thread = _thread; }
            if (thread != null && !object.ReferenceEquals(thread, Thread.CurrentThread)
                && ManagedRuntimeContext.CurrentFiber == null)
            {
                thread.Join();
            }
        }

        private void Run()
        {
            int completedState = Completed;
            Exception error = null;
            bool startStopped = false;
            try
            {
                lock (_gate)
                {
                    while (!_stopRequested && _grantSequence == _completedGrant)
                    {
                        Monitor.Wait(_gate);
                    }
                    if (_stopRequested)
                    {
                        startStopped = true;
                    }
                    else
                    {
                        _state = Running;
                    }
                }
                if (!startStopped)
                {
                    using (ManagedRuntimeContext.Enter(_context, _scheduler, this))
                    {
                        _body();
                    }
                    lock (_gate)
                    {
                        if (_stopRequested) completedState = Stopped;
                    }
                }
                else
                {
                    completedState = Stopped;
                }
            }
            catch (FiberStopRequestedException)
            {
                completedState = Stopped;
            }
            catch (Exception ex)
            {
                error = ex;
                completedState = Faulted;
            }
            finally
            {
                lock (_gate)
                {
                    // Only an unacknowledged grant has an error consumer. Stop
                    // cleanup after a parked grant must not retain exceptions.
                    _stepError = _grantSequence > _completedGrant ? error : null;
                    // A retained terminal handle must not root a retired generation.
                    _body = null;
                    _context = null;
                    _scheduler = null;
                    _state = completedState;
                    if (_grantSequence > _completedGrant)
                    {
                        _completedGrant = _grantSequence;
                    }
                    Monitor.PulseAll(_gate);
                }
#if SENTINEL_FIBER_TESTS
                Action<SyntheticFiber> published = TerminalPublished;
                if (published != null) published(this);
#endif
            }
        }

        private static long AddSaturated(long left, long right)
        {
            long result = left + right;
            if (right > 0 && result < left)
            {
                return long.MaxValue;
            }
            if (right < 0 && result > left)
            {
                return long.MinValue;
            }
            return result;
        }

        private sealed class FiberStopRequestedException : Exception
        {
        }
    }
}
