namespace Sentinel.Managed.Bootstrap
{
    // Boundary status values shared by the default-domain host and the
    // child-domain loader. The numeric values are part of the synthetic
    // BridgeV1 ABI and must never change in this generation.
    // Ok also serves as the yield-next-tick step status; Completed (7)
    // is a distinct step status a plugin returns when finished, never
    // to be confused with Unloaded (5), which only the Unload boundary
    // returns.
    internal static class Status
    {
        internal const int Ok = 0;
        internal const int Fault = 1;
        internal const int Rejected = 2;
        internal const int StaleToken = 3;
        internal const int RetainedClosed = 4;
        internal const int Unloaded = 5;
        internal const int CleanupFault = 6;
        internal const int Completed = 7;
    }
}
