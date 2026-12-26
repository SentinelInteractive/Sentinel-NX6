namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Read-only native values supplied to a plugin. No mutation.
    /// Host implementations must derive from MarshalByRefObject so
    /// they cross the AppDomain boundary by reference, not by value.
    /// </summary>
    public interface INativeReadOnlyV1
    {
        ulong Time { get; }
        ulong FrameCount { get; }
        double FrameTime { get; }
    }
}
