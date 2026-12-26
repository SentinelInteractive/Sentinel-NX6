namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Optional capability on the generation's bound IWorldServiceV1. A successful
    /// lookup returns a separate, stable MarshalByRefObject for that generation,
    /// implementing IWorldServiceV1, IEntityWorldServiceV1 and IEntityLifecycleServiceV1.
    /// A pending deletion follows the same-issuance polling contract of
    /// <see cref="IEntityLifecycleServiceV1"/>.
    /// Discovery is read-only and may be repeated. A refusal returns a null service.
    /// </summary>
    public interface ILiveWorldProviderV1
    {
        NativeCallStatus GetLiveWorld(out IWorldServiceV1 service);
    }
}
