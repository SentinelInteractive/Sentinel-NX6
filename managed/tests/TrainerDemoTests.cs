// Exact offline compilation (required run-hardening-tests.ps1 group):
//   itself + Sentinel.PluginApi\*.cs + Sentinel.Rage\*.cs +
//   Sentinel.Managed.TrainerDemo\*.cs (merged plugin partials: default
//   workflow plus legacy live workflow), referencing
//   Sentinel.Managed.Contract.dll only (x64 exe, C# 5, net48 refs).
// Required $FixtureGroups entry:
//   @{ Name='TrainerDemoTests'; Test='tests\TrainerDemoTests.cs';
//      Sources=@('Sentinel.PluginApi\*.cs','Sentinel.Rage\*.cs',
//                  'Sentinel.Managed.TrainerDemo\*.cs');
//      References=@('Contract') }
//
// Proves the TrainerDemo state machine offline against a scriptable
// fake world (no host, no title, no GPU):
//   * autorun happy path: 60000 ms spawn timeouts, env vehicle model,
//     readback complete only with position+health+model+full title
//     handle (exact handle_lo/handle_hi words), host Delete Ok alone
//     verifies (no confirming snapshot status in any log line);
//   * incomplete readback (FullHandle not advertised) is never
//     claimed complete, never reaches spawned_ready, and cleans up
//     at the spawn deadline with reason=readback_incomplete_*;
//   * delete polls ONLY NotReady; TimedOut/Fault are final
//     unverified with exactly one attempt; StaleRequest without a
//     prior Ok on that side earns no verified claim;
//   * spawn deadline cancels each outstanding request exactly once;
//   * player snapshot failure refuses to start (zero spawn calls);
//   * vehicle model evidence order: readable player vehicle beats
//     env; neither means zero spawns and one hint line;
//   * numeric key overrides stay within the input service bounds;
//   * real key edge via the input service: holding the key does not
//     retrigger, the second edge deletes.
using System;
using System.Collections.Generic;
using System.IO;
using System.Reflection;
using Sentinel.Managed.Contract;
using Sentinel.Managed.TrainerDemo;

namespace Sentinel.Managed.Tests
{
    public static class TrainerDemoTests
    {
        private static int _assertions;

        // Synthetic test-only model keys. The env value is operator
        // evidence in a real run; here it is a fixture constant.
        private const ulong PlayerPedModel = 0x1111222233445555UL;
        private const ulong PlayerVehicleModel = 0x5555666677778888UL;
        private const ulong EnvVehicleModel = 0x0123456789ABCDE0UL;
        private const ulong TitleLow = 0xFEDCBA9876543210UL;
        private const ulong TitleHigh = 0x8123456789ABCDEFUL;
        private const string EnvModelText = "0x0123456789ABCDE0";

        public static int Main()
        {
            _assertions = 0;
            KeyValuePair<string, Action>[] tests = {
                T("TrainerAssemblyUsesOnlyLoaderAllowedFrameworkDependencies", TrainerAssemblyUsesOnlyLoaderAllowedFrameworkDependencies),
                T("AutorunHappyPathTitleHandleAndVerifiedDelete", AutorunHappyPathTitleHandleAndVerifiedDelete),
                T("ReadbackIncompleteNeverClaimedAndCleansUp", ReadbackIncompleteNeverClaimedAndCleansUp),
                T("DeleteNotReadyPollsUntilOk", DeleteNotReadyPollsUntilOk),
                T("DeleteUncertainIsFinalUnverified", DeleteUncertainIsFinalUnverified),
                T("SpawnDeadlineCancelsOutstandingOnce", SpawnDeadlineCancelsOutstandingOnce),
                T("PlayerSnapshotFailureRefusesStart", PlayerSnapshotFailureRefusesStart),
                T("VehicleModelEvidenceOrder", VehicleModelEvidenceOrder),
                T("TriggerVirtualKeyOverridesReachInputService", TriggerVirtualKeyOverridesReachInputService),
                T("KeyEdgeTriggerHoldAndSecondEdge", KeyEdgeTriggerHoldAndSecondEdge)
            };
            int failures = 0;
            foreach (KeyValuePair<string, Action> test in tests)
            {
                int before = _assertions;
                try
                {
                    test.Value();
                    Console.WriteLine("PASS " + test.Key + " ASSERTIONS=" + (_assertions - before));
                }
                catch (Exception ex)
                {
                    failures++;
                    Console.WriteLine("FAIL " + test.Key + " ASSERTIONS=" + (_assertions - before) + ": " + ex.Message);
                    Console.Error.WriteLine(ex);
                }
            }
            Console.WriteLine("TESTS=" + tests.Length + " PASSED=" + (tests.Length - failures)
                + " FAILED=" + failures + " ASSERTIONS=" + _assertions);
            return failures == 0 ? 0 : 1;
        }

