using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Reflection;
using System.Runtime.CompilerServices;
using Sentinel;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Tests
{
    public static class FiberHandlePressureTests
    {
        private static readonly List<Rage.GameFiber> Held = new List<Rage.GameFiber>();
        private static readonly List<WeakReference> Owners = new List<WeakReference>();
        private static readonly List<WeakReference> Contexts = new List<WeakReference>();
        private static readonly List<WeakReference> Schedulers = new List<WeakReference>();
        private static readonly List<WeakReference> Handles = new List<WeakReference>();
        private static bool _retain;
        private static int _peerTicks;

        public static int Main(string[] args)
        {
            try
            {
                Check(args.Length == 0 || (args.Length == 1 && (args[0] == "discarded" || args[0] == "retained")), "invalid mode");
                _retain = args.Length == 1 && args[0] == "retained";
                Peer peer = new Peer();
                IManagedProgramV1 host = peer;
                host.OnLoad(new PluginContextV1(null, null));
                for (int cycle = 1; cycle <= 155; cycle++)
                {
                    host.OnTick(new TickV1((ulong)(cycle * 2 - 1), .01, 0));
                    Retire();
                    host.OnTick(new TickV1((ulong)(cycle * 2), .01, 0));
                    if (cycle == 5 || cycle == 55 || cycle == 105 || cycle == 155) Sample(cycle);
                }
                Check(_peerTicks == 310, "persistent peer missed a before/after tick");
                host.OnUnload();
                Check(!peer.Fiber.IsAlive, "peer worker survived unload");
                Console.WriteLine("PASS fresh_process_handle_windows mode=" + Mode + " windows=3 cycles=155 peer_ticks=310");
                return 0;
            }
            catch (Exception ex) { Console.Error.WriteLine("FAIL FiberHandlePressureTests: " + ex); return 1; }
        }

        private static string Mode { get { return _retain ? "retained" : "discarded"; } }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private static void Retire()
        {
            Generation plugin = new Generation();
            IManagedProgramV1 host = plugin;
            host.OnLoad(new PluginContextV1(null, null));
            Owners.Add(new WeakReference(plugin));
            Contexts.Add(new WeakReference(plugin.Context));
            Schedulers.Add(new WeakReference(Field(plugin, typeof(Plugin), "_fiberScheduler")));
            host.OnTick(new TickV1(1, .01, 0));
            host.OnTick(new TickV1(2, .01, 0));
            host.OnUnload();
            Check(plugin.Calls == 2, "generation grant sequence changed");
            foreach (Rage.GameFiber handle in plugin.Fibers)
            {
                Check(!handle.IsAlive, "unload returned with a live worker");
                Handles.Add(new WeakReference(handle));
                if (_retain) Held.Add(handle);
            }
        }

        private static void Sample(int cycle)
        {
            GC.Collect(); GC.WaitForPendingFinalizers(); GC.Collect();
            int owners = Alive(Owners), contexts = Alive(Contexts), schedulers = Alive(Schedulers);
            int handles = Alive(Handles), callbacks = 0, workers = 0;
            foreach (Rage.GameFiber handle in Held)
            {
                if (handle.IsAlive) workers++;
                object fiber = Field(handle, typeof(Rage.GameFiber), "_fiber");
                if (Field(handle, typeof(Rage.GameFiber), "_body") != null ||
                    Field(fiber, fiber.GetType(), "_body") != null ||
                    Field(fiber, fiber.GetType(), "_context") != null ||
                    Field(fiber, fiber.GetType(), "_scheduler") != null ||
                    Field(fiber, fiber.GetType(), "_stepError") != null) callbacks++;
            }
            Check(owners == 0 && contexts == 0 && schedulers == 0 && callbacks == 0 && workers == 0,
                "retired callback/context/scheduler resources accumulated");
            Check(handles == (_retain ? cycle * 8 : 0) && Held.Count == handles, "harness handle roots disagree");
            using (Process process = Process.GetCurrentProcess())
            {
                process.Refresh();
                Console.WriteLine("HANDLE_SAMPLE mode=" + Mode + " cycle=" + cycle + " handles=" + handles
                    + " held=" + Held.Count + " owners=" + owners + " contexts=" + contexts + " schedulers=" + schedulers
                    + " callbacks=" + callbacks + " workers=" + workers + " peer_ticks=" + _peerTicks
                    + " private_bytes=" + process.PrivateMemorySize64 + " process_threads=" + process.Threads.Count);
            }
        }

        private static int Alive(List<WeakReference> values)
        {
            int count = 0; foreach (WeakReference value in values) if (value.IsAlive) count++; return count;
        }
        private static object Field(object target, Type type, string name)
        {
            return type.GetField(name, BindingFlags.NonPublic | BindingFlags.Instance).GetValue(target);
        }
        private static void Check(bool value, string message) { if (!value) throw new InvalidOperationException(message); }

        private sealed class Generation : Rage.Plugin
        {
            internal readonly List<Rage.GameFiber> Fibers = new List<Rage.GameFiber>();
            internal PluginContext Context;
            internal int Calls;
            public override void OnLoad(PluginContext context)
            {
                Context = context;
                for (int i = 0; i < 8; i++)
                {
                    if (i == 0) Fibers.Add(Rage.GameFiber.StartNew(delegate { Calls++; Rage.GameFiber.Yield(); Calls++; }));
                    else if (i % 2 == 0) Fibers.Add(Rage.GameFiber.StartNew(delegate { Rage.GameFiber.Wait(); GC.KeepAlive(this); }));
                    else Fibers.Add(Rage.GameFiber.StartNew(delegate { GC.KeepAlive(this); }));
                }
            }
            public override StepResult OnTick(Tick tick) { return StepResult.YieldNextTick(tick.Index); }
        }
        private sealed class Peer : Rage.Plugin
        {
            internal Rage.GameFiber Fiber;
            public override void OnLoad(PluginContext context)
            {
                Fiber = Rage.GameFiber.StartNew(delegate { while (true) { _peerTicks++; Rage.GameFiber.Yield(); } });
            }
            public override StepResult OnTick(Tick tick) { return StepResult.YieldNextTick(tick.Index); }
        }
    }
}
