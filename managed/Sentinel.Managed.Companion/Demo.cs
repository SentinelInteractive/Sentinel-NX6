using Sentinel;
using System.Drawing;
using Sentinel.Managed.Contract;

[assembly: SentinelPlugin("Sentinel.Managed.Companion", Version = "1.0.0")]
namespace Sentinel.Managed.Companion
{
    public sealed class Demo : Rage.Plugin
    {
        private readonly Pair pair = new Pair();
        private ILogSinkV1 log;
        private string previous;
        private bool draw = true;

        public override void OnLoad(PluginContext context) { log = context.Log; }

        public override StepResult OnTick(Tick tick)
        {
            try
            {
                pair.Advance();
                string status = pair.Ready ? "Offline companion and car ready. Route unavailable."
                    : "Preparing offline companion and car";
                if (previous != status) { log.Write(status); previous = status; }
                if (draw)
                {
                    try { Rage.Graphics.DrawText(status, "Arial", 18, new PointF(30, 40), Color.White); }
                    catch (Rage.Native.NativeCallException error)
                    {
                        if (error.Status != NativeCallStatus.Unsupported) throw;
                        draw = false;
                        log.Write("Companion overlay unavailable");
                    }
                }
                return StepResult.YieldNextTick(tick.Index);
            }
            catch { pair.Close(); throw; }
        }

        public override void OnUnload() { pair.Close(); }
    }
}
