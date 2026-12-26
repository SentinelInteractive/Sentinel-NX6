using System;
using System.Collections.Generic;
using System.Threading;
using Sentinel;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Tests
{
    internal static class GameFiberTests
    {
        private static int _failed;
        private static int _tests;
        private static int _assertions;

        public static int Main()
        {
            Run("yield_preserves_stack", YieldPreservesStack);
            Run("wait_uses_host_ticks", WaitUsesHostTicks);
            Run("multiple_fibers_one_step", MultipleFibersOneStep);
            Run("stop_during_wait", StopDuringWait);
            Run("unload_drains_active_fibers", UnloadDrainsActiveFibers);
            Run("unload_waits_for_active_tick", UnloadWaitsForActiveTick);
            Run("fiber_cannot_unload_its_owner", FiberCannotUnloadItsOwner);
            Run("start_on_later_tick", StartOnLaterTick);
            Run("outside_context_rejected", OutsideContextRejected);
            Run("fault_closes_scheduler", FaultClosesScheduler);
            Run("sleep_uses_host_ticks", SleepUsesHostTicks);
            Run("fractional_delta_accumulates", FractionalDeltaAccumulates);
            Run("explicit_wake_timed_and_indefinite", ExplicitWakeTimedAndIndefinite);
            Run("wake_during_tick_grants_next_tick", WakeDuringTickGrantsNextTick);
            Run("duplicate_tick_rejected_and_drains", DuplicateTickRejectedAndDrains);
            Run("large_finite_delta_saturates_clock", LargeFiniteDeltaSaturatesClock);
            Run("stop_before_first_tick", StopBeforeFirstTick);
            Run("stop_after_yield_no_later_resume", StopAfterYieldNoLaterResume);
            Run("fault_on_resume_separate_generation", FaultOnResumeSeparateGeneration);
            Run("unload_during_blocked_fiber_slice", UnloadDuringBlockedFiberSlice);
            Run("invalid_delta_does_not_advance_deadline", InvalidDeltaDoesNotAdvanceDeadline);
            Run("long_frame_yield_once_per_tick", LongFrameYieldOncePerTick);
            Run("sub_100ns_deltas_accumulate", Sub100nsDeltasAccumulate);
            Run("named_start_new", NamedStartNew);
            Run("no_context_unsupported_diagnostics", NoContextUnsupportedDiagnostics);
            Run("callback_without_active_fiber_invalid", CallbackWithoutActiveFiberInvalid);
            Run("negative_delays_rejected", NegativeDelaysRejected);
            Run("unsupported_ops_inside_fiber", UnsupportedOpsInsideFiber);
            Run("invalid_start_requests", InvalidStartRequests);
            Console.WriteLine("FAILURES=" + _failed);
            Console.WriteLine("GameFiberTests tests=" + _tests
                + " passed=" + (_tests - _failed) + " failed=" + _failed
                + " assertions=" + _assertions);
            return _failed == 0 ? 0 : 1;
        }

        private static void YieldPreservesStack()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    if (!object.ReferenceEquals(Rage.GameFiber.Current, plugin.Fiber)
                        || !Rage.GameFiber.CanSleepNow)
                    {
                        throw new Exception("Current did not identify the running facade fiber.");
                    }
                    int local = 41;
                    plugin.Add("first");
                    NestedYield();
                    plugin.Add("local=" + (local + 1));
                    Rage.GameFiber.Yield();
                    plugin.Add("last");
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Equal("", plugin.Trace, "body ran on load");
            Assert(Rage.GameFiber.Current == null && !Rage.GameFiber.CanSleepNow,
                "fiber identity leaked outside a fiber");
            Tick(host, 1, .01);
            Equal("first", plugin.Trace, "first tick");
            Tick(host, 2, .01);
            Equal("first,local=42", plugin.Trace, "second tick");
            Tick(host, 3, .01);
            Equal("first,local=42,last", plugin.Trace, "third tick");
            host.OnUnload();
            Assert(!plugin.Fiber.IsAlive, "completed thread remains alive");
        }

        private static void NestedYield() { Rage.GameFiber.Yield(); }

        private static void WaitUsesHostTicks()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    plugin.Add("wait");
                    Rage.GameFiber.Wait(25);
                    plugin.Add("resume");
                    Rage.GameFiber.Wait(0);
                    plugin.Add("zero");
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            Tick(host, 2, .01);
            Tick(host, 3, .01);
            Equal("wait", plugin.Trace, "wait resumed before deadline");
            Tick(host, 4, .01);
            Equal("wait,resume", plugin.Trace, "wait did not resume at later tick");
            Tick(host, 5, 0);
            Equal("wait,resume,zero", plugin.Trace, "Wait(0) did not yield one tick");
            host.OnUnload();
        }

        private static void MultipleFibersOneStep()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                Rage.GameFiber.StartNew(delegate { plugin.Add("A1"); Rage.GameFiber.Yield(); plugin.Add("A2"); });
                Rage.GameFiber.StartNew(delegate { plugin.Add("B1"); Rage.GameFiber.Yield(); plugin.Add("B2"); });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            Equal("A1,B1", plugin.Trace, "first round order");
            Tick(host, 2, .01);
            Equal("A1,B1,A2,B2", plugin.Trace, "second round order");
            host.OnUnload();
        }

        private static void StopDuringWait()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = new Rage.GameFiber(delegate
                {
                    try { plugin.Add("wait"); Rage.GameFiber.Wait(60000); plugin.Add("bad"); }
                    finally { plugin.Add("finally"); }
                });
                plugin.Fiber.Start();
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            plugin.Fiber.Stop();
            host.OnUnload();
            Equal("wait,finally,unload", plugin.Trace, "stop resumed ordinary body or skipped cleanup");
            Assert(!plugin.Fiber.IsAlive, "stop left a worker alive");
        }

        private static void UnloadDrainsActiveFibers()
        {
            Probe plugin = new Probe();
            Rage.GameFiber second = null;
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    try { Rage.GameFiber.Wait(60000); plugin.Add("bad"); }
                    finally { plugin.Add("A-finally"); }
                });
                second = Rage.GameFiber.StartNew(delegate
                {
                    try { Rage.GameFiber.Yield(); plugin.Add("bad"); }
                    finally { plugin.Add("B-finally"); }
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            host.OnUnload();
            Assert(plugin.Trace.Contains("A-finally") && plugin.Trace.Contains("B-finally"), "unload missed cleanup");
            Assert(plugin.Trace.EndsWith("unload", StringComparison.Ordinal), "unload hook ran before workers drained");
            Assert(!plugin.Fiber.IsAlive && !second.IsAlive, "unload left owned workers alive");
            host.OnUnload();
            Assert(plugin.Unloads == 1, "unload callback repeated");
            Throws<InvalidOperationException>(delegate { Tick(host, 2, .01); });
        }

        private static void StartOnLaterTick()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                Rage.GameFiber.StartNew(delegate
                {
                    plugin.Add("parent");
                    Rage.GameFiber.StartNew(delegate { plugin.Add("child"); });
                    Rage.GameFiber.Yield();
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            Equal("parent", plugin.Trace, "child ran in creation tick");
            Tick(host, 2, .01);
            Equal("parent,child", plugin.Trace, "child did not run later");
            host.OnUnload();
        }

        private static void UnloadWaitsForActiveTick()
        {
            Probe plugin = new Probe();
            ManualResetEvent entered = new ManualResetEvent(false);
            ManualResetEvent release = new ManualResetEvent(false);
            plugin.Tick = delegate
            {
                plugin.Add("tick-start");
                entered.Set();
                if (!release.WaitOne(5000)) throw new Exception("tick release timed out");
                plugin.Add("tick-end");
            };
            IManagedProgramV1 host = Load(plugin);
            Exception tickError = null;
            Exception unloadError = null;
            Thread tickThread = new Thread(new ThreadStart(delegate
            {
                try { Tick(host, 1, .01); }
                catch (Exception ex) { tickError = ex; }
            }));
            tickThread.Start();
            Assert(entered.WaitOne(5000), "tick did not enter");
            Thread unloadThread = new Thread(new ThreadStart(delegate
            {
                try { host.OnUnload(); }
                catch (Exception ex) { unloadError = ex; }
            }));
            unloadThread.Start();
            bool returnedBeforeTick = unloadThread.Join(100);
            release.Set();
            Assert(tickThread.Join(5000) && unloadThread.Join(5000), "tick/unload did not drain");
            Assert(!returnedBeforeTick, "unload returned while tick was active");
            Assert(!plugin.Trace.Contains("tick-start,unload"), "unload hook ran before tick completed");
            Assert(tickError == null && unloadError == null, "tick/unload raised an exception");
            Equal("tick-start,tick-end,unload", plugin.Trace, "unload ordering around active tick");
            entered.Dispose();
            release.Dispose();
        }

        private static void FiberCannotUnloadItsOwner()
        {
            Probe plugin = new Probe();
            IManagedProgramV1 host = plugin;
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    try { host.OnUnload(); }
                    catch (InvalidOperationException) { plugin.Add("unload-rejected"); }
                });
            };
            host.OnLoad(new PluginContextV1(null, null));
            Tick(host, 1, .01);
            Equal("unload-rejected", plugin.Trace, "fiber unloaded its own owner");
            host.OnUnload();
            Equal("unload-rejected,unload", plugin.Trace, "host did not unload after fiber request");
            Assert(!plugin.Fiber.IsAlive, "host unload did not drain the calling fiber");
        }

        private static void OutsideContextRejected()
        {
            Throws<InvalidOperationException>(delegate { Rage.GameFiber.Yield(); });
            Throws<InvalidOperationException>(delegate { Rage.GameFiber.Wait(1); });
            Throws<InvalidOperationException>(delegate { Rage.GameFiber.StartNew(delegate { }); });
        }

        private static void FaultClosesScheduler()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate { plugin.Fiber = Rage.GameFiber.StartNew(delegate { throw new Exception("fixture fault"); }); };
            IManagedProgramV1 host = Load(plugin);
            Throws<InvalidOperationException>(delegate { Tick(host, 1, .01); });
            host.OnUnload();
            Assert(!plugin.Fiber.IsAlive, "fault left thread alive");
        }

        private static void SleepUsesHostTicks()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    int local = 7;
                    plugin.Add("sleep25");
                    Rage.GameFiber.Sleep(25);
                    plugin.Add("resume25:" + (local + 1));
                    Rage.GameFiber.Sleep(0);
                    plugin.Add("zero");
                    Rage.GameFiber.Sleep(10);
                    plugin.Add("sleep10resume");
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            Equal("sleep25", plugin.Trace, "sleep first tick");
            Tick(host, 2, .01);
            Equal("sleep25", plugin.Trace, "sleep resumed after 10ms of 25ms");
            Tick(host, 3, .01);
            Equal("sleep25", plugin.Trace, "sleep resumed after 20ms of 25ms");
            Tick(host, 4, .01);
            Equal("sleep25,resume25:8", plugin.Trace, "sleep did not resume after 25ms of synthetic ticks");
            Tick(host, 5, .01);
            Equal("sleep25,resume25:8,zero", plugin.Trace, "Sleep(0) did not yield exactly one tick");
            Tick(host, 6, .01);
            Equal("sleep25,resume25:8,zero,sleep10resume", plugin.Trace,
                "Sleep(10) did not resume on next 10ms tick");
            host.OnUnload();
            Assert(!plugin.Fiber.IsAlive, "sleep fiber remains alive after completion");
        }

        private static void NamedStartNew()
        {
            Probe plugin = new Probe();
            Rage.GameFiber named = null, unnamed = null, third = null;
            plugin.Load = delegate
            {
                named = Rage.GameFiber.StartNew(delegate
                {
                    plugin.Add("named:" + FiberNameForTrace(Rage.GameFiber.Current) + ":"
                        + (object.ReferenceEquals(Rage.GameFiber.Current, named) ? "self" : "other"));
                }, "named-fiber");
                unnamed = Rage.GameFiber.StartNew(delegate
                {
                    plugin.Add("unnamed:" + FiberNameForTrace(Rage.GameFiber.Current) + ":"
                        + (object.ReferenceEquals(Rage.GameFiber.Current, unnamed) ? "self" : "other"));
                });
                third = new Rage.GameFiber(delegate
                {
                    plugin.Add("ctor:" + FiberNameForTrace(Rage.GameFiber.Current) + ":"
                        + (object.ReferenceEquals(Rage.GameFiber.Current, third) ? "self" : "other"));
                }, "ctor-name");
                third.Name = "renamed";
                third.Start();
            };
            IManagedProgramV1 host = Load(plugin);
            Equal("named-fiber", named.Name, "named StartNew name preserved");
            Assert(unnamed.Name == null, "unnamed StartNew name must be null");
            Equal("renamed", third.Name, "name set before Start preserved");
            Tick(host, 1, .01);
            Equal("named:named-fiber:self,unnamed:<null>:self,ctor:renamed:self",
                plugin.Trace, "named fibers trace");
            Assert(!named.IsAlive && !unnamed.IsAlive && !third.IsAlive,
                "completed named fiber remains alive");
            ExpectAlreadyStarted(delegate { named.Start(); }, "named Start after completion");
            host.OnUnload();
        }

        private static void NoContextUnsupportedDiagnostics()
        {
            bool invoked = false;
            ThreadStart body = delegate { invoked = true; };
            Assert(Rage.GameFiber.Current == null, "Current leaked outside a fiber");
            Assert(!Rage.GameFiber.CanSleepNow, "CanSleepNow leaked outside a fiber");
            Rage.GameFiber unstarted = new Rage.GameFiber(body, "never-started");
            ExpectUnsupported(delegate { Rage.GameFiber.Yield(); },
                "GameFiber.Yield", "no-context Yield");
            ExpectUnsupported(delegate { Rage.GameFiber.Wait(1); },
                "GameFiber.Wait", "no-context Wait(1)");
            ExpectUnsupported(delegate { Rage.GameFiber.Wait(0); },
                "GameFiber.Wait", "no-context Wait(0)");
            ExpectUnsupported(delegate { Rage.GameFiber.Sleep(1); },
                "GameFiber.Sleep", "no-context Sleep(1)");
            ExpectUnsupported(delegate { Rage.GameFiber.Sleep(0); },
                "GameFiber.Sleep", "no-context Sleep(0)");
            ExpectUnsupported(delegate { Rage.GameFiber.Hibernate(); },
                "GameFiber.Hibernate", "no-context Hibernate");
            ExpectUnsupported(delegate { unstarted.Abort(); },
                "GameFiber.Abort", "no-context Abort");
            ExpectUnsupported(delegate { unstarted.Wake(); },
                "GameFiber.Wake", "no-context Wake");
            ExpectUnsupported(delegate { unstarted.Start(); },
                "GameFiber.Start", "no-context instance Start");
            ExpectUnsupported(delegate { Rage.GameFiber.StartNew(body); },
                "GameFiber.StartNew", "no-context StartNew");
            ExpectUnsupported(delegate { Rage.GameFiber.StartNew(body, "named"); },
                "GameFiber.StartNew", "no-context named StartNew");
            Assert(!invoked, "no-context start invoked the fiber body");
            Assert(!unstarted.IsAlive && !unstarted.IsRunning,
                "no-context fiber appears started");
            Assert(Rage.GameFiber.Current == null && !Rage.GameFiber.CanSleepNow,
                "fiber identity leaked after no-context diagnostics");
        }

        private static void CallbackWithoutActiveFiberInvalid()
        {
            Probe plugin = new Probe();
            bool fiberRan = false;
            bool unloadStartRan = false;
            plugin.Load = delegate
            {
                Assert(Rage.GameFiber.Current == null, "OnLoad Current must be null");
                Assert(!Rage.GameFiber.CanSleepNow, "OnLoad CanSleepNow must be false");
                ExpectUnsupported(delegate { Rage.GameFiber.Yield(); },
                    "GameFiber.Yield", "OnLoad Yield");
                ExpectUnsupported(delegate { Rage.GameFiber.Wait(1); },
                    "GameFiber.Wait", "OnLoad Wait");
                ExpectUnsupported(delegate { Rage.GameFiber.Sleep(1); },
                    "GameFiber.Sleep", "OnLoad Sleep");
                ExpectUnsupported(delegate { Rage.GameFiber.Hibernate(); },
                    "GameFiber.Hibernate", "OnLoad Hibernate");
                plugin.Add("load-checked");
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    fiberRan = true;
                    plugin.Add("fiber");
                });
            };
            plugin.Tick = delegate
            {
                Assert(Rage.GameFiber.Current == null, "OnTick Current must be null");
                Assert(!Rage.GameFiber.CanSleepNow, "OnTick CanSleepNow must be false");
                ExpectUnsupported(delegate { Rage.GameFiber.Yield(); },
                    "GameFiber.Yield", "OnTick Yield");
                ExpectUnsupported(delegate { Rage.GameFiber.Wait(1); },
                    "GameFiber.Wait", "OnTick Wait");
                ExpectUnsupported(delegate { Rage.GameFiber.Sleep(1); },
                    "GameFiber.Sleep", "OnTick Sleep");
                ExpectUnsupported(delegate { Rage.GameFiber.Hibernate(); },
                    "GameFiber.Hibernate", "OnTick Hibernate");
                plugin.Add("tick-checked");
            };
            plugin.Unload = delegate
            {
                Assert(Rage.GameFiber.Current == null, "OnUnload Current must be null");
                Assert(!Rage.GameFiber.CanSleepNow, "OnUnload CanSleepNow must be false");
                ExpectUnsupported(delegate { Rage.GameFiber.Yield(); },
                    "GameFiber.Yield", "OnUnload Yield");
                ExpectUnsupported(delegate { Rage.GameFiber.Wait(1); },
                    "GameFiber.Wait", "OnUnload Wait");
                ExpectUnsupported(delegate { Rage.GameFiber.Sleep(1); },
                    "GameFiber.Sleep", "OnUnload Sleep");
                ExpectUnsupported(delegate { Rage.GameFiber.Hibernate(); },
                    "GameFiber.Hibernate", "OnUnload Hibernate");
                ExpectUnsupported(delegate
                {
                    Rage.GameFiber.StartNew(delegate { unloadStartRan = true; });
                }, "GameFiber.StartNew", "OnUnload StartNew on closed scheduler");
                plugin.Add("unload-checked");
            };
            IManagedProgramV1 host = Load(plugin);
            Equal("load-checked", plugin.Trace, "OnLoad callback checks");
            Tick(host, 1, .01);
            Equal("load-checked,fiber,tick-checked", plugin.Trace, "OnTick callback checks");
            Assert(fiberRan, "StartNew from OnLoad did not run the fiber");
            host.OnUnload();
            Equal("load-checked,fiber,tick-checked,unload-checked,unload",
                plugin.Trace, "OnUnload callback checks");
            Assert(!unloadStartRan, "StartNew on closed scheduler invoked the fiber body");
            Assert(plugin.Unloads == 1, "unload callback repeated");
        }

        private static void NegativeDelaysRejected()
        {
            ExpectArgumentOutOfRange(delegate { Rage.GameFiber.Wait(-1); }, "outside Wait(-1)");
            ExpectArgumentOutOfRange(delegate { Rage.GameFiber.Sleep(-1); }, "outside Sleep(-1)");
            ExpectArgumentOutOfRange(delegate { Rage.GameFiber.Wait(int.MinValue); },
                "outside Wait(int.MinValue)");
            ExpectArgumentOutOfRange(delegate { Rage.GameFiber.Sleep(int.MinValue); },
                "outside Sleep(int.MinValue)");
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    RecordArgumentOutOfRange(plugin, "sleep-neg",
                        delegate { Rage.GameFiber.Sleep(-1); });
                    RecordArgumentOutOfRange(plugin, "wait-neg",
                        delegate { Rage.GameFiber.Wait(-25); });
                    plugin.Add("neg-checked");
                    Rage.GameFiber.Sleep(0);
                    plugin.Add("after");
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            Equal("sleep-neg:milliseconds,wait-neg:milliseconds,neg-checked",
                plugin.Trace, "negative delays inside fiber");
            Tick(host, 2, .01);
            Equal("sleep-neg:milliseconds,wait-neg:milliseconds,neg-checked,after",
                plugin.Trace, "fiber did not continue after negative delays");
            host.OnUnload();
            Assert(!plugin.Fiber.IsAlive, "negative-delay fiber remains alive");
        }

        private static void UnsupportedOpsInsideFiber()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    plugin.Add("checks");
                    RecordUnsupported(plugin, "hibernate",
                        delegate { Rage.GameFiber.Hibernate(); });
                    RecordUnsupported(plugin, "abort",
                        delegate { plugin.Fiber.Abort(); });
                    RecordUnsupported(plugin, "wake",
                        delegate { plugin.Fiber.Wake(); });
                    plugin.Add("checked");
                    Rage.GameFiber.Yield();
                    plugin.Add("resumed");
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            Equal("checks,hibernate:GameFiber.Hibernate:not-started:Unsupported"
                + ",abort:GameFiber.Abort:not-started:Unsupported"
                + ",wake:GameFiber.Wake:not-started:Unsupported,checked",
                plugin.Trace, "unsupported ops inside fiber");
            Tick(host, 2, .01);
            Equal("checks,hibernate:GameFiber.Hibernate:not-started:Unsupported"
                + ",abort:GameFiber.Abort:not-started:Unsupported"
                + ",wake:GameFiber.Wake:not-started:Unsupported,checked,resumed",
                plugin.Trace, "fiber did not continue after unsupported ops");
            host.OnUnload();
            Assert(!plugin.Fiber.IsAlive, "unsupported-ops fiber remains alive");
        }

        private static void InvalidStartRequests()
        {
            bool invoked = false;
            ThreadStart body = delegate { invoked = true; };
            ExpectArgumentNull(delegate { GC.KeepAlive(new Rage.GameFiber(null)); },
                "threadStart", "ctor null body");
            ExpectArgumentNull(delegate { GC.KeepAlive(Rage.GameFiber.StartNew(null)); },
                "threadStart", "StartNew null body");
            ExpectArgumentNull(delegate { GC.KeepAlive(Rage.GameFiber.StartNew(null, "named")); },
                "threadStart", "named StartNew null body");
            ExpectArgumentNull(delegate { GC.KeepAlive(new Rage.GameFiber(null, "named")); },
                "threadStart", "named ctor null body");
            Rage.GameFiber never = new Rage.GameFiber(body, "never");
            never.Stop();
            Assert(!never.IsAlive && !never.IsRunning, "unstarted fiber changed state on Stop");
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate { plugin.Add("ran"); });
                RecordInvalidOperation(plugin, "double-start",
                    delegate { plugin.Fiber.Start(); });
                plugin.Add("load-done");
            };
            IManagedProgramV1 host = Load(plugin);
            Equal("double-start:InvalidOperationException:"
                + "The managed fiber has already been started.,load-done",
                plugin.Trace, "double start during load");
            Tick(host, 1, .01);
            Equal("double-start:InvalidOperationException:"
                + "The managed fiber has already been started.,load-done,ran",
                plugin.Trace, "fiber did not run after double-start rejection");
            ExpectAlreadyStarted(delegate { plugin.Fiber.Start(); }, "Start after completion");
            host.OnUnload();
            Assert(!plugin.Fiber.IsAlive, "invalid-start fiber remains alive");
            Assert(!invoked, "never-started fiber body was invoked");
        }

        private static void FractionalDeltaAccumulates()
        {
            // Each 0.0005s delta is below 1ms: flooring per tick would lose
            // it forever. The cumulative tick clock must keep it, so two
            // post-wait deltas of .0005 reach the 1ms deadline exactly.
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    int local = 4;
                    plugin.Add("wait1ms");
                    Rage.GameFiber.Wait(1);
                    plugin.Add("resumed:" + (local + 1));
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .0005);
            Equal("wait1ms", plugin.Trace, "fractional first tick");
            Tick(host, 2, .0005);
            Equal("wait1ms", plugin.Trace, "fractional wait resumed after only .0005s elapsed");
            Tick(host, 3, 0);
            Equal("wait1ms", plugin.Trace, "zero delta advanced the timed wait");
            Tick(host, 4, .0005);
            Equal("wait1ms,resumed:5", plugin.Trace, "fractional deltas did not accumulate to 1ms");
            host.OnUnload();
            Assert(!plugin.Fiber.IsAlive, "fractional fiber remains alive");
        }

        private static void LargeFiniteDeltaSaturatesClock()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    plugin.Add("wait");
                    Rage.GameFiber.Wait(1);
                    plugin.Add("resumed");
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            Equal("wait", plugin.Trace, "large-delta first tick");
            Tick(host, 2, double.MaxValue);
            Equal("wait,resumed", plugin.Trace, "max finite delta did not saturate and expire the wait");
            host.OnUnload();
            Assert(!plugin.Fiber.IsAlive, "large-delta fiber remains alive");
        }

        private static void ExplicitWakeTimedAndIndefinite()
        {
            Probe plugin = new Probe();
            Rage.GameFiber timed = null;
            Rage.GameFiber parked = null;
            plugin.Load = delegate
            {
                timed = Rage.GameFiber.StartNew(delegate
                {
                    try
                    {
                        plugin.Add("timed-wait");
                        Rage.GameFiber.Wait(60000);
                        plugin.Add("timed-resumed");
                    }
                    finally { plugin.Add("timed-finally"); }
                });
                parked = Rage.GameFiber.StartNew(delegate
                {
                    try
                    {
                        plugin.Add("parked");
                        Rage.GameFiber.Wait();
                        plugin.Add("parked-resumed");
                    }
                    finally { plugin.Add("parked-finally"); }
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            Equal("timed-wait,parked", plugin.Trace, "explicit wake first tick");
            Tick(host, 2, 10.0);
            Equal("timed-wait,parked", plugin.Trace, "timed/indefinite park expired on elapsed time alone");
            timed.Wake();
            Tick(host, 3, .01);
            Equal("timed-wait,parked,timed-resumed,timed-finally", plugin.Trace,
                "explicit wake did not resume timed fiber at next tick");
            ExpectUnsupported(delegate { timed.Wake(); }, "GameFiber.Wake",
                "wake of finished fiber");
            parked.Wake();
            Tick(host, 4, .01);
            Equal("timed-wait,parked,timed-resumed,timed-finally,parked-resumed,parked-finally",
                plugin.Trace, "explicit wake did not resume indefinite park at next tick");
            host.OnUnload();
            Assert(!timed.IsAlive && !parked.IsAlive, "woken fibers remain alive after unload");
        }

        private static void WakeDuringTickGrantsNextTick()
        {
            Probe plugin = new Probe();
            Rage.GameFiber sleeper = null;
            plugin.Load = delegate
            {
                sleeper = Rage.GameFiber.StartNew(delegate
                {
                    plugin.Add("sleeper-park");
                    Rage.GameFiber.Wait();
                    plugin.Add("sleeper-resumed");
                });
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    plugin.Add("waker-start");
                    Rage.GameFiber.Yield();
                    plugin.Add("waker-wake");
                    sleeper.Wake();
                    plugin.Add("waker-done");
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            Equal("sleeper-park,waker-start", plugin.Trace, "wake-during-tick first tick");
            Tick(host, 2, .01);
            Equal("sleeper-park,waker-start,waker-wake,waker-done", plugin.Trace,
                "fiber woken during a tick resumed in that same tick");
            Tick(host, 3, .01);
            Equal("sleeper-park,waker-start,waker-wake,waker-done,sleeper-resumed", plugin.Trace,
                "fiber woken during previous tick did not resume at next tick");
            host.OnUnload();
            Assert(!sleeper.IsAlive && !plugin.Fiber.IsAlive, "wake-during-tick fibers remain alive");
        }

        private static void DuplicateTickRejectedAndDrains()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    try { Rage.GameFiber.Yield(); plugin.Add("bad"); }
                    finally { plugin.Add("finally"); }
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            Equal("", plugin.Trace, "duplicate-tick first tick");
            Throws<InvalidOperationException>(delegate { Tick(host, 1, .01); });
            Equal("finally", plugin.Trace, "duplicate tick was granted or did not drain the fiber");
            Assert(!plugin.Fiber.IsAlive, "duplicate tick left the fiber thread alive");
            host.OnUnload();
            Equal("finally,unload", plugin.Trace, "duplicate tick unload ordering");
            Assert(plugin.Unloads == 1, "duplicate tick unload repeated");
        }

        private static void StopBeforeFirstTick()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = new Rage.GameFiber(delegate
                {
                    try { plugin.Add("bad"); }
                    finally { plugin.Add("bad-finally"); }
                });
                plugin.Fiber.Start();
                plugin.Fiber.Stop();
            };
            IManagedProgramV1 host = Load(plugin);
            Equal("", plugin.Trace, "stop before first tick entered the body");
            Assert(!plugin.Fiber.IsAlive && !plugin.Fiber.IsRunning,
                "stopped-before-start fiber appears live");
            Tick(host, 1, .01);
            Tick(host, 2, .01);
            Equal("", plugin.Trace, "stopped-before-first-tick fiber resumed on a later tick");
            host.OnUnload();
            Equal("unload", plugin.Trace, "stop-before-first-tick unload ordering");
        }

        private static void StopAfterYieldNoLaterResume()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    try
                    {
                        plugin.Add("start");
                        Rage.GameFiber.Yield();
                        plugin.Add("bad");
                    }
                    finally { plugin.Add("finally"); }
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            Equal("start", plugin.Trace, "stop-after-yield first tick");
            plugin.Fiber.Stop();
            Equal("start,finally", plugin.Trace, "stop after yield did not release the parked fiber");
            Assert(!plugin.Fiber.IsAlive, "stop after yield left the fiber thread alive");
            Tick(host, 2, .01);
            Tick(host, 3, .01);
            Equal("start,finally", plugin.Trace, "stopped fiber resumed on a later tick");
            host.OnUnload();
            Equal("start,finally,unload", plugin.Trace, "stop-after-yield unload ordering");
        }

        private static void FaultOnResumeSeparateGeneration()
        {
            Probe bad = new Probe();
            bad.Load = delegate
            {
                bad.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    bad.Add("bad-start");
                    Rage.GameFiber.Yield();
                    bad.Add("bad-resume");
                    throw new Exception("fault on resume");
                });
            };
            IManagedProgramV1 badHost = Load(bad);
            Tick(badHost, 1, .01);
            Equal("bad-start", bad.Trace, "fault-on-resume first tick");
            Throws<InvalidOperationException>(delegate { Tick(badHost, 2, .01); });
            Equal("bad-start,bad-resume", bad.Trace, "fault-on-resume did not run the resume slice");
            badHost.OnUnload();
            Assert(!bad.Fiber.IsAlive, "faulted generation fiber remains alive");

            // A separate healthy generation is unaffected by the fault above.
            Probe good = new Probe();
            good.Load = delegate
            {
                good.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    int local = 41;
                    good.Add("start");
                    Rage.GameFiber.Yield();
                    good.Add("resume:" + (local + 1));
                });
            };
            IManagedProgramV1 goodHost = Load(good);
            Tick(goodHost, 1, .01);
            Equal("start", good.Trace, "healthy generation first tick");
            Tick(goodHost, 2, .01);
            Equal("start,resume:42", good.Trace, "healthy generation did not resume after fault elsewhere");
            goodHost.OnUnload();
            Assert(!good.Fiber.IsAlive, "healthy generation fiber remains alive");
        }

        private static void UnloadDuringBlockedFiberSlice()
        {
            Probe plugin = new Probe();
            ManualResetEvent entered = new ManualResetEvent(false);
            ManualResetEvent release = new ManualResetEvent(false);
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    try
                    {
                        plugin.Add("fiber-start");
                        entered.Set();
                        if (!release.WaitOne(5000)) throw new Exception("fiber latch timed out");
                        plugin.Add("fiber-end");
                        Rage.GameFiber.Yield();
                        plugin.Add("bad");
                    }
                    finally { plugin.Add("fiber-finally"); }
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Exception tickError = null;
            Exception unloadError = null;
            Thread tickThread = new Thread(new ThreadStart(delegate
            {
                try { Tick(host, 1, .01); }
                catch (Exception ex) { tickError = ex; }
            }));
            tickThread.Start();
            try
            {
                Assert(entered.WaitOne(5000), "blocked fiber slice did not enter");
                Thread unloadThread = new Thread(new ThreadStart(delegate
                {
                    try { host.OnUnload(); }
                    catch (Exception ex) { unloadError = ex; }
                }));
                unloadThread.Start();
                bool returnedBeforeSlice;
                try { returnedBeforeSlice = unloadThread.Join(100); }
                finally { release.Set(); }
                Assert(!returnedBeforeSlice, "unload returned while a fiber slice was blocked");
                Assert(tickThread.Join(5000) && unloadThread.Join(5000),
                    "blocked slice tick/unload did not drain");
            }
            finally
            {
                release.Set();
            }
            Assert(tickError == null && unloadError == null, "blocked slice tick/unload raised");
            Equal("fiber-start,fiber-end,fiber-finally,unload", plugin.Trace,
                "unload during blocked slice ordering");
            Assert(!plugin.Fiber.IsAlive, "blocked slice fiber remains alive after unload");
            entered.Dispose();
            release.Dispose();
        }

        private static void InvalidDeltaDoesNotAdvanceDeadline()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    int local = 9;
                    plugin.Add("start");
                    Rage.GameFiber.Yield();
                    plugin.Add("yielded");
                    Rage.GameFiber.Wait(10);
                    plugin.Add("resumed:" + (local + 1));
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, .01);
            Equal("start", plugin.Trace, "invalid-delta first tick");
            // Yield still advances one activation on a zero-delta frame.
            Tick(host, 2, 0);
            Equal("start,yielded", plugin.Trace, "yield did not advance on zero-delta frame");
            Tick(host, 3, -1);
            Equal("start,yielded", plugin.Trace, "negative delta advanced the wait deadline");
            Tick(host, 4, double.NaN);
            Equal("start,yielded", plugin.Trace, "NaN delta advanced the wait deadline");
            Tick(host, 5, double.PositiveInfinity);
            Equal("start,yielded", plugin.Trace, "+Infinity delta advanced the wait deadline");
            Tick(host, 6, .01);
            Equal("start,yielded,resumed:10", plugin.Trace,
                "valid positive delta did not expire the wait after invalid deltas");
            host.OnUnload();
            Assert(!plugin.Fiber.IsAlive, "invalid-delta fiber remains alive");
        }

        private static void LongFrameYieldOncePerTick()
        {
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    for (int i = 0; i < 3; i++)
                    {
                        plugin.Add("iter" + i);
                        Rage.GameFiber.Yield();
                    }
                    plugin.Add("done");
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, 3600.0);
            Equal("iter0", plugin.Trace, "long frame granted more than one yield-loop slice");
            Tick(host, 2, 3600.0);
            Equal("iter0,iter1", plugin.Trace, "long frame second slice missing or extra");
            Tick(host, 3, 3600.0);
            Equal("iter0,iter1,iter2", plugin.Trace, "long frame third slice missing or extra");
            Tick(host, 4, 3600.0);
            Equal("iter0,iter1,iter2,done", plugin.Trace, "yield loop did not finish after one slice per tick");
            host.OnUnload();
            Assert(!plugin.Fiber.IsAlive, "long-frame yield fiber remains alive");
        }

        private static void Sub100nsDeltasAccumulate()
        {
            // 40ns per tick is 0.4 of a 100ns tick: flooring per tick would
            // never reach the 1ms deadline. With the remainder carried,
            // exactly 25000 such deltas after the wait reach 1ms.
            Probe plugin = new Probe();
            plugin.Load = delegate
            {
                plugin.Fiber = Rage.GameFiber.StartNew(delegate
                {
                    plugin.Add("wait1ms");
                    Rage.GameFiber.Wait(1);
                    plugin.Add("resumed");
                });
            };
            IManagedProgramV1 host = Load(plugin);
            Tick(host, 1, 0);
            Equal("wait1ms", plugin.Trace, "sub-100ns first tick");
            for (ulong index = 2; index <= 25000; index++)
            {
                Tick(host, index, 0.00000004);
            }
            Equal("wait1ms", plugin.Trace, "sub-100ns deltas expired the wait before 25000 deltas");
            Tick(host, 25001, 0.00000004);
            Equal("wait1ms,resumed", plugin.Trace, "sub-100ns deltas did not accumulate to 1ms");
            host.OnUnload();
            Assert(!plugin.Fiber.IsAlive, "sub-100ns fiber remains alive");
        }

        private static IManagedProgramV1 Load(Probe plugin)
        {
            IManagedProgramV1 host = plugin;
            host.OnLoad(new PluginContextV1(null, null));
            return host;
        }

        private static void Tick(IManagedProgramV1 host, ulong index, double delta)
        {
            StepResultV1 result = host.OnTick(new TickV1(index, delta, 0));
            Assert(result.Size == 16 && result.Status == ManagedStatus.Ok, "step ABI changed");
        }

        private static void Throws<T>(Action action) where T : Exception
        {
            try { action(); }
            catch (T) { _assertions++; return; }
            _assertions++;
            throw new Exception("expected " + typeof(T).Name);
        }

        private static Rage.Native.NativeCallException ExpectUnsupported(
            Action action, string expectedOperation, string label)
        {
            Rage.Native.NativeCallException caught = null;
            try { action(); }
            catch (Rage.Native.NativeCallException ex) { caught = ex; }
            Assert(caught != null, label + ": expected NativeCallException");
            Assert(caught.GetType() == typeof(Rage.Native.NativeCallException),
                label + ": exception type must be NativeCallException exact");
            Assert(caught.Status == NativeCallStatus.Unsupported,
                label + ": Status expected Unsupported actual=" + caught.Status);
            Assert(!caught.MayHaveStarted,
                label + ": MayHaveStarted must be false when no operation started");
            Equal(expectedOperation, caught.Operation, label + ": Operation");
            return caught;
        }

        private static void ExpectArgumentOutOfRange(Action action, string label)
        {
            ArgumentOutOfRangeException caught = null;
            try { action(); }
            catch (ArgumentOutOfRangeException ex) { caught = ex; }
            Assert(caught != null, label + ": expected ArgumentOutOfRangeException");
            Equal("milliseconds", caught.ParamName, label + ": ParamName");
        }

        private static void ExpectArgumentNull(Action action, string expectedParam, string label)
        {
            ArgumentNullException caught = null;
            try { action(); }
            catch (ArgumentNullException ex) { caught = ex; }
            Assert(caught != null, label + ": expected ArgumentNullException");
            Equal(expectedParam, caught.ParamName, label + ": ParamName");
        }

        private static void ExpectAlreadyStarted(Action action, string label)
        {
            InvalidOperationException caught = null;
            try { action(); }
            catch (InvalidOperationException ex) { caught = ex; }
            Assert(caught != null, label + ": expected InvalidOperationException");
            Assert(caught.GetType() == typeof(InvalidOperationException),
                label + ": already-started must be plain InvalidOperationException actual="
                + caught.GetType().Name);
            Equal("The managed fiber has already been started.", caught.Message,
                label + ": message");
        }

        private static void RecordUnsupported(Probe plugin, string label, Action action)
        {
            try { action(); plugin.Add(label + ":no-throw"); }
            catch (Rage.Native.NativeCallException ex)
            {
                plugin.Add(label + ":" + ex.Operation + ":"
                    + (ex.MayHaveStarted ? "started" : "not-started") + ":" + ex.Status);
            }
        }

        private static void RecordArgumentOutOfRange(Probe plugin, string label, Action action)
        {
            try { action(); plugin.Add(label + ":no-throw"); }
            catch (ArgumentOutOfRangeException ex)
            {
                plugin.Add(label + ":" + ex.ParamName);
            }
        }

        private static void RecordInvalidOperation(Probe plugin, string label, Action action)
        {
            try { action(); plugin.Add(label + ":no-throw"); }
            catch (InvalidOperationException ex)
            {
                plugin.Add(label + ":" + ex.GetType().Name + ":" + ex.Message);
            }
        }

        private static string FiberNameForTrace(Rage.GameFiber fiber)
        {
            if (fiber == null) return "<none>";
            return fiber.Name == null ? "<null>" : fiber.Name;
        }

        private static void Equal(string expected, string actual, string message)
        {
            Assert(expected == actual, message + ": expected=" + expected + " actual=" + actual);
        }
        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new Exception(message);
        }
        private static void Run(string name, Action body)
        {
            _tests++;
            try { body(); Console.WriteLine("PASS " + name); }
            catch (Exception ex) { _failed++; Console.WriteLine("FAIL " + name + ": " + ex); }
        }

        private sealed class Probe : Rage.Plugin
        {
            private readonly List<string> _trace = new List<string>();
            internal Action Load;
            internal Action Tick;
            internal Action Unload;
            internal Rage.GameFiber Fiber;
            internal int Unloads;
            internal string Trace { get { lock (_trace) { return string.Join(",", _trace.ToArray()); } } }
            internal void Add(string value) { lock (_trace) { _trace.Add(value); } }
            public override void OnLoad(PluginContext context) { if (Load != null) Load(); }
            public override StepResult OnTick(Tick tick)
            {
                if (Tick != null) Tick();
                return StepResult.YieldNextTick(tick.Index);
            }
            public override void OnUnload()
            {
                Unloads++;
                if (Unload != null) Unload();
                Add("unload");
            }
        }
    }
}