        private static KeyValuePair<string, Action> T(string name, Action test)
        {
            return new KeyValuePair<string, Action>(name, test);
        }

        private static void TrainerAssemblyUsesOnlyLoaderAllowedFrameworkDependencies()
        {
            // The fixture also compiles Rage source. Find the separate plugin DLL
            // beside the original Contract reference in the runner's response file.
            string responsePath = Path.ChangeExtension(Assembly.GetExecutingAssembly().Location, ".rsp");
            const string referencePrefix = "/reference:";
            string trainerPath = null;
            foreach (string line in File.ReadLines(responsePath))
            {
                if (!line.StartsWith(referencePrefix, StringComparison.OrdinalIgnoreCase)) continue;
                string referencePath = line.Substring(referencePrefix.Length).Trim('"');
                if (!string.Equals(Path.GetFileName(referencePath), "Sentinel.Managed.Contract.dll",
                    StringComparison.OrdinalIgnoreCase)) continue;
                trainerPath = Path.Combine(Path.GetDirectoryName(referencePath), "Sentinel.Managed.TrainerDemo.dll");
                break;
            }
            Assert(File.Exists(trainerPath), "missing TrainerDemo DLL beside the referenced Contract DLL. Run managed\\build.ps1 -Only Sentinel.Managed.TrainerDemo for the test bin directory.");

            HashSet<string> allowed = new HashSet<string>(StringComparer.OrdinalIgnoreCase)
            {
                "mscorlib", "System", "System.Core", "netstandard",
                "Sentinel.Rage", "Sentinel.PluginApi", "Sentinel.Managed.Contract"
            };
            AssemblyName[] references = Assembly.ReflectionOnlyLoadFrom(trainerPath).GetReferencedAssemblies();
            foreach (AssemblyName reference in references)
            {
                Assert(allowed.Contains(reference.Name),
                    "trainer assembly directly references an assembly outside ChildLoader's dependency allowlist: " + reference.Name);
            }
        }

        // ------------------------------------------------------------------
        // Tests
        // ------------------------------------------------------------------

        private static void AutorunHappyPathTitleHandleAndVerifiedDelete()
        {
            using (EnvScope env = new EnvScope())
            {
                env.Set(TrainerDemoPlugin.AutorunEnvVar, "1");
                env.Set(TrainerDemoPlugin.VehicleModelEnvVar, EnvModelText);
                env.Set("SENTINEL_TRAINER_PED_MODEL", EnvModelText);
                env.Set("SENTINEL_TRAINER_VEHICLE_MODEL", EnvModelText);
                FakeWorld world = new FakeWorld();
                Harness h = new Harness(world, new FakePlainGame());

                h.Tick(1);
                Assert(world.SpawnPedCalls == 1 && world.SpawnVehicleCalls == 1,
                    "autorun must submit one ped and one vehicle on the first valid player");
                Assert(world.LastPedTimeout == 60000u && world.LastVehicleTimeout == 60000u,
                    "spawn timeouts must be the explicit 60000 ms, got ped="
                    + world.LastPedTimeout + " vehicle=" + world.LastVehicleTimeout);
                Assert(world.LastPedModel == PlayerPedModel, "ped model must be the observed player ped model");
                Assert(world.LastVehicleModel == EnvVehicleModel, "vehicle model must be the env value when no player vehicle is readable");
                Assert(Contains(h.Log, "trainer-demo ready ") && Contains(h.Log, "autorun=True"), "ready line missing");
                Assert(Contains(h.Log, "vehicle_model_source=env_vehicle_model"), "env vehicle source not logged");
                Assert(Contains(h.Log, "trainer-demo key_unavailable "), "absent input service must be logged once, not crash");

                h.Tick(2);
                h.Tick(3);
                Assert(CountContaining(h.Log, "complete=True") == 2,
                    "both readbacks must complete (position+health+model+full handle)");
                Assert(CountContaining(h.Log, "missing=none") == 2, "complete readbacks must log missing=none");
                Assert(Contains(h.Log, "handle_lo=0xFEDCBA9876543210"), "handle_lo exact 16-hex word missing");
                Assert(Contains(h.Log, "handle_hi=0x8123456789ABCDEF"), "handle_hi exact 16-hex word missing");
                Assert(Contains(h.Log, "trainer-demo spawned_ready "), "spawned_ready missing after complete readbacks");

                h.Now = 999;
                h.Tick(4);
                Assert(world.DeleteCalls(EntityKindV1.Ped) == 0 && world.DeleteCalls(EntityKindV1.Vehicle) == 0,
                    "autorun delete must wait for the bounded delay after both receipts");
                h.Now = 1000;
                h.Tick(5);
                Assert(Contains(h.Log, "trainer-demo delete_trigger tick=5 source=autorun"), "autorun second trigger missing");
                h.Tick(6);
                Assert(CountContaining(h.Log, "verified=True outcome=verified") == 2,
                    "host Delete Ok alone must verify both entities");
                Assert(CountContaining(h.Log, "verified=True outcome=verified handle_lo=0xFEDCBA9876543210 handle_hi=0x8123456789ABCDEF") == 2,
                    "verified deletion must be correlated with the full original handle pair");
                Assert(!Contains(h.Log, "verify_status="),
                    "no confirming snapshot may be presented as delete proof");
                Assert(world.DeleteCalls(EntityKindV1.Ped) == 1 && world.DeleteCalls(EntityKindV1.Vehicle) == 1,
                    "each entity must be deleted exactly once on Ok");
                Assert(Contains(h.Log, "trainer-demo terminal ") && Contains(h.Log, "reason=demo_complete"),
                    "terminal demo_complete missing");
                int polls = world.PollCalls;
                h.Tick(7);
                Assert(world.PollCalls == polls && world.DeleteCalls(EntityKindV1.Ped) == 1,
                    "terminal ticks must be no-ops");
            }
        }

