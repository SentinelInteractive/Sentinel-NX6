using System;
using Sentinel;
using Sentinel.Managed.Contract;
using Rage;

[assembly: SentinelPlugin("Sentinel.Managed.Controls", Version = "1.0.0")]
namespace Sentinel.Managed.Controls
{
    public sealed class Controls : Rage.Plugin
    {
        private ILogSinkV1 log;
        private string notice;
        private ulong since;
        private bool? lastFocus;
        private bool recovering, failed;
        private readonly PlayerObservationSample playerSample = new PlayerObservationSample();

        public override void OnLoad(PluginContext context)
        {
            log = context.Log;
            PluginControls.Register();
            log.Write("controls registered");
        }

        public override StepResult OnTick(Tick tick)
        {
            ulong frame;
            bool focused;
            int events = PluginControls.Poll(out frame, out focused);
            playerSample.Tick(log, frame);
            if (lastFocus != focused)
            {
                lastFocus = focused;
                log.Write("controls focus=" + focused + " frame=" + frame);
            }
            if (!focused) notice = null;
            else
            {
                if (recovering)
                {
                    recovering = false;
                    log.Write("controls recovered frame=" + frame);
                }
                if (events != 0)
                {
                    log.Write("controls events=" + events + " frame=" + frame);
                    if (events == 8)
                    {
                        try { throw new InvalidOperationException("Requested controls fault"); }
                        catch (InvalidOperationException error)
                        {
                            log.Write("controls caught " + error.Message + " frame=" + frame);
                            recovering = true;
                            return StepResult.YieldNextTick(tick.Index);
                        }
                    }
                    notice = events == 1 ? "F8 pressed" : events == 2 ? "Controller X pressed" :
                        events == 3 ? "F8 and controller X pressed" : "Console notification";
                    since = frame;
                }
                if (frame - since >= 120) notice = null;
                try { PluginControls.Draw(notice ?? "F8 or controller X for a notification"); }
                catch (Rage.Native.NativeCallException ex)
                {
                    if (!failed) log.Write("controls drawing failed " + ex.GetType().Name + " " + ex.Message.Substring(0, Math.Min(120, ex.Message.Length)));
                    failed = true;
                }
            }
            return StepResult.YieldNextTick(tick.Index);
        }

        public override void OnUnload() { log.Write("controls unloaded"); }
    }
}
