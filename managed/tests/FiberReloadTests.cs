using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Threading;
using Sentinel;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Tests
{
    internal static class FiberReloadTests
    {
        private static readonly List<Rage.GameFiber> Handles = new List<Rage.GameFiber>();
        private static readonly List<WeakReference> Owners = new List<WeakReference>();
        private static readonly List<WeakReference> Contexts = new List<WeakReference>();
        private static readonly List<WeakReference> Schedulers = new List<WeakReference>();
        private static int _peerTicks;
        private static int _peakWorkers;

        public static int Main(string[] args)
        {
            try
            {
                if (args.Length == 1 && args[0] == "--non-yielding")
                {
                    IManagedProgramV1 stuck = new NonYieldingPlugin();
                    stuck.OnLoad(new PluginContextV1(null, null));
                    stuck.OnTick(new TickV1(1, .01, 0));
                    throw new Exception("non-yielding callback returned");
                }
                WeakReference owner = Retire(false, null, 0);
                Collect();
                Assert(!owner.IsAlive, "retired fiber facade retained its plugin callback owner");
                Console.WriteLine("PASS retained_handle_releases_callback_owner");
                PeerPlugin peerPlugin = new PeerPlugin();
                IManagedProgramV1 peer = peerPlugin;
                peer.OnLoad(new PluginContextV1(null, null));
                for (int cycle = 0; cycle < 55; cycle++)
                {
                    Retire(false, peer, (ulong)cycle * 2 + 1);
                    Retire(true, peer, (ulong)cycle * 2 + 2);
                    if (cycle == 4) Sample("warmup", 5);
                }
                Sample("after_reload", 50);
                Assert(_peerTicks == 110, "unaffected peer did not tick through both generations");
                peer.OnUnload();
                Assert(!peerPlugin.Fiber.IsAlive, "peer worker did not drain");
                Sample("final_drain", 50);
                Console.WriteLine("PASS managed_reload_50_cycles_two_generations_peer");
                return 0;
            }
            catch (Exception ex)
            {
                Console.Error.WriteLine("FAIL FiberReloadTests: " + ex);
                return 1;
            }
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private static WeakReference Retire(bool throwing, IManagedProgramV1 peer, ulong peerIndex)
        {
            ReloadPlugin plugin = new ReloadPlugin(throwing);
            IManagedProgramV1 host = plugin;
            host.OnLoad(new PluginContextV1(null, null));
            object scheduler = typeof(Sentinel.Plugin).GetField("_fiberScheduler",
                BindingFlags.Instance | BindingFlags.NonPublic).GetValue(plugin);
            Schedulers.Add(new WeakReference(scheduler));
            Contexts.Add(new WeakReference(plugin.Context));
            host.OnTick(new TickV1(1, .01, 0));
            _peakWorkers = Math.Max(_peakWorkers, LiveWorkers(plugin.Fibers));
            plugin.Cancelled.Stop();
            if (throwing)
            {
                bool fault = false;
                try { host.OnTick(new TickV1(2, .01, 0)); }
                catch (InvalidOperationException ex)
                {
                    fault = ex.InnerException != null && ex.InnerException.Message == "reload fixture fault";
                    if (!fault) throw new InvalidOperationException("Unexpected callback fault", ex);
                }
                Assert(fault, "throwing generation did not surface its callback fault");
            }
            else
            {
                host.OnTick(new TickV1(2, .01, 0));
                host.OnTick(new TickV1(3, .01, 0));
                host.OnTick(new TickV1(4, .01, 0));
                Assert(plugin.Calls == 3 && plugin.Nested == 1, "yield/sleep/nested grant sequence changed");
            }
            host.OnUnload();
            Assert(((System.Collections.ICollection)scheduler.GetType().GetField("_fibers",
                BindingFlags.Instance | BindingFlags.NonPublic).GetValue(scheduler)).Count == 0,
                "unload retained scheduler registrations");
            int calls = plugin.Calls;
            bool rejectedWake = false;
            try { plugin.Fiber.Wake(); }
            catch (Rage.Native.NativeCallException) { rejectedWake = true; }
            Assert(rejectedWake, "late wake admitted a retired generation");
            bool rejectedTick = false;
            try { host.OnTick(new TickV1(100, 3600, 0)); }
            catch (InvalidOperationException) { rejectedTick = true; }
            Assert(rejectedTick && plugin.Calls == calls && plugin.CancelledCalls == 1,
                "stale or cancelled callback executed");
            foreach (Rage.GameFiber fiber in plugin.Fibers)
            {
                fiber.Stop();
                Handles.Add(fiber);
                Assert(!fiber.IsAlive, "unload left a live fiber worker");
            }
            WeakReference weak = new WeakReference(plugin);
            Owners.Add(weak);
            if (peer != null) peer.OnTick(new TickV1(peerIndex, .01, 0));
            return weak;
        }

        private static int LiveWorkers(IEnumerable<Rage.GameFiber> fibers)
        {
            int count = 0;
            foreach (Rage.GameFiber fiber in fibers) if (fiber.IsAlive) count++;
            return count;
        }

        private static void Sample(string phase, int cycles)
        {
            Collect();
            int owners = 0, contexts = 0, registrations = 0, callbacks = 0;
            foreach (WeakReference owner in Owners) if (owner.IsAlive) owners++;
            foreach (WeakReference context in Contexts) if (context.IsAlive) contexts++;
            foreach (WeakReference reference in Schedulers)
            {
                object scheduler = reference.Target;
                if (scheduler == null) continue;
                System.Collections.ICollection fibers = (System.Collections.ICollection)scheduler.GetType()
                    .GetField("_fibers", BindingFlags.Instance | BindingFlags.NonPublic).GetValue(scheduler);
                registrations += fibers.Count;
            }
            foreach (Rage.GameFiber handle in Handles)
            {
                object fiber = typeof(Rage.GameFiber).GetField("_fiber", BindingFlags.Instance | BindingFlags.NonPublic).GetValue(handle);
                if (fiber.GetType().GetField("_body", BindingFlags.Instance | BindingFlags.NonPublic).GetValue(fiber) != null) callbacks++;
            }
            int workers = LiveWorkers(Handles);
            using (Process process = Process.GetCurrentProcess())
            {
                process.Refresh();
                Console.WriteLine("MANAGED_SAMPLE phase=" + phase + " cycles=" + cycles
                    + " workers=" + workers + " callbacks=" + callbacks + " registrations=" + registrations
                    + " retained_owners=" + owners + " retained_contexts=" + contexts
                    + " private_bytes=" + process.PrivateMemorySize64 + " process_threads=" + process.Threads.Count
                    + " handles=" + Handles.Count + " peer_ticks=" + _peerTicks + " peak_workers=" + _peakWorkers);
            }
            Assert(workers == 0 && callbacks == 0 && registrations == 0 && owners == 0 && contexts == 0,
                "retired generation resources accumulated");
        }

        private static void Collect()
        {
            GC.Collect();
            GC.WaitForPendingFinalizers();
            GC.Collect();
        }

        private static void Assert(bool value, string message)
        {
            if (!value) throw new InvalidOperationException(message);
        }

        private sealed class ReloadPlugin : Rage.Plugin
        {
            private readonly bool _throwing;
            internal readonly List<Rage.GameFiber> Fibers = new List<Rage.GameFiber>();
            internal Rage.GameFiber Fiber;
            internal Rage.GameFiber Cancelled;
            internal PluginContext Context;
            internal int Calls, Nested, CancelledCalls;
            internal ReloadPlugin(bool throwing) { _throwing = throwing; }
            public override void OnLoad(PluginContext context)
            {
                Context = context;
                Fiber = Add(delegate
                {
                    Calls++;
                    Add(delegate { Nested++; });
                    Rage.GameFiber.Yield();
                    Calls++;
                    Rage.GameFiber.Sleep(20);
                    Calls++;
                    Rage.GameFiber.Wait();
                    Calls++;
                });
                Cancelled = Add(delegate
                {
                    try { CancelledCalls++; Rage.GameFiber.Sleep(60000); CancelledCalls++; }
                    finally { if (_throwing) throw new OwnerException(this); }
                });
                Add(delegate
                {
                    try { Rage.GameFiber.Wait(); Calls += 100; }
                    finally { if (_throwing) throw new OwnerException(this); }
                });
                Add(delegate { });
                if (_throwing) Add(delegate
                {
                    Rage.GameFiber.Yield();
                    throw new OwnerException(this);
                });
            }
            private Rage.GameFiber Add(ThreadStart body)
            {
                Rage.GameFiber fiber = Rage.GameFiber.StartNew(body);
                Fibers.Add(fiber);
                return fiber;
            }
            public override StepResult OnTick(Tick tick) { return StepResult.YieldNextTick(tick.Index); }
        }

        private sealed class PeerPlugin : Rage.Plugin
        {
            internal Rage.GameFiber Fiber;
            public override void OnLoad(PluginContext context)
            {
                Fiber = Rage.GameFiber.StartNew(delegate { while (true) { _peerTicks++; Rage.GameFiber.Yield(); } });
            }
            public override StepResult OnTick(Tick tick) { return StepResult.YieldNextTick(tick.Index); }
        }

        private sealed class OwnerException : Exception
        {
            internal readonly object Owner;
            internal OwnerException(object owner) : base("reload fixture fault") { Owner = owner; }
        }

        private sealed class NonYieldingPlugin : Rage.Plugin
        {
            public override void OnLoad(PluginContext context)
            {
                Rage.GameFiber.StartNew(delegate
                {
                    Console.WriteLine("ENTERED managed_non_yielding_callback");
                    Console.Out.Flush();
                    while (true) Thread.SpinWait(10000);
                });
            }
            public override StepResult OnTick(Tick tick) { return StepResult.YieldNextTick(tick.Index); }
        }
    }
}