        private static void ReadbackIncompleteNeverClaimedAndCleansUp()
        {
            using (EnvScope env = new EnvScope())
            {
                env.Set(TrainerDemoPlugin.AutorunEnvVar, "1");
                env.Set(TrainerDemoPlugin.VehicleModelEnvVar, EnvModelText);
                FakeWorld world = new FakeWorld();
                world.AdvertiseFullHandle = false;
                Harness h = new Harness(world, new FakePlainGame());

                h.Tick(1);
                h.Tick(2);
                h.Tick(3);
                Assert(world.SpawnPedCalls == 1 && world.SpawnVehicleCalls == 1, "spawns must be submitted");
                Assert(Contains(h.Log, "complete=False") && Contains(h.Log, "missing=full_handle"),
                    "incomplete readback must say so with the missing field");
                Assert(CountContaining(h.Log, "complete=True") == 0,
                    "absence of the full handle must never look proven");
                Assert(CountContaining(h.Log, "spawned_ready") == 0,
                    "spawned_ready requires complete readbacks on both sides");

                h.Now = 61000;
                h.Tick(4);
                Assert(Contains(h.Log, "source=spawn_budget_expired"), "deadline cleanup trigger missing");
                h.Tick(5);
                Assert(world.DeleteCalls(EntityKindV1.Ped) == 1 && world.DeleteCalls(EntityKindV1.Vehicle) == 1,
                    "receipted entities must be cleaned up at the deadline");
                Assert(Contains(h.Log, "reason=readback_incomplete_cleanup_complete"),
                    "terminal must name the incomplete-readback cleanup");
                Assert(CountContaining(h.Log, "complete=True") == 0, "readback stayed incomplete to the end");
            }
        }

        private static void DeleteNotReadyPollsUntilOk()
        {
            using (EnvScope env = new EnvScope())
            {
                env.Set(TrainerDemoPlugin.AutorunEnvVar, "1");
                env.Set(TrainerDemoPlugin.VehicleModelEnvVar, EnvModelText);
                FakeWorld world = new FakeWorld();
                world.ScriptDelete(EntityKindV1.Ped,
                    NativeCallStatus.NotReady, NativeCallStatus.NotReady, NativeCallStatus.Ok);
                Harness h = new Harness(world, new FakePlainGame());
                DriveToSpawned(h);
                h.Now = 1000;
                h.Tick(4);
                h.Tick(5);
                Assert(world.DeleteCalls(EntityKindV1.Ped) == 1, "first delete attempt missing");
                Assert(Contains(h.Log, "kind=Ped attempt=1") && Contains(h.Log, "outcome=pending"),
                    "NotReady must log pending");
                Assert(CountContaining(h.Log, "trainer-demo terminal ") == 0, "NotReady must not terminate");
                h.Tick(6);
                Assert(world.DeleteCalls(EntityKindV1.Ped) == 2, "second NotReady poll missing");
                h.Tick(7);
                Assert(world.DeleteCalls(EntityKindV1.Ped) == 3, "third attempt must reach host Ok");
                Assert(world.DeleteCalls(EntityKindV1.Vehicle) == 1, "vehicle must delete once");
                Assert(Contains(h.Log, "reason=demo_complete"), "NotReady-poll-then-Ok must complete the demo");
            }
        }

