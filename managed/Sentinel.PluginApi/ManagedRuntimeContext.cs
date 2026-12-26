using System;

namespace Sentinel
{
    // Ambient state is installed only while a plugin callback or a managed
    // fiber slice runs. It carries no title context or native authority.
    internal static class ManagedRuntimeContext
    {
        [ThreadStatic]
        private static PluginContext _context;
        [ThreadStatic]
        private static FiberScheduler _scheduler;
        [ThreadStatic]
        private static SyntheticFiber _fiber;

        internal static PluginContext CurrentContext { get { return _context; } }
        internal static FiberScheduler CurrentScheduler { get { return _scheduler; } }
        internal static SyntheticFiber CurrentFiber { get { return _fiber; } }

        internal static Scope Enter(PluginContext context, FiberScheduler scheduler,
            SyntheticFiber fiber)
        {
            Scope scope = new Scope(_context, _scheduler, _fiber);
            _context = context;
            _scheduler = scheduler;
            _fiber = fiber;
            return scope;
        }

        internal static FiberScheduler RequireScheduler()
        {
            if (_scheduler == null)
            {
                throw new InvalidOperationException("No synthetic managed plugin context is active.");
            }
            return _scheduler;
        }

        internal static SyntheticFiber RequireFiber()
        {
            if (_fiber == null)
            {
                throw new InvalidOperationException("This operation requires a managed fiber step.");
            }
            return _fiber;
        }

        internal sealed class Scope : IDisposable
        {
            private readonly PluginContext _previousContext;
            private readonly FiberScheduler _previousScheduler;
            private readonly SyntheticFiber _previousFiber;
            private bool _disposed;

            internal Scope(PluginContext context, FiberScheduler scheduler,
                SyntheticFiber fiber)
            {
                _previousContext = context;
                _previousScheduler = scheduler;
                _previousFiber = fiber;
            }

            public void Dispose()
            {
                if (_disposed)
                {
                    return;
                }
                _disposed = true;
                _context = _previousContext;
                _scheduler = _previousScheduler;
                _fiber = _previousFiber;
            }
        }
    }
}
