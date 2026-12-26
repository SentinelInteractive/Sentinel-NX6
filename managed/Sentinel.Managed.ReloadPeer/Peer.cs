using Sentinel;
using Sentinel.Managed.Contract;

[assembly: SentinelPlugin("Sentinel.Managed.ReloadPeer", Version = "1.0.0")]
namespace Sentinel.Managed.ReloadPeer
{
    public sealed class Peer : Rage.Plugin
    {
        private ILogSinkV1 log;
        private ulong delivered;

        public override void OnLoad(PluginContext context) { log = context.Log; }

        public override StepResult OnTick(Tick tick)
        {
            delivered++;
            if (delivered == 1 || delivered % 30 == 0)
                log.Write("reload-peer frame=" + tick.Index + " delivered=" + delivered);
            return StepResult.YieldNextTick(delivered);
        }

        public override void OnUnload() { log.Write("reload-peer unload delivered=" + delivered); }
    }
}
