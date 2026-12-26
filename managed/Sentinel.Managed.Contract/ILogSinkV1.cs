namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Host log sink supplied to a plugin through PluginContextV1.
    /// Host implementations must derive from MarshalByRefObject so
    /// they cross the AppDomain boundary by reference, not by value.
    /// </summary>
    public interface ILogSinkV1
    {
        void Write(string message);
    }
}
