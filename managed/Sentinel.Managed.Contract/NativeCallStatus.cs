namespace Sentinel.Managed.Contract
{
    /// <summary>Native operation statuses, independent of ManagedStatus.</summary>
    public enum NativeCallStatus : int
    {
        Ok = 0,
        InvalidArgument = -1,
        NotFound = -2,
        Duplicate = -3,
        Bounds = -4,
        Fault = -5,
        Unsupported = -6,
        BadState = -7,
        TimedOut = -10,
        Cancelled = -11,
        WouldDeadlock = -12,
        WrongThread = -13,
        BadSignature = -14,
        BadVersion = -15,
        BuildMismatch = -16,
        StaleRequest = -17,
        NotReady = -18,
        LimitExceeded = -19,
        SpawnBudgetExceeded = -20,
        StalledHit = -21
    }

    public static class NativeCallStatusInfo
    {
        public static bool IsKnown(NativeCallStatus status)
        {
            switch (status)
            {
                case NativeCallStatus.Ok:
                case NativeCallStatus.InvalidArgument:
                case NativeCallStatus.NotFound:
                case NativeCallStatus.Duplicate:
                case NativeCallStatus.Bounds:
                case NativeCallStatus.Fault:
                case NativeCallStatus.Unsupported:
                case NativeCallStatus.BadState:
                case NativeCallStatus.TimedOut:
                case NativeCallStatus.Cancelled:
                case NativeCallStatus.WouldDeadlock:
                case NativeCallStatus.WrongThread:
                case NativeCallStatus.BadSignature:
                case NativeCallStatus.BadVersion:
                case NativeCallStatus.BuildMismatch:
                case NativeCallStatus.StaleRequest:
                case NativeCallStatus.NotReady:
                case NativeCallStatus.LimitExceeded:
                case NativeCallStatus.SpawnBudgetExceeded:
                case NativeCallStatus.StalledHit:
                    return true;
                default:
                    return false;
            }
        }
    }
}
