using System;
using System.Collections.Generic;
using System.Threading;
using Sentinel;

namespace Sentinel.Managed.Tests
{
    public sealed class DomainProbe : MarshalByRefObject
    {
        public int Ticks() { return DomainFiberPlugin.TickCount; }
        public bool ObserveContext() { return DomainFiberPlugin.ContextProbe.IsAlive; }
        public override object InitializeLifetimeService() { return null; }
    }

    public sealed class DomainFiberPlugin : Rage.Plugin
    {
        internal static int TickCount;
        internal static WeakReference ContextProbe;
        private static readonly List<Rage.GameFiber> Held = new List<Rage.GameFiber>();
        private EventWaitHandle _entered, _release;
        private Rage.GameFiber _fiber;

        public override void OnLoad(PluginContext context)
        {
            ContextProbe = new WeakReference(context);
            string role = Environment.GetEnvironmentVariable("SENTINEL_UNLOAD_ROLE");
            string prefix = Environment.GetEnvironmentVariable("SENTINEL_UNLOAD_GATE");
            bool stallPeer = role == "peer" && Environment.GetEnvironmentVariable("SENTINEL_UNLOAD_STALL_PEER") == "1";
            if (role == "old")
            {
                _entered = EventWaitHandle.OpenExisting(prefix + "-entered");
                _release = EventWaitHandle.OpenExisting(prefix + "-release");
            }
            _fiber = Rage.GameFiber.StartNew(delegate
            {
                try { while (true) { if (!stallPeer) TickCount++; Rage.GameFiber.Yield(); } }
                finally
                {
                    if (_entered != null)
                    {
                        _entered.Set();
                        Check(_release.WaitOne(10000), "old cleanup release timed out");
                    }
                }
            });
            Held.Add(_fiber);
        }
        public override StepResult OnTick(Tick tick) { return StepResult.YieldNextTick(tick.Index); }
        public override void OnUnload()
        {
            Check(!_fiber.IsAlive, "plugin OnUnload ran before fiber joined");
            Check(ContextProbe.IsAlive, "context was not observable before actual domain unload");
            Console.WriteLine("DOMAIN_CLEANUP joined=1 context_alive_before_domain_unload=1 held_handles=" + Held.Count);
            if (_entered != null) _entered.Dispose();
            if (_release != null) _release.Dispose();
        }
        private static void Check(bool value, string message) { if (!value) throw new InvalidOperationException(message); }
    }
}
