namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Optional host-owned service discovery. Names are exact interface FullName
    /// strings; null means the extension is not installed. Returned services
    /// must marshal by reference, never as copied host state.
    /// </summary>
    public interface IFacadeServiceProviderV1
    {
        object GetService(string interfaceName);
    }
}
