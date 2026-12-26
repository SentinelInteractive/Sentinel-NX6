// Built-assembly fixture: test source only; references Contract, PluginApi and Rage.
using System;
using System.Collections.Generic;
using System.Threading;
using Rage;
using Sentinel;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Tests
{
    internal static class RageFiberIntegrationTests
    {
        public static int Main()
        {
            try
            {
                Assert(typeof(Rage.GameFiber).Assembly.GetName().Name == "Sentinel.Rage",
                    "public GameFiber did not come from Sentinel.Rage");
                Assert(typeof(Rage.Plugin).Assembly.GetName().Name == "Sentinel.Rage",
                    "public Rage.Plugin did not come from Sentinel.Rage");
                Assert(typeof(StepResult).Assembly.GetName().Name == "Sentinel.PluginApi",
                    "Sentinel plugin API assembly identity changed");

                bool invokedOutside = false;
                NativeCallStatus outsideStatus = NativeCallStatus.Ok;
                try { GameFiber.StartNew(delegate { invokedOutside = true; }); }
                catch (Rage.Native.NativeCallException ex) { outsideStatus = ex.Status; }
                Assert(outsideStatus == NativeCallStatus.Unsupported && !invokedOutside,
                    "outside call did not reject before starting a fiber");

                GameFiber unstarted = new GameFiber(delegate { invokedOutside = true; });
                NativeCallStatus wakeStatus = NativeCallStatus.Ok;
                try { unstarted.Wake(); }
                catch (Rage.Native.NativeCallException ex) { wakeStatus = ex.Status; }
                Assert(wakeStatus == NativeCallStatus.Unsupported && !invokedOutside,
                    "wake of an unstarted fiber did not stay Unsupported");

                IntegrationPlugin plugin = new IntegrationPlugin();
                IManagedProgramV1 host = plugin;
                host.OnLoad(new PluginContextV1(null, null));
                Assert(plugin.Trace.Count == 0, "fiber ran during load");
                Tick(host, 1, 0.01);
                Assert(Join(plugin.Trace) == "start", "fiber did not run one first step");
                Tick(host, 2, 0.01);
                Assert(Join(plugin.Trace) == "start,resume:42",
                    "built Rage facade did not resume the same managed stack");
                Tick(host, 3, 0.01);
                Tick(host, 4, 0.01);
                Assert(Join(plugin.Trace) == "start,resume:42",
                    "built Rage facade timed Wait resumed before its tick-clock deadline");
                Tick(host, 5, 0.01);
                Assert(Join(plugin.Trace) == "start,resume:42,resume-wait",
                    "built Rage facade timed Wait did not resume on the tick clock");
                Tick(host, 6, 3600.0);
                Assert(Join(plugin.Trace) == "start,resume:42,resume-wait",
                    "built Rage facade indefinite Wait expired on elapsed tick time");
                plugin.Fiber.Wake();
                Tick(host, 7, 0.01);
                Assert(Join(plugin.Trace) == "start,resume:42,resume-wait,resume-wake",
                    "built Rage facade explicit Wake did not grant the parked fiber at the next tick");
                host.OnUnload();
                Assert(!plugin.Fiber.IsAlive && plugin.Unloads == 1,
                    "built Rage facade did not drain before unload");
                System.Console.WriteLine("PASS built Rage fiber integration");
                return 0;
            }
            catch (Exception ex)
            {
                System.Console.Error.WriteLine("FAIL built Rage fiber integration: " + ex);
                return 1;
            }
        }

        private static void Tick(IManagedProgramV1 host, ulong index, double delta)
        {
            StepResultV1 result = host.OnTick(new TickV1(index, delta, 0));
            Assert(result.Size == 16 && result.Status == ManagedStatus.Ok,
                "built Rage plugin changed the managed step ABI");
        }

        private static string Join(List<string> values)
        {
            lock (values) { return string.Join(",", values.ToArray()); }
        }

        private static void Assert(bool condition, string message)
        {
            if (!condition) throw new InvalidOperationException(message);
        }

        private sealed class IntegrationPlugin : Rage.Plugin
        {
            internal readonly List<string> Trace = new List<string>();
            internal GameFiber Fiber;
            internal int Unloads;

            public override void OnLoad(PluginContext context)
            {
                Fiber = GameFiber.StartNew(delegate
                {
                    int local = 41;
                    Add("start");
                    GameFiber.Yield();
                    Add("resume:" + (local + 1));
                    GameFiber.Wait(25);
                    Add("resume-wait");
                    GameFiber.Wait();
                    Add("resume-wake");
                });
            }

            public override StepResult OnTick(Tick tick)
            {
                return StepResult.YieldNextTick(tick.Index);
            }

            public override void OnUnload()
            {
                Unloads++;
            }

            private void Add(string value)
            {
                lock (Trace) { Trace.Add(value); }
            }
        }
    }
}
