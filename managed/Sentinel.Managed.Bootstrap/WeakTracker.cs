using System;
using System.Diagnostics;
using System.Runtime.CompilerServices;
using System.Threading;

namespace Sentinel.Managed.Bootstrap
{
    // Weak-reference observation for unload verification.
    //
    // The tracking helpers are deliberately separate and
    // non-inlined: a JIT-extended local in the caller can otherwise
    // keep the child domain objects alive long enough to make a dead
    // generation look alive. Creating the WeakReferences in a frame
    // that immediately returns means the only strong references
    // afterwards are the ones the session record deliberately owns,
    // and those are dropped by a separate non-inlined helper before
    // observation.
    //
    // Observation is corroboration only: AppDomain.Unload succeeding
    // is the primary proof of teardown. WaitForDead is therefore
    // bounded to at most eight GC cycles and to the caller's timeout
    // window, whichever ends first. Inspect never forces collection;
    // it reports liveness passively.
    internal static class WeakTracker
    {
        private const int MaxGcCycles = 8;

        [MethodImpl(MethodImplOptions.NoInlining)]
        internal static WeakReference Track(object target)
        {
            if (target == null)
            {
                return null;
            }
            return new WeakReference(target, false);
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        internal static bool IsAliveNow(WeakReference reference)
        {
            if (reference == null)
            {
                return false;
            }
            return reference.IsAlive;
        }

        private static bool IsDead(WeakReference reference)
        {
            return reference == null || !reference.IsAlive;
        }

        // Watches the AppDomain wrapper and loader proxy weak targets
        // through at most eight forced collections inside the given
        // wall-clock budget. Receives only the WeakReference objects,
        // never the targets, so this frame cannot root them.
        [MethodImpl(MethodImplOptions.NoInlining)]
        internal static bool WaitForDead(WeakReference first, WeakReference second, int timeoutMs)
        {
            if (timeoutMs < 0)
            {
                timeoutMs = 0;
            }
            Stopwatch watch = Stopwatch.StartNew();
            int cycles = 0;
            while (true)
            {
                if (IsDead(first) && IsDead(second))
                {
                    return true;
                }
                if (cycles >= MaxGcCycles)
                {
                    return false;
                }
                long remaining = (long)timeoutMs - watch.ElapsedMilliseconds;
                if (remaining <= 0)
                {
                    return IsDead(first) && IsDead(second);
                }
                GC.Collect();
                GC.WaitForPendingFinalizers();
                cycles++;
                Thread.Sleep(10);
            }
        }
    }
}
