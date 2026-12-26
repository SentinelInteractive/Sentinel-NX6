using System;
using System.Threading;
using Sentinel;

namespace Rage
{
    /// <summary>
    /// Synthetic managed-thread fiber, driven only by the owning plugin's
    /// tick grants. Each Advance of the same scheduler that owns this fiber
    /// seals a ready set and grants each ready fiber at most one slice;
    /// work spawned, yielded, woken, or deadline-expired during a tick is
    /// granted at a later tick, never in the tick that made it ready.
    ///
    /// Limitation: this API cannot suspend one arbitrary synchronous
    /// <see cref="ThreadStart"/> stack to run another on a single CLR thread,
    /// and CLR execution on Windows/title fibers is unsupported. This adapter
    /// therefore parks one dedicated ordinary managed OS thread per live
    /// fiber, holding that fiber's stack, and resumes that same parked thread
    /// only from a later tick grant. Consequences: every live fiber consumes a parked
    /// OS thread, stacks never migrate between threads, and a body that
    /// never yields blocks its tick/unload until it returns. This provides
    /// no title-thread execution, no native-call authority, and is not an
    /// implementation of the RAGE Plugin Hook runtime.
    /// </summary>
    public sealed class GameFiber
    {
        private ThreadStart _body;
        private SyntheticFiber _fiber;
        private string _name;

        public GameFiber(ThreadStart threadStart)
        {
            if (threadStart == null)
            {
                throw new ArgumentNullException("threadStart");
            }
            _body = threadStart;
        }

        public GameFiber(ThreadStart threadStart, string name)
            : this(threadStart)
        {
            _name = name;
        }

        public string Name
        {
            get { return _name; }
            set { _name = value; }
        }

        public bool IsAlive { get { return _fiber != null && _fiber.IsAlive; } }
        public bool IsRunning { get { return _fiber != null && _fiber.IsRunning; } }

        public static GameFiber Current
        {
            get
            {
                SyntheticFiber fiber = ManagedRuntimeContext.CurrentFiber;
                return fiber == null ? null : fiber.OwnerFacade as GameFiber;
            }
        }

        public static bool CanSleepNow { get { return Current != null; } }

        public static GameFiber StartNew(ThreadStart threadStart)
        {
            return StartNew(threadStart, null);
        }

        public static GameFiber StartNew(ThreadStart threadStart, string name)
        {
            GameFiber fiber = new GameFiber(threadStart, name);
            fiber.StartInternal("GameFiber.StartNew");
            return fiber;
        }

        public void Start()
        {
            StartInternal("GameFiber.Start");
        }

        private void StartInternal(string operation)
        {
            if (_fiber != null)
            {
                throw new InvalidOperationException("The managed fiber has already been started.");
            }
            FiberScheduler scheduler = ManagedRuntimeContext.CurrentScheduler;
            if (scheduler == null)
            {
                throw LocalCompatibility.Unsupported(operation);
            }
            Sentinel.PluginContext context = ManagedRuntimeContext.CurrentContext;
            ThreadStart callback = _body;
            ThreadStart body = delegate
            {
                if (context == null)
                {
                    callback();
                }
                else
                {
                    using (LocalCompatibility.Enter(context))
                    {
                        callback();
                    }
                }
            };
            _fiber = new SyntheticFiber(body, scheduler, this, _name);
            try
            {
                _fiber.Start();
                _body = null;
            }
            catch (InvalidOperationException)
            {
                _fiber = null;
                throw LocalCompatibility.Unsupported(operation);
            }
        }

        /// <summary>
        /// Requests cooperative stop. A parked/waiting fiber is released at
        /// its suspension point (its finally blocks run) and joined when
        /// called from a non-fiber thread; a running fiber only observes
        /// the request at its next suspension point or return, so this
        /// never preempts running code. Release of several parked fibers
        /// (StopAll/unload) runs their finally blocks concurrently on their
        /// own threads. Suspension points are cooperative: code catching
        /// Exception around Yield/Wait must rethrow the stop signal rather
        /// than swallow it, since swallowing resumes uncontrolled running
        /// until the next suspension point. Called from within a fiber, the
        /// request is recorded and the join is deferred to unload. Stopping
        /// a fiber before Start remains a no-op.
        /// </summary>
        public void Stop()
        {
            if (_fiber == null)
            {
                return;
            }
            _fiber.Stop();
        }

        /// <summary>Legacy forceful abort is unsupported; use cooperative Stop.</summary>
        public void Abort()
        {
            throw LocalCompatibility.Unsupported("GameFiber.Abort");
        }

        /// <summary>
        /// Records an explicit wake for a fiber currently parked by Wait(),
        /// Wait(int), or Sleep(int). The wake does not resume the parked
        /// thread directly: the fiber becomes ready for a later tick grant
        /// (the next scheduler Advance after this call), preserving the
        /// one-grant-per-fiber-per-tick rule. Waking a fiber that is not
        /// parked/waiting (ready, running, finished, or unstarted) throws
        /// Unsupported, as before.
        /// </summary>
        public void Wake()
        {
            if (_fiber == null || !_fiber.Wake())
            {
                throw LocalCompatibility.Unsupported("GameFiber.Wake");
            }
        }

        /// <summary>Suspends until the next tick grant, never within this tick.</summary>
        public static void Yield()
        {
            RequireCurrentFiber("GameFiber.Yield").SuspendYield();
        }

        public static void Sleep(int milliseconds)
        {
            WaitInternal(milliseconds, "GameFiber.Sleep");
        }

        /// <summary>
        /// Suspends for <paramref name="milliseconds"/> measured on the
        /// scheduler's cumulative tick clock: the sum of TickV1
        /// DeltaSeconds from the same tick source that grants slices
        /// (synthetic deltas in tests). No wall clock, OS sleep, or title
        /// thread is involved, and this is not game-time-scaled waiting.
        /// Zero behaves exactly like Yield.
        /// </summary>
        public static void Wait(int milliseconds)
        {
            WaitInternal(milliseconds, "GameFiber.Wait");
        }

        /// <summary>
        /// Parks the running fiber indefinitely. It resumes only when
        /// Wake() is called on it (granted at a later tick) or when
        /// Stop/unload releases it cooperatively; tick elapsed time alone
        /// never expires an indefinite park.
        /// </summary>
        public static void Wait()
        {
            RequireCurrentFiber("GameFiber.Wait").SuspendIndefinite();
        }

        private static void WaitInternal(int milliseconds, string operation)
        {
            if (milliseconds < 0)
            {
                throw new ArgumentOutOfRangeException("milliseconds");
            }
            RequireCurrentFiber(operation).SuspendTimed(milliseconds);
        }

        /// <summary>Unsupported in every context; use Wait() to park until Wake().</summary>
        public static void Hibernate()
        {
            throw LocalCompatibility.Unsupported("GameFiber.Hibernate");
        }

        private static SyntheticFiber RequireCurrentFiber(string operation)
        {
            SyntheticFiber fiber = ManagedRuntimeContext.CurrentFiber;
            if (fiber == null)
            {
                throw LocalCompatibility.Unsupported(operation);
            }
            return fiber;
        }
    }
}
