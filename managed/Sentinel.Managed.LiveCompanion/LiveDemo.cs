using Sentinel;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Companion
{
    public sealed class LiveDemo : Rage.Plugin
    {
        private LivePair live;

        public override void OnLoad(PluginContext context)
        {
            live = new LivePair(context.Log, System.Environment.GetEnvironmentVariable("SENTINEL_COMPANION_SIGNAL_ID"));
        }

        public override StepResult OnTick(Tick tick)
        {
            live.Advance();
            return StepResult.YieldNextTick(tick.Index);
        }

        public override void OnUnload() { if (live != null) live.Unload(); }
    }
}