        private static void DeleteUncertainIsFinalUnverified()
        {
            NativeCallStatus[] finals = {
                NativeCallStatus.TimedOut, NativeCallStatus.Fault, NativeCallStatus.StaleRequest
            };
            foreach (NativeCallStatus finalStatus in finals)
            {
                using (EnvScope env = new EnvScope())
                {
                    env.Set(TrainerDemoPlugin.AutorunEnvVar, "1");
                    env.Set(TrainerDemoPlugin.VehicleModelEnvVar, EnvModelText);
                    FakeWorld world = new FakeWorld();
                    world.ScriptDelete(EntityKindV1.Ped, finalStatus);
                    Harness h = new Harness(world, new FakePlainGame());
                    DriveToSpawned(h);
                    h.Now = 1000;
                    h.Tick(4);
                    h.Tick(5);
                    Assert(Contains(h.Log, "kind=Ped attempt=1") && Contains(h.Log, "outcome=final_unverified"),
                        finalStatus + " must be final unverified, never retried");
                    Assert(Contains(h.Log, "verified=False outcome=final_unverified"),
                        finalStatus + " must not earn a verified claim (StaleRequest needs a prior Ok on this side)");
                    Assert(Contains(h.Log, "reason=delete_unverified"),
                        finalStatus + " must terminate delete_unverified");
                    Assert(world.DeleteCalls(EntityKindV1.Ped) == 1,
                        finalStatus + " must not be retried (uncertain effects stay final)");
                    Assert(world.DeleteCalls(EntityKindV1.Vehicle) == 1, "vehicle Ok delete must happen once");
                    h.Tick(6);
                    h.Tick(7);
                    Assert(world.DeleteCalls(EntityKindV1.Ped) == 1,
                        finalStatus + " must still have exactly one attempt after extra ticks");
                }
            }
        }

        private static void SpawnDeadlineCancelsOutstandingOnce()
        {
            using (EnvScope env = new EnvScope())
            {
                env.Set(TrainerDemoPlugin.AutorunEnvVar, "1");
                env.Set(TrainerDemoPlugin.VehicleModelEnvVar, EnvModelText);
                FakeWorld world = new FakeWorld();
                world.NeverReady = true;
                Harness h = new Harness(world, new FakePlainGame());

                h.Tick(1);
                h.Tick(2);
                Assert(world.CancelledRequestIds.Count == 0, "no cancel before the deadline");
                h.Now = 61000;
                h.Tick(3);
                Assert(world.CancelledRequestIds.Count == 2,
                    "deadline must cancel each outstanding request exactly once, got "
                    + world.CancelledRequestIds.Count);
                Assert(world.CancelledRequestIds[0] != world.CancelledRequestIds[1],
                    "cancel must target both distinct requests");
                Assert(CountContaining(h.Log, "trainer-demo spawn_cancel ") == 2, "both cancels must be logged");
                Assert(Contains(h.Log, "host_retains_cleanup=True"), "cancel must retain host cleanup");
                Assert(Contains(h.Log, "reason=spawn_budget_expired"), "budget terminal missing");
                h.Tick(4);
                Assert(world.CancelledRequestIds.Count == 2, "terminal ticks must not re-cancel");
            }
        }

        private static void PlayerSnapshotFailureRefusesStart()
        {
            using (EnvScope env = new EnvScope())
            {
                env.Set(TrainerDemoPlugin.AutorunEnvVar, "1");
                env.Set(TrainerDemoPlugin.VehicleModelEnvVar, EnvModelText);
                FakeWorld world = new FakeWorld();
                world.PlayerSnapshotBroken = true;
                Harness h = new Harness(world, new FakePlainGame());

                h.Ticks(1, 3);
                Assert(world.SpawnPedCalls == 0 && world.SpawnVehicleCalls == 0,
                    "player snapshot failure must refuse the start (no fabricated heading 0)");
                Assert(Contains(h.Log, "trainer-demo player_waiting ") && Contains(h.Log, "reason=snapshot_unavailable"),
                    "snapshot refusal must be logged with its reason");
                Assert(CountContaining(h.Log, "spawn_submitted") == 0, "nothing may be submitted");
                Assert(CountContaining(h.Log, "trainer-demo terminal ") == 0,
                    "autorun waits for a readable player instead of terminating");
            }
        }

        private static void VehicleModelEvidenceOrder()
        {
            // Neither player vehicle nor env: zero spawns, one hint.
            using (EnvScope env = new EnvScope())
            {
                env.Set(TrainerDemoPlugin.AutorunEnvVar, "1");
                FakeWorld world = new FakeWorld();
                Harness h = new Harness(world, new FakePlainGame());
                h.Ticks(1, 3);
                Assert(world.SpawnPedCalls == 0 && world.SpawnVehicleCalls == 0,
                    "no vehicle model evidence must submit nothing (no partial spawn)");
                Assert(CountContaining(h.Log, "trainer-demo vehicle_model ") == 1,
                    "missing-model hint must log once while autorun waits");
                env.Set(TrainerDemoPlugin.VehicleModelEnvVar, EnvModelText);
                h.Tick(4);
                Assert(world.SpawnVehicleCalls == 1 && world.LastVehicleModel == EnvVehicleModel,
                    "a later valid env value must be picked up and used");
            }

            // Readable player vehicle beats the env value.
            using (EnvScope env = new EnvScope())
            {
                env.Set(TrainerDemoPlugin.AutorunEnvVar, "1");
                env.Set(TrainerDemoPlugin.VehicleModelEnvVar, EnvModelText);
                FakeWorld world = new FakeWorld();
                world.PlayerVehiclePresent = true;
                Harness h = new Harness(world, new FakePlainGame());
                h.Tick(1);
                Assert(world.LastVehicleModel == PlayerVehicleModel,
                    "readable player vehicle model must win over env");
                Assert(Contains(h.Log, "vehicle_model_source=player_vehicle_model"),
                    "player-vehicle source must be logged");
            }
        }

