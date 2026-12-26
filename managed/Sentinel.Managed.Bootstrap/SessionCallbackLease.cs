using System;

namespace Sentinel.Managed.Bootstrap
{
    // Reserves a session operation under its caller-owned gate, then guarantees
    // callback execution occurs without that gate held and releases the lease.
    internal static class SessionCallbackLease
    {
        internal static bool TryRun<T>(Func<bool> reserve, Func<T> callback,
            Action releaseLease, out T result)
        {
            if (!reserve())
            {
                result = default(T);
                return false;
            }
            try
            {
                result = callback();
                return true;
            }
            finally
            {
                releaseLease();
            }
        }
    }
}
