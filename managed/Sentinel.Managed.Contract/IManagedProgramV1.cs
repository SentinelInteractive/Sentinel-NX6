namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Contract entry point implemented by a managed plugin program.
    /// The bootstrap calls these methods; exceptions must never cross
    /// the native boundary (the bootstrap catches and translates them).
    /// </summary>
    public interface IManagedProgramV1
    {
        void OnLoad(PluginContextV1 context);

        StepResultV1 OnTick(TickV1 tick);

        void OnUnload();
    }
}