        private static void TriggerVirtualKeyOverridesReachInputService()
        {
            AssertTriggerKey(null, 120, "F9");
            AssertTriggerKey(" 121 ", 121, "F10");
            AssertTriggerKey(" 0X41 ", 65, "A");
            AssertTriggerKey("48", 48, "D0");
            AssertTriggerKey("0x87", 135, "F24");
            AssertTriggerKey("0xE8", 232, "232");
            AssertTriggerKey("1", 1, "1");
            AssertTriggerKey("254", 254, "254");
            AssertTriggerKey("0", 120, "F9");
            AssertTriggerKey("255", 120, "F9");
            AssertTriggerKey("invalid", 120, "F9");
        }

        private static void AssertTriggerKey(string setting, int expectedVk, string expectedLabel)
        {
            using (EnvScope env = new EnvScope())
            {
                env.Set(TrainerDemoPlugin.TriggerVkEnvVar, setting);
                FakeInput input = new FakeInput();
                Harness h = new Harness(new FakeWorld(), new FakeInputGame(input));
                h.Tick(1);
                Assert(input.LastVirtualKey == expectedVk, "wrong input VK for " + (setting ?? "unset override"));
                Assert(Contains(h.Log, "trigger_key=" + expectedLabel + " trigger_vk=" + expectedVk + " "),
                    "wrong ready log key for " + (setting ?? "unset override"));
            }
        }

        private static void KeyEdgeTriggerHoldAndSecondEdge()
        {
            using (EnvScope env = new EnvScope()) // autorun unset: manual key mode
            {
                env.Set(TrainerDemoPlugin.VehicleModelEnvVar, EnvModelText);
                FakeWorld world = new FakeWorld();
                FakeInput input = new FakeInput();
                Harness h = new Harness(world, new FakeInputGame(input));

                h.Tick(1);
                Assert(world.SpawnPedCalls == 0, "no key edge, no spawn in manual mode");
                input.Down = true;
                h.Tick(2);
                Assert(world.SpawnPedCalls == 1 && world.SpawnVehicleCalls == 1, "first key edge must spawn");
                h.Tick(3);
                Assert(world.SpawnPedCalls == 1, "polling ticks must not resubmit");
                h.Tick(4);
                Assert(Contains(h.Log, "trainer-demo spawned_ready "), "spawned after second poll");
                Assert(world.DeleteCalls(EntityKindV1.Ped) == 0,
                    "holding the key across ticks must not fire the second trigger");
                input.Down = false;
                h.Tick(5);
                Assert(world.DeleteCalls(EntityKindV1.Ped) == 0, "key release must not trigger");
                input.Down = true;
                h.Tick(6);
                Assert(Contains(h.Log, "trainer-demo delete_trigger tick=6 source=key"), "second edge must delete");
                h.Tick(7);
                Assert(Contains(h.Log, "reason=demo_complete"), "key-driven cycle must complete");
                Assert(CountContaining(h.Log, "trainer-demo trigger ") == 2,
                    "exactly two key edges (spawn + delete) must be logged");
                Assert(world.DeleteCalls(EntityKindV1.Ped) == 1 && world.DeleteCalls(EntityKindV1.Vehicle) == 1,
                    "each entity deleted once via key cycle");
            }
        }

        private static void DriveToSpawned(Harness h)
        {
            h.Tick(1);
            h.Tick(2);
            h.Tick(3);
            Assert(Contains(h.Log, "trainer-demo spawned_ready "), "drive-to-spawned failed");
        }

        // ------------------------------------------------------------------
        // Helpers and fakes
        // ------------------------------------------------------------------

        private static bool Contains(FakeLog log, string substring)
        {
            lock (log.Messages)
            {
                for (int i = 0; i < log.Messages.Count; i++)
                {
                    if (log.Messages[i] != null
                        && log.Messages[i].IndexOf(substring, StringComparison.Ordinal) >= 0) return true;
                }
            }
            return false;
        }

