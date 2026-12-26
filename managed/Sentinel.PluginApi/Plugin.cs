using System;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel
{
    /// <summary>
    /// Base class for Sentinel plugins. Subclasses override OnLoad,
    /// OnTick and optionally OnUnload in PluginApi types; the explicit
    /// IManagedProgramV1 adapters below convert to and from the
    /// contract V1 records for the bootstrap. MarshalByRefObject keeps
    /// the instance in its generation AppDomain when the bootstrap
    /// (resident in the default AppDomain) calls across the boundary.
    /// </summary>
    public abstract class Plugin : MarshalByRefObject, IManagedProgramV1
    {
        private readonly object _lifecycleGate = new object();
        private PluginContext _pluginContext;
        private FiberScheduler _fiberScheduler;
        private LifecycleState _lifecycleState;
        private int _loadingThreadId;
        private int _unloadingThreadId;
        private int _activeTicks;
        private int _activeTickThreadId;
        private Exception _unloadError;

        private enum LifecycleState
        {
            Created,
            Loading,
            Active,
            Failed,
            Unloading,
            Unloaded
        }

        protected Plugin()
        {
        }

        public virtual void OnLoad(PluginContext context)
        {
        }

        public abstract StepResult OnTick(Tick tick);

        public virtual void OnUnload()
        {
        }

        void IManagedProgramV1.OnLoad(PluginContextV1 context)
        {
            PluginContext pluginContext = PluginContext.FromContract(context);
            FiberScheduler scheduler;
            lock (_lifecycleGate)
            {
                if (_lifecycleState != LifecycleState.Created)
                {
                    throw new InvalidOperationException("The managed plugin has already been loaded.");
                }
                _lifecycleState = LifecycleState.Loading;
                _loadingThreadId = Thread.CurrentThread.ManagedThreadId;
                _pluginContext = pluginContext;
                _fiberScheduler = new FiberScheduler(pluginContext);
                scheduler = _fiberScheduler;
            }
            try
            {
                using (ManagedRuntimeContext.Enter(pluginContext, scheduler, null))
                {
                    OnLoad(pluginContext);
                }
            }
            catch
            {
                scheduler.StopAll();
                lock (_lifecycleGate)
                {
                    _lifecycleState = LifecycleState.Failed;
                    _loadingThreadId = 0;
                    Monitor.PulseAll(_lifecycleGate);
                }
                throw;
            }
            lock (_lifecycleGate)
            {
                _lifecycleState = LifecycleState.Active;
                _loadingThreadId = 0;
                Monitor.PulseAll(_lifecycleGate);
            }
        }

        StepResultV1 IManagedProgramV1.OnTick(TickV1 tick)
        {
            PluginContext context;
            FiberScheduler scheduler;
            lock (_lifecycleGate)
            {
                if (_lifecycleState != LifecycleState.Active)
                {
                    throw new InvalidOperationException("The managed plugin is not active.");
                }
                if (_activeTicks != 0)
                {
                    throw new InvalidOperationException("A managed plugin tick is already active.");
                }
                _activeTicks = 1;
                _activeTickThreadId = Thread.CurrentThread.ManagedThreadId;
                context = _pluginContext;
                scheduler = _fiberScheduler;
            }
            try
            {
                scheduler.Advance(Tick.FromContract(tick));
                using (ManagedRuntimeContext.Enter(context, scheduler, null))
                {
                    return OnTick(Tick.FromContract(tick)).ToContract();
                }
            }
            catch
            {
                scheduler.StopAll();
                throw;
            }
            finally
            {
                lock (_lifecycleGate)
                {
                    _activeTicks = 0;
                    _activeTickThreadId = 0;
                    Monitor.PulseAll(_lifecycleGate);
                }
            }
        }

        void IManagedProgramV1.OnUnload()
        {
            if (ManagedRuntimeContext.CurrentFiber != null)
            {
                throw new InvalidOperationException("A managed fiber cannot synchronously unload its owning plugin.");
            }
            PluginContext context;
            FiberScheduler scheduler;
            lock (_lifecycleGate)
            {
                if (_lifecycleState == LifecycleState.Loading)
                {
                    if (_loadingThreadId == Thread.CurrentThread.ManagedThreadId)
                    {
                        throw new InvalidOperationException("The plugin cannot unload from its own OnLoad callback.");
                    }
                    while (_lifecycleState == LifecycleState.Loading)
                    {
                        Monitor.Wait(_lifecycleGate);
                    }
                }
                if (_lifecycleState == LifecycleState.Created
                    || _lifecycleState == LifecycleState.Failed)
                {
                    _lifecycleState = LifecycleState.Unloaded;
                    Monitor.PulseAll(_lifecycleGate);
                    return;
                }
                if (_lifecycleState == LifecycleState.Unloaded)
                {
                    return;
                }
                if (_lifecycleState == LifecycleState.Unloading)
                {
                    if (_unloadingThreadId == Thread.CurrentThread.ManagedThreadId)
                    {
                        return;
                    }
                    while (_lifecycleState == LifecycleState.Unloading)
                    {
                        Monitor.Wait(_lifecycleGate);
                    }
                    if (_unloadError != null)
                    {
                        throw new InvalidOperationException("The managed plugin unload failed.", _unloadError);
                    }
                    return;
                }
                if (_activeTickThreadId == Thread.CurrentThread.ManagedThreadId)
                {
                    throw new InvalidOperationException("The plugin cannot unload from its own OnTick callback.");
                }
                _lifecycleState = LifecycleState.Unloading;
                _unloadingThreadId = Thread.CurrentThread.ManagedThreadId;
                while (_activeTicks != 0)
                {
                    Monitor.Wait(_lifecycleGate);
                }
                context = _pluginContext;
                scheduler = _fiberScheduler;
            }

            Exception failure = null;
            try
            {
                if (scheduler != null)
                {
                    scheduler.StopAll();
                }
                if (context == null)
                {
                    OnUnload();
                }
                else
                {
                    using (ManagedRuntimeContext.Enter(context, scheduler, null))
                    {
                        OnUnload();
                    }
                }
            }
            catch (Exception ex)
            {
                failure = ex;
            }

            lock (_lifecycleGate)
            {
                _unloadError = failure;
                _unloadingThreadId = 0;
                _lifecycleState = LifecycleState.Unloaded;
                Monitor.PulseAll(_lifecycleGate);
            }
            if (failure != null)
            {
                throw failure;
            }
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }
    }
}
