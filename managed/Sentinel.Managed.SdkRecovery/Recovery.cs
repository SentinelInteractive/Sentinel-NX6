using System;
using Sentinel;
using Sentinel.Managed.Contract;
using Rage.Native;

[assembly: SentinelPlugin("Sentinel.Managed.SdkRecovery", Version = "1.0.0")]
namespace Sentinel.Managed.SdkRecovery
{
    public sealed class Recovery : Rage.Plugin
    {
        private ILogSinkV1 log;
        public override void OnLoad(PluginContext context)
        {
            log = context.Log;
            Rage.GameFiber.StartNew(delegate {
                log.Write("sdk:fiber:start");
                Rage.GameFiber.Yield();
                log.Write("sdk:fiber:resume");
            });
        }

        public override StepResult OnTick(Tick tick)
        {
            if (tick.Index == 1)
            {
                log.Write("sdk:throw");
                throw new InvalidOperationException("Deliberate offline fault");
            }
            if (tick.Index == 2)
            {
                Rage.Ped ped = Rage.World.GetAllPeds()[0];
                if (Rage.World.Delete(ped) != NativeCallStatus.Ok)
                    throw new InvalidOperationException("Fixture delete failed");
                try
                {
                    GC.KeepAlive(ped.HeadingDegrees);
                    throw new InvalidOperationException("Deleted reference was readable");
                }
                catch (NativeCallException error) { if (error.Status != NativeCallStatus.StaleRequest) throw; }
            }
            log.Write("sdk:recovered:" + tick.Index);
            return StepResult.YieldNextTick(tick.Index);
        }
    }
}