        private static int CountContaining(FakeLog log, string substring)
        {
            int count = 0;
            lock (log.Messages)
            {
                for (int i = 0; i < log.Messages.Count; i++)
                {
                    if (log.Messages[i] != null
                        && log.Messages[i].IndexOf(substring, StringComparison.Ordinal) >= 0) count++;
                }
            }
            return count;
        }

        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new InvalidOperationException(message);
        }

        private sealed class EnvScope : IDisposable
        {
            private static readonly string[] Names = {
                TrainerDemoPlugin.AutorunEnvVar,
                TrainerDemoPlugin.VehicleModelEnvVar,
                TrainerDemoPlugin.TriggerVkEnvVar,
                // Legacy live-workflow names: cleared so a stray legacy
                // setting cannot divert the merged plugin from this
                // fixture's explicit B settings.
                "SENTINEL_TRAINER_PED_MODEL",
                "SENTINEL_TRAINER_VEHICLE_MODEL"
            };
            private readonly string[] _previous = new string[Names.Length];

            internal EnvScope()
            {
                for (int i = 0; i < Names.Length; i++)
                {
                    _previous[i] = Environment.GetEnvironmentVariable(Names[i]);
                    Environment.SetEnvironmentVariable(Names[i], null);
                }
            }

            internal void Set(string name, string value) { Environment.SetEnvironmentVariable(name, value); }

            public void Dispose()
            {
                for (int i = 0; i < Names.Length; i++) Environment.SetEnvironmentVariable(Names[i], _previous[i]);
            }
        }

        private sealed class FakeLog : MarshalByRefObject, ILogSinkV1
        {
            internal readonly List<string> Messages = new List<string>();

