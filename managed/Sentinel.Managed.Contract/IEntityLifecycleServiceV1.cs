namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Optional companion implemented on the same generation-bound proxy as
    /// IWorldServiceV1. Both words are host-issued opaque registry identities,
    /// never engine handles or addresses. The host validates the complete pair,
    /// bound owner/session and live incarnation before deletion. Ok means
    /// deletion was confirmed; timeout/fault never proves absence of an effect
    /// or quiescence, and all unresolved cleanup remains host-owned.
    /// In an <see cref="ILiveWorldProviderV1"/> service, NotReady allows the caller to repeat
    /// the same call on a later tick. The owner and complete identity pair key
    /// one deletion. Repeated calls may obtain initial admission or observe the
    /// original ticket and outcome. They cannot start another native delete or
    /// extend the deadline. A caller stops on any other status or an exception.
    /// </summary>
    public interface IEntityLifecycleServiceV1
    {
        NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance,
            uint timeoutMilliseconds);
    }
}
