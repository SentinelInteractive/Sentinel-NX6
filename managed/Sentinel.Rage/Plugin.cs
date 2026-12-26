namespace Rage
{
    /// <summary>
    /// Local convenience base over the Sentinel synthetic plugin adapter.
    /// Fibers and world calls use the same lifecycle, admission and unload
    /// path as Sentinel.Plugin. This does not claim RAGE Plugin Hook parity.
    /// </summary>
    public abstract class Plugin : Sentinel.Plugin
    {
    }
}
