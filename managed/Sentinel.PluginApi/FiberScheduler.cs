using System;
using System.Collections.Generic;
using System.Threading;

namespace Sentinel
{
    // Tick-source scheduler: Advance(Tick) is the only grant source. It
    // rejects non-increasing tick indexes, advances a cumulative clock by
    // DeltaSeconds, and seals at most one slice per fiber per tick in
    // registration order. Anything made ready during a tick waits for a
    // later Advance. Grants bound admissions, not slice duration.
    internal sealed class FiberScheduler
    {
        private const int MaximumFibers = 256;
        private readonly object _gate = new object();
        private readonly PluginContext _context;
        private readonly List<SyntheticFiber> _fibers = new List<SyntheticFiber>();
        private ulong _activation;
        private ulong _lastTickIndex;
        private bool _hasTick;
        private bool _advancing;
        private bool _closed;
        private long _clockTicks;
        private decimal _fractionalTick;

        internal FiberScheduler(PluginContext context)
        {
            _context = context;
        }

        internal ulong Activation
        {
            get { lock (_gate) { return _activation; } }
        }

        internal void Register(SyntheticFiber fiber)
        {
            lock (_gate)
            {
                if (_closed)
                {
                    throw new InvalidOperationException("The managed fiber scheduler is closed.");
                }
                RemoveFinishedLocked();
                if (_fibers.Count >= MaximumFibers)
                {
                    throw new InvalidOperationException("The managed fiber limit has been reached.");
                }
                if (_activation == ulong.MaxValue)
                {
                    _closed = true;
                    throw new InvalidOperationException("The managed fiber activation counter is exhausted.");
                }
                _fibers.Add(fiber);
                try
                {
                    fiber.StartWorker(_context, this, _activation + 1);
                }
                catch
                {
                    _fibers.Remove(fiber);
                    throw;
                }
            }
        }

        internal void Advance(Tick tick)
        {
            lock (_gate)
            {
                if (_closed)
                {
                    throw new InvalidOperationException("The managed fiber scheduler is closed.");
                }
                if (_advancing)
                {
                    throw new InvalidOperationException("A managed fiber tick is already active.");
                }
                _advancing = true;
            }
            try
            {
                SyntheticFiber[] turn;
                ulong activation;
                long clockTicks;
                lock (_gate)
                {
                    if (_closed)
                    {
                        throw new InvalidOperationException("The managed fiber scheduler is closed.");
                    }
                    if (_hasTick && tick.Index <= _lastTickIndex)
                    {
                        throw new InvalidOperationException(
                            "Managed fiber tick indexes must increase; a replayed tick grants no slices.");
                    }
                    if (_activation == ulong.MaxValue)
                    {
                        _closed = true;
                        throw new InvalidOperationException("The managed fiber activation counter is exhausted.");
                    }
                    _hasTick = true;
                    _lastTickIndex = tick.Index;
                    _activation++;
                    activation = _activation;
                    _clockTicks = AddSaturated(_clockTicks, AdvanceClockTicks(tick.DeltaSeconds));
                    clockTicks = _clockTicks;
                    RemoveFinishedLocked();
                    List<SyntheticFiber> ready = new List<SyntheticFiber>();
                    for (int i = 0; i < _fibers.Count; i++)
                    {
                        if (_fibers[i].IsEligible(activation, clockTicks))
                        {
                            ready.Add(_fibers[i]);
                        }
                    }
                    turn = ready.ToArray();
                }

                for (int i = 0; i < turn.Length; i++)
                {
                    // Invariant: no grant after close. StopAll sets _closed
                    // then stop-requests each fiber under its gate, so a
                    // fiber stopped here fails GrantStep eligibility too.
                    lock (_gate)
                    {
                        if (_closed)
                        {
                            return;
                        }
                    }
                    SyntheticFiber fiber = turn[i];
                    fiber.GrantStep(activation, clockTicks);
                    Exception error = fiber.TakeStepError();
                    if (error != null)
                    {
                        throw new InvalidOperationException("A synthetic managed fiber failed.", error);
                    }
                }

                lock (_gate)
                {
                    RemoveFinishedLocked();
                }
            }
            finally
            {
                lock (_gate)
                {
                    _advancing = false;
                }
            }
        }

        // Records a wake for a later tick grant; a closed scheduler never
        // mutates fibers. During a tick the woken fiber still waits for the
        // next Advance (the ready set was sealed at the tick boundary).
        internal bool RequestWake(SyntheticFiber fiber)
        {
            if (fiber == null)
            {
                throw new ArgumentNullException("fiber");
            }
            lock (_gate)
            {
                if (_closed)
                {
                    return false;
                }
                return fiber.RequestWakeLocked(_activation);
            }
        }

        internal void RequestStop(SyntheticFiber fiber)
        {
            lock (_gate)
            {
                fiber.RequestStop();
            }
        }

        internal void StopAll()
        {
            SyntheticFiber[] fibers;
            lock (_gate)
            {
                if (_closed && _fibers.Count == 0)
                {
                    return;
                }
                _closed = true;
                fibers = _fibers.ToArray();
                for (int i = 0; i < fibers.Length; i++)
                {
                    fibers[i].RequestStop();
                }
            }

            for (int i = 0; i < fibers.Length; i++)
            {
                fibers[i].JoinAndDispose();
            }

            lock (_gate)
            {
                // Fiber callers defer joins. Preserve those registrations for
                // the later non-fiber unload instead of abandoning ownership.
                RemoveFinishedLocked();
            }
        }

        private void RemoveFinishedLocked()
        {
            for (int i = _fibers.Count - 1; i >= 0; i--)
            {
                // Terminal publication precedes thread exit. Keep ownership so
                // StopAll can still join that tail before unload returns.
                if (_fibers[i].IsFinished && !_fibers[i].IsAlive)
                {
                    _fibers.RemoveAt(i);
                }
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

        // DeltaSeconds -> whole 100ns ticks, carrying any fractional tick
        // remainder into the next positive finite delta, so sub-100ns
        // deltas (e.g. 40ns) accumulate instead of flooring away per tick.
        // Decimal conversion keeps repeated fractions exact. Zero,
        // negative, NaN, and infinite deltas contribute nothing and leave
        // the remainder untouched (frozen clock is intentional).
        private long AdvanceClockTicks(double deltaSeconds)
        {
            if (double.IsNaN(deltaSeconds) || double.IsInfinity(deltaSeconds)
                || deltaSeconds <= 0)
            {
                return 0;
            }
            if (deltaSeconds >= (double)long.MaxValue / TimeSpan.TicksPerSecond)
            {
                _fractionalTick = 0;
                return long.MaxValue;
            }
            decimal exact = (decimal)deltaSeconds * TimeSpan.TicksPerSecond + _fractionalTick;
            decimal whole = decimal.Truncate(exact);
            _fractionalTick = exact - whole;
            if (whole > long.MaxValue)
            {
                return long.MaxValue;
            }
            return (long)whole;
        }
    }
}
