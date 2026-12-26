using System;
using System.Threading;
using Sentinel;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Tests
{
    public static class FiberUnloadTests
    {
        public static int Main(string[] args)
        {
            try
            {
                TerminalPublicationStillRequiresJoin();
                Console.WriteLine("PASS terminal_publication_still_requires_join");
                NestedFaultPreservesDeferredJoin();
                Console.WriteLine("PASS nested_fault_preserves_deferred_join");
                Console.WriteLine("FiberUnloadTests tests=2 passed=2 failed=0");
                return 0;
            }
            catch (Exception ex) { Console.Error.WriteLine("FAIL FiberUnloadTests: " + ex); return 1; }
        }

        private static void TerminalPublicationStillRequiresJoin()
        {
            using (ManualResetEvent published = new ManualResetEvent(false))
            using (ManualResetEvent release = new ManualResetEvent(false))
            using (ManualResetEvent unloadEntered = new ManualResetEvent(false))
            {
                TerminalPlugin plugin = new TerminalPlugin();
                IManagedProgramV1 host = plugin;
                Exception failure = null;
                Thread unload = null;
                SyntheticFiber.TerminalPublished = delegate(SyntheticFiber fiber)
                {
                    published.Set();
                    if (!release.WaitOne(5000)) throw new Exception("terminal tail release timed out");
                };
                try
                {
                    host.OnLoad(new PluginContextV1(null, null));
                    host.OnTick(new TickV1(1, .01, 0));
                    Check(published.WaitOne(5000) && plugin.Fiber.IsAlive, "terminal tail was not held alive");
                    unload = new Thread(delegate()
                    {
                        try { unloadEntered.Set(); host.OnUnload(); }
                        catch (Exception ex) { failure = ex; }
                    });
                    unload.IsBackground = true;
                    unload.Start();
                    Check(unloadEntered.WaitOne(5000), "unload did not enter");
                    // The worker is held by a barrier, so any early return proves a missed join.
                    Check(!unload.Join(200), "unload returned before the terminal worker exited");
                    Check(plugin.Fiber.IsAlive, "held worker exited without release");
                }
                finally
                {
                    release.Set();
                    if (unload != null) Check(unload.Join(5000), "unload failed to join after release");
                    SyntheticFiber.TerminalPublished = null;
                    host.OnUnload();
                    plugin.Fiber.Stop();
                }
                Check(failure == null && !plugin.Fiber.IsAlive, "unload left a live worker or fault");
                bool rejected = false;
                try { plugin.Fiber.Wake(); } catch (Rage.Native.NativeCallException) { rejected = true; }
                Check(rejected, "terminal wake was admitted");
            }
        }

        internal static void Check(bool value, string message)
        {
            if (!value) throw new InvalidOperationException(message);
        }

        private static void NestedFaultPreservesDeferredJoin()
        {
            using (ManualResetEvent cleanupEntered = new ManualResetEvent(false))
            using (ManualResetEvent release = new ManualResetEvent(false))
            using (ManualResetEvent unloadEntered = new ManualResetEvent(false))
            {
                FaultPlugin target = new FaultPlugin(cleanupEntered, release);
                IManagedProgramV1 targetHost = target;
                targetHost.OnLoad(new PluginContextV1(null, null));
                targetHost.OnTick(new TickV1(1, .01, 0));
                NestedPlugin caller = new NestedPlugin(targetHost);
                IManagedProgramV1 callerHost = caller;
                callerHost.OnLoad(new PluginContextV1(null, null));
                Thread unload = null;
                Exception failure = null;
                try
                {
                    callerHost.OnTick(new TickV1(1, .01, 0));
                    Check(caller.SawFault && cleanupEntered.WaitOne(5000), "nested fault did not start deferred cleanup");
                    unload = new Thread(delegate()
                    {
                        try { unloadEntered.Set(); targetHost.OnUnload(); }
                        catch (Exception ex) { failure = ex; }
                    });
                    unload.IsBackground = true;
                    unload.Start();
                    Check(unloadEntered.WaitOne(5000), "ordinary unload did not enter");
                    Check(!unload.Join(200), "nested fault discarded deferred worker join ownership");
                    Check(target.Fiber.IsAlive, "blocked cleanup worker exited without release");
                }
                finally
                {
                    release.Set();
                    if (unload != null) Check(unload.Join(5000), "deferred worker did not join after release");
                    targetHost.OnUnload();
                    target.Fiber.Stop();
                    callerHost.OnUnload();
                }
                Check(failure == null && !target.Fiber.IsAlive, "ordinary unload failed to drain nested fault worker");
            }
        }

        private sealed class FaultPlugin : Rage.Plugin
        {
            private readonly ManualResetEvent _entered, _release;
            internal Rage.GameFiber Fiber;
            internal FaultPlugin(ManualResetEvent entered, ManualResetEvent release) { _entered = entered; _release = release; }
            public override void OnLoad(PluginContext context)
            {
                Fiber = Rage.GameFiber.StartNew(delegate
                {
                    try { Rage.GameFiber.Wait(); }
                    finally { _entered.Set(); Check(_release.WaitOne(5000), "nested cleanup release timed out"); }
                });
            }
            public override StepResult OnTick(Tick tick)
            {
                if (tick.Index == 2) throw new InvalidOperationException("nested fixture fault");
                return StepResult.YieldNextTick(tick.Index);
            }
        }

        private sealed class NestedPlugin : Rage.Plugin
        {
            private readonly IManagedProgramV1 _target;
            internal bool SawFault;
            internal NestedPlugin(IManagedProgramV1 target) { _target = target; }
            public override void OnLoad(PluginContext context)
            {
                Rage.GameFiber.StartNew(delegate
                {
                    try { _target.OnTick(new TickV1(2, .01, 0)); }
                    catch (InvalidOperationException ex) { SawFault = ex.Message == "nested fixture fault"; }
                    Rage.GameFiber.Yield();
                });
            }
            public override StepResult OnTick(Tick tick) { return StepResult.YieldNextTick(tick.Index); }
        }

        private sealed class TerminalPlugin : Rage.Plugin
        {
            internal Rage.GameFiber Fiber;
            public override void OnLoad(PluginContext context) { Fiber = Rage.GameFiber.StartNew(delegate { }); }
            public override StepResult OnTick(Tick tick) { return StepResult.YieldNextTick(tick.Index); }
        }
    }
}
