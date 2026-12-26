using System;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // One unload attempt. Callers capture the attempt object itself, not
    // session fields, so a retry that starts a fresh attempt can never
    // overwrite the result an earlier waiter is about to read.
    internal sealed class UnloadAttempt
    {
        internal readonly ManualResetEventSlim Done = new ManualResetEventSlim(false);
        internal int Result;
        internal Thread Worker;
    }

    // Default-domain tombstone for one plugin generation.
    //
    // The session record intentionally outlives the child AppDomain in
    // the token registry (holding only a WeakReference to the loader
    // proxy after unload) so that Inspect can still answer for a token
    // whose generation is gone instead of collapsing every query into
    // StaleToken. It never holds a strong reference to plugin objects:
    // the plugin instance lives only inside the child domain, behind
    // the ChildLoader MarshalByRefObject.
    internal sealed class GenerationSession
    {
        internal const int StateActive = 0;
        internal const int StateClosing = 1;
        internal const int StateRetained = 2;
        internal const int StateUnloaded = 3;

        internal readonly ulong Token;
        internal readonly string PluginPath;
        internal readonly string EntryType;
        internal readonly string Mode;

        internal readonly object Gate = new object();

        internal AppDomain Domain;
        internal volatile IChildLoaderV1 Loader;
        internal WorldServiceProxy WorldService;
        internal SyncNativeCallProxy NativeCallProxy;
        // Per-generation default-domain facade transport (null when the
        // resident facade services were not configured for this
        // generation). Closed and owner-purged (op 22) by the unload
        // worker after child cleanup, before domain unload.
        internal ResidentFacadeCallbackProxy FacadeCallbackProxy;
        internal WeakReference WeakLoader;
        // WeakReference to the AppDomain wrapper object itself. The
        // loader proxy alone is not the generation's lifetime proof:
        // domain unload success is primary, and both weak targets are
        // corroborating observations reported passively by Inspect 1.
        internal WeakReference WeakDomain;
        internal int WeakObservedDead;

        // Guarded by Gate for increments and when unload closes admission.
        internal int AdmissionClosed;
        internal int ActiveCount;

        internal int State;

        // Phase progress flags. Written by the unload worker, read by
        // Inspect and by a retry worker to decide which phases remain.
        internal int CleanupCompleted;
        internal int CleanupFaultFlag;
        internal int DomainUnloaded;

        // Mirrors of the child-side counters, refreshed from loader
        // return values. Guarded by Gate.
        internal ulong TickAttemptsMirror;
        internal ulong CleanupAttemptsMirror;

        // Guarded by Gate. Null when no unload attempt is in flight.
        internal UnloadAttempt CurrentAttempt;

        internal GenerationSession(ulong token, AppDomain domain, IChildLoaderV1 loader, ParsedRequest request)
        {
            Token = token;
            Domain = domain;
            Loader = loader;
            PluginPath = request.PluginPath;
            EntryType = request.EntryType;
            Mode = request.Mode;
            State = StateActive;
        }

        internal ulong GetTickAttempts()
        {
            lock (Gate)
            {
                return TickAttemptsMirror;
            }
        }

        internal void SetTickAttempts(ulong value)
        {
            lock (Gate)
            {
                TickAttemptsMirror = value;
            }
        }

        internal ulong GetCleanupAttempts()
        {
            lock (Gate)
            {
                return CleanupAttemptsMirror;
            }
        }

        internal void SetCleanupAttempts(ulong value)
        {
            lock (Gate)
            {
                CleanupAttemptsMirror = value;
            }
        }
    }
}