            public void Write(string message) { lock (Messages) { Messages.Add(message); } }

            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class FakePlainGame : MarshalByRefObject, INativeReadOnlyV1
        {
            public ulong Time { get { return 0UL; } }
            public ulong FrameCount { get { return 0UL; } }
            public double FrameTime { get { return 0.0; } }

            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class FakeInputGame : MarshalByRefObject, INativeReadOnlyV1, IFacadeServiceProviderV1
        {
            private readonly FakeInput _input;

            internal FakeInputGame(FakeInput input) { _input = input; }

            public ulong Time { get { return 0UL; } }
            public ulong FrameCount { get { return 0UL; } }
            public double FrameTime { get { return 0.0; } }

            public object GetService(string interfaceName)
            {
                return interfaceName == typeof(IInputServiceV1).FullName ? (object)_input : null;
            }

            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class FakeInput : MarshalByRefObject, IInputServiceV1
        {
            internal bool Down;
            internal int LastVirtualKey;

            public NativeCallStatus IsKeyDown(int virtualKey, out bool isDown, out string reason)
            {
                LastVirtualKey = virtualKey;
                isDown = Down;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus GetFocusState(out bool focused, out string reason)
            {
                focused = true;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus GetControlValue(uint group, uint control, out float value, out string reason)
            {
                value = 0f;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus IsControlPressed(uint group, uint control, out bool pressed, out string reason)
            {
                pressed = false;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus IsControlJustPressed(uint group, uint control, out bool pressed, out string reason)
            {
                pressed = false;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus IsControlJustReleased(uint group, uint control, out bool pressed, out string reason)
            {
                pressed = false;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus IsControlDisabled(uint group, uint control, out bool disabled, out string reason)
            {
                disabled = false;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus IsDisabledControlPressed(uint group, uint control, out bool pressed, out string reason)
            {
                pressed = false;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus SetControlDisabled(uint group, uint control, bool disabled, out string reason)
            {
                reason = null;
                return NativeCallStatus.Ok;
            }

            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class Harness
        {
            internal readonly FakeLog Log = new FakeLog();
            internal readonly FakeWorld World;
            internal readonly TrainerDemoPlugin Plugin;
            internal long Now;

            internal Harness(FakeWorld world, MarshalByRefObject game)
            {
                World = world;
                Plugin = new TrainerDemoPlugin(delegate { return Now; });
                Plugin.OnLoad(new PluginContextV1(Log, (INativeReadOnlyV1)game, world));
            }

            internal void Tick(ulong index) { Plugin.OnTick(new TickV1(index, 0.016, 0)); }

            internal void Ticks(ulong first, int count)
            {
                for (int i = 0; i < count; i++) Tick(first + (ulong)i);
            }
        }

        private sealed class FakeWorld : MarshalByRefObject,
            IWorldServiceV1, IEntityWorldServiceV1, IEntitySnapshotServiceV1, IEntityLifecycleServiceV1
        {
            internal bool PlayerAvailable = true;
            internal bool PlayerVehiclePresent;
            internal bool PlayerSnapshotBroken;
            internal bool NeverReady;
            internal bool AdvertiseHealth = true;
            internal bool AdvertiseFullHandle = true;
            internal int ReadyOnPoll = 2;

            internal int SpawnPedCalls;
            internal int SpawnVehicleCalls;
            internal int PollCalls;
            internal ulong LastPedModel;
            internal ulong LastVehicleModel;
            internal uint LastPedTimeout;
            internal uint LastVehicleTimeout;
            internal readonly List<ulong> CancelledRequestIds = new List<ulong>();

            private ulong _nextRequestId = 1000;
            private readonly Dictionary<ulong, FakeRequest> _requests = new Dictionary<ulong, FakeRequest>();
            private readonly Dictionary<ulong, EntitySnapshotV1> _rowsByIssuance =
                new Dictionary<ulong, EntitySnapshotV1>();
            private readonly Dictionary<EntityKindV1, Queue<NativeCallStatus>> _deleteScripts =
                new Dictionary<EntityKindV1, Queue<NativeCallStatus>>();
            private readonly Dictionary<EntityKindV1, int> _deleteCalls =
                new Dictionary<EntityKindV1, int>();

            private sealed class FakeRequest
            {
                internal ulong Id;
                internal ulong Model;
                internal EntityKindV1 Kind;
                internal ulong Generation;
                internal ulong Issuance;
                internal int Polls;
                internal bool Cancelled;
                internal bool RowRegistered;
            }

            internal FakeWorld()
            {
                _deleteScripts[EntityKindV1.Ped] = new Queue<NativeCallStatus>();
                _deleteScripts[EntityKindV1.Vehicle] = new Queue<NativeCallStatus>();
                Register(PlayerPedRow());
                Register(PlayerVehicleRow());
            }

            internal void ScriptDelete(EntityKindV1 kind, params NativeCallStatus[] statuses)
            {
                foreach (NativeCallStatus status in statuses) _deleteScripts[kind].Enqueue(status);
            }

            internal int DeleteCalls(EntityKindV1 kind)
            {
                int calls;
                return _deleteCalls.TryGetValue(kind, out calls) ? calls : 0;
            }

            private static EntitySnapshotV1 PlayerPedRow()
            {
                return new EntitySnapshotV1(21UL, 31UL, NativeCallStatus.Ok, EntityKindV1.Ped,
                    PlayerPedModel, new WorldPositionV1(10f, 20f, 30f), 90f);
            }

            private static EntitySnapshotV1 PlayerVehicleRow()
            {
                return new EntitySnapshotV1(22UL, 32UL, NativeCallStatus.Ok, EntityKindV1.Vehicle,
                    PlayerVehicleModel, new WorldPositionV1(12f, 20f, 30f), 90f);
            }

            private void Register(EntitySnapshotV1 row) { _rowsByIssuance[row.EntityIssuance] = row; }

            private EntitySnapshotV1 FindRow(ulong generation, ulong issuance)
            {
                EntitySnapshotV1 row;
                if (_rowsByIssuance.TryGetValue(issuance, out row) && row.EntityGeneration == generation) return row;
                return new EntitySnapshotV1(generation, issuance, NativeCallStatus.NotFound);
            }

            // IEntityWorldServiceV1
            public EntityQueryV1 GetPlayerEntities()
            {
                List<EntitySnapshotV1> rows = new List<EntitySnapshotV1>();
                if (PlayerAvailable)
                {
                    rows.Add(PlayerPedRow());
                    if (PlayerVehiclePresent) rows.Add(PlayerVehicleRow());
                }
                return new EntityQueryV1(NativeCallStatus.Ok, rows.ToArray());
            }

            public EntityQueryV1 GetEntities(EntityKindV1 kind)
            {
                List<EntitySnapshotV1> rows = new List<EntitySnapshotV1>();
                foreach (KeyValuePair<ulong, EntitySnapshotV1> pair in _rowsByIssuance)
                {
                    if (kind == EntityKindV1.None || pair.Value.Kind == kind) rows.Add(pair.Value);
                }
                return new EntityQueryV1(NativeCallStatus.Ok, rows.ToArray());
            }

            public EntityStateV1 GetEntityState(ulong generation, ulong issuance)
            {
                EntitySnapshotV1 row = FindRow(generation, issuance);
                EntityStateV1 state = new EntityStateV1();
                state.Snapshot = row;
                if (row.Status != NativeCallStatus.Ok) return state;
                EntityFieldsV1 fields = EntityFieldsV1.Exists;
                if (AdvertiseHealth) { fields |= EntityFieldsV1.Health; state.Health = 187; }
                if (AdvertiseFullHandle)
                {
                    fields |= EntityFieldsV1.FullHandle;
                    state.HandleLow = TitleLow;
                    state.HandleHigh = TitleHigh;
                }
                state.Fields = fields;
                state.Exists = true;
                return state;
            }

            public NativeCallStatus MutateEntity(EntityMutationV1 mutation) { return NativeCallStatus.Unsupported; }

            // IEntitySnapshotServiceV1
            public EntitySnapshotV1 GetEntitySnapshot(ulong generation, ulong issuance)
            {
                if (PlayerSnapshotBroken && issuance == 31UL)
                    return new EntitySnapshotV1(generation, issuance, NativeCallStatus.BadState);
                return FindRow(generation, issuance);
            }

            // IEntityLifecycleServiceV1
            public NativeCallStatus DeleteEntity(ulong generation, ulong issuance, uint timeoutMilliseconds)
            {
                EntitySnapshotV1 row = FindRow(generation, issuance);
                EntityKindV1 kind = row.Kind;
                _deleteCalls[kind] = DeleteCalls(kind) + 1;
                Queue<NativeCallStatus> script = _deleteScripts[kind];
                return script.Count > 0 ? script.Dequeue() : NativeCallStatus.Ok;
            }

            // IWorldServiceV1
            public WorldRequestV1 RequestModel(ulong modelKey, uint timeoutMilliseconds)
            {
                return new WorldRequestV1(0, 0, RequestStateV1.Failed, NativeCallStatus.Unsupported, modelKey, 0, 0);
            }

            public ModelReadinessV1 GetModelReadiness(ulong modelKey)
            {
                return new ModelReadinessV1(modelKey, false, NativeCallStatus.Unsupported);
            }

            public WorldRequestV1 SpawnPed(ulong modelKey, WorldPositionV1 position, float headingDegrees, uint timeoutMilliseconds)
            {
                SpawnPedCalls++;
                LastPedModel = modelKey;
                LastPedTimeout = timeoutMilliseconds;
                return Submit(modelKey, EntityKindV1.Ped, 500UL, 501UL, position, headingDegrees);
            }

            public WorldRequestV1 SpawnVehicle(ulong modelKey, WorldPositionV1 position, float headingDegrees, uint timeoutMilliseconds)
            {
                SpawnVehicleCalls++;
                LastVehicleModel = modelKey;
                LastVehicleTimeout = timeoutMilliseconds;
                return Submit(modelKey, EntityKindV1.Vehicle, 600UL, 601UL, position, headingDegrees);
            }

            private WorldRequestV1 Submit(ulong modelKey, EntityKindV1 kind, ulong generation, ulong issuance,
                WorldPositionV1 position, float headingDegrees)
            {
                FakeRequest request = new FakeRequest();
                request.Id = _nextRequestId++;
                request.Model = modelKey;
                request.Kind = kind;
                request.Generation = generation;
                request.Issuance = issuance;
                _requests[request.Id] = request;
                return new WorldRequestV1(request.Id, 77UL, RequestStateV1.Requested,
                    NativeCallStatus.Ok, modelKey, 0, 0);
            }

            public WorldRequestV1 Poll(ulong ownerGeneration, ulong requestId)
            {
                PollCalls++;
                FakeRequest request;
                if (!_requests.TryGetValue(requestId, out request))
                    return new WorldRequestV1(requestId, ownerGeneration, RequestStateV1.Failed,
                        NativeCallStatus.BadState, 0, 0, 0);
                if (request.Cancelled)
                    return Snapshot(request, RequestStateV1.Cancelled, NativeCallStatus.Cancelled, 0, 0);
                request.Polls++;
                if (!NeverReady && request.Polls >= ReadyOnPoll)
                {
                    if (!request.RowRegistered)
                    {
                        request.RowRegistered = true;
                        Register(new EntitySnapshotV1(request.Generation, request.Issuance,
                            NativeCallStatus.Ok, request.Kind, request.Model,
                            request.Kind == EntityKindV1.Ped
                                ? new WorldPositionV1(12f, 20f, 30f)
                                : new WorldPositionV1(10f, 22f, 30f),
                            90f));
                    }
                    return Snapshot(request, RequestStateV1.Ready, NativeCallStatus.Ok,
                        request.Generation, request.Issuance);
                }
                return Snapshot(request, RequestStateV1.Pending, NativeCallStatus.Ok, 0, 0);
            }

            public WorldRequestV1 Cancel(ulong ownerGeneration, ulong requestId)
            {
                FakeRequest request;
                if (!_requests.TryGetValue(requestId, out request))
                    return new WorldRequestV1(requestId, ownerGeneration, RequestStateV1.Failed,
                        NativeCallStatus.BadState, 0, 0, 0);
                request.Cancelled = true;
                CancelledRequestIds.Add(requestId);
                return Snapshot(request, RequestStateV1.Cancelled, NativeCallStatus.Cancelled, 0, 0);
            }

            private static WorldRequestV1 Snapshot(FakeRequest request, RequestStateV1 state,
                NativeCallStatus status, ulong generation, ulong issuance)
            {
                return new WorldRequestV1(request.Id, 77UL, state, status, request.Model,
                    generation, issuance, request.Polls > 0);
            }

            public override object InitializeLifetimeService() { return null; }
        }
    }
}
