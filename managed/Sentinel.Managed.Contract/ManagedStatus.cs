namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Boundary status codes (i32) for synthetic managed bridge v1.
    /// <see cref="Completed"/> is a StepResultV1 status only: a plugin
    /// that finished its work on a tick reports it distinctly from
    /// <see cref="Ok"/> (yield, tick again) and from <see cref="Unloaded"/>
    /// (the boundary unload operation already succeeded). Any other
    /// StepResultV1 status is treated as a fault by consumers.
    /// </summary>
    public static class ManagedStatus
    {
        public const int Ok = 0;
        public const int Fault = 1;
        public const int Rejected = 2;
        public const int StaleToken = 3;
        public const int RetainedClosed = 4;
        public const int Unloaded = 5;
        public const int CleanupFault = 6;
        public const int Completed = 7;
    }
}
