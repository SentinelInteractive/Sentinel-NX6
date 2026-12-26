namespace Sentinel.Managed.Contract
{
    public interface IControlsServiceV1
    {
        NativeCallStatus Register();
        NativeCallStatus Poll(out int events, out ulong frame, out bool focused);
    }
}
