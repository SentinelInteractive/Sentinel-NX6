namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Generation-owned string storage for copied native-call records. Strings
    /// cross this service as managed values; only an opaque nonzero table ID is
    /// placed in NativeCallV1. Implementations should be MarshalByRefObject
    /// proxies owned by the host generation.
    /// </summary>
    public interface INativeStringTableV1
    {
        NativeCallStatus Intern(string value, out ulong stringId);
        NativeCallStatus Read(ulong stringId, out string value);
    }
}
