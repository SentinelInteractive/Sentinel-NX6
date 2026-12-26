namespace Sentinel.Managed.Contract
{
    /// <summary>Optional color mutation companion for a generation-bound world service.</summary>
    public interface IEntityColorsServiceV1
    {
        NativeCallStatus SetColors(ulong entityGeneration, ulong entityIssuance,
            uint primaryColor, uint secondaryColor);
    }
}
