// Built trainer (legacy live workflow) and facade assemblies, exercised
// through the contract and ChildLoader. Restored from the A
// TrainerDemoTests fixture; the B plugin state machine is covered
// separately by TrainerDemoTests.cs in its own fixture. The merged
// plugin gives explicit B settings precedence, so Main clears the B
// setting names below and selects this workflow via the legacy env.
using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Threading;
using Sentinel.Managed.Bootstrap;
using Sentinel.Managed.Contract;
using Sentinel.Managed.TrainerDemo;

namespace Sentinel.Managed.Tests
{
    internal static class TrainerDemoLiveWorldTests
    {
        private const string PedModelVariable = "SENTINEL_TRAINER_PED_MODEL";
        private const string VehicleModelVariable = "SENTINEL_TRAINER_VEHICLE_MODEL";
        private const string AutorunVariable = "SENTINEL_TRAINER_DEMO_AUTORUN";
        private const string DemoVehicleModelVariable = "SENTINEL_TRAINER_DEMO_VEHICLE_MODEL";
        private const string TriggerVkVariable = "SENTINEL_TRAINER_DEMO_TRIGGER_VK";
        private const ulong PedModel = 0xFEDCBA9876543210UL;
        private const ulong VehicleModel = 0xABCDEF0123456789UL;
        private static int _assertions;

        public static int Main(string[] args)
        {
            if (args.Length == 2 && args[0] == "--signal")
            {
                using (var signal = EventWaitHandle.OpenExisting(args[1]))
                    return signal.Set() ? 0 : 1;
            }
            string oldPed = Environment.GetEnvironmentVariable(PedModelVariable);
            string oldVehicle = Environment.GetEnvironmentVariable(VehicleModelVariable);
            string oldAutorun = Environment.GetEnvironmentVariable(AutorunVariable);
            string oldDemoVehicle = Environment.GetEnvironmentVariable(DemoVehicleModelVariable);
            string oldTriggerVk = Environment.GetEnvironmentVariable(TriggerVkVariable);
            CultureInfo oldCulture = Thread.CurrentThread.CurrentCulture;
            try
            {
                Thread.CurrentThread.CurrentCulture = CultureInfo.GetCultureInfo("fr-FR");
                Environment.SetEnvironmentVariable(AutorunVariable, null);
                Environment.SetEnvironmentVariable(DemoVehicleModelVariable, null);
                Environment.SetEnvironmentVariable(TriggerVkVariable, null);
                Environment.SetEnvironmentVariable(PedModelVariable, "0xFEDCBA9876543210");
                Environment.SetEnvironmentVariable(VehicleModelVariable, "ABCDEF0123456789");
                BuiltEntryLoadsAndUnloadsThroughChildLoader();
                SpawnReadbackAndSecondTriggerDeletion();
                BackgroundSignals(false);
                BackgroundSignals(true);
                UnavailablePlayerAndWorldAreSafe();
                VehicleRequiresAPlayerAtSubmission();
                EarlySecondTriggerDeletesOnlyIssuedEntities();
                PendingDeletesPollOriginalIssuances();
                TerminalDeleteFailureStopsPollingThatEntity();
                UncertainFailuresDoNotRepeatEffects();
                UnloadLeavesPendingWorkWithTheHost();
                CatalogDefaultsWorkWithoutConsole();
                InvalidModelConfigurationDoesNotSubmit();
                Console.WriteLine("PASS trainer demo ({0} assertions)", _assertions);
                return 0;
            }
            catch (Exception error)
            {
                Console.Error.WriteLine("FAIL trainer demo: " + error);
                return 1;
            }
            finally
            {
                Environment.SetEnvironmentVariable(PedModelVariable, oldPed);
                Environment.SetEnvironmentVariable(VehicleModelVariable, oldVehicle);
                Environment.SetEnvironmentVariable(AutorunVariable, oldAutorun);
                Environment.SetEnvironmentVariable(DemoVehicleModelVariable, oldDemoVehicle);
                Environment.SetEnvironmentVariable(TriggerVkVariable, oldTriggerVk);
                Thread.CurrentThread.CurrentCulture = oldCulture;
            }
        }

        private static void BuiltEntryLoadsAndUnloadsThroughChildLoader()
        {
            string pluginPath = typeof(TrainerDemoPlugin).Assembly.Location;
            string entry = File.ReadAllText(Path.ChangeExtension(pluginPath, ".entry")).Trim();
            var contract = typeof(ContractInfo).Assembly;
            IChildLoaderV1 loader = new ChildLoader();
            string error;
            Assert(loader.Initialize(pluginPath, entry, contract.Location, contract.FullName,
                "happy", IntPtr.Zero, IntPtr.Zero, out error) == ManagedStatus.Ok,
                "child loader rejected the built trainer: " + error);
            try
            {
                ulong ticks;
                StepResultV1 result = loader.Tick(new TickV1(1, 0.016, 0), out ticks, out error);
                Assert(result.Status == ManagedStatus.Ok && result.TickCount == 1 && ticks == 1,
                    "trainer faulted in the child loader without facade services: " + error);
            }
            finally
            {
                ulong cleanups;
                Assert(loader.TryCleanup(1000, out cleanups, out error) == ManagedStatus.Ok && cleanups == 1,
                    "child-loader trainer cleanup failed: " + error);
            }
        }

        private static void SpawnReadbackAndSecondTriggerDeletion()
        {
            using (Fixture fixture = new Fixture())
            {
                Assert(fixture.Logged("ready", "trigger=F11"), "load did not log readiness");
                fixture.Step(true);
                fixture.Io.Focused = false;
                fixture.Step(true);
                fixture.Io.Focused = true;
                fixture.Step(true);
                fixture.Step(false);
                fixture.Io.ConsoleOpen = true;
                fixture.Step(true);
                fixture.Io.ConsoleOpen = false;
                fixture.Step(true);
                Assert(fixture.Live.PlayerCalls == 0 && fixture.Live.Spawns.Count == 0,
                    "a held, unfocused, or console-open key triggered world work");

                fixture.Live.PlayerPosition = new WorldPositionV1(10, 20, 30.25f);
                fixture.Press();
                Assert(fixture.Live.Spawns.Count == 1 && fixture.Live.PollCalls == 0,
                    "a fresh key press did not submit exactly one asynchronous ped request");
                fixture.Live.PlayerPosition = new WorldPositionV1(-10, 40, 50);
                fixture.Live.PlayerHeading = 90f;
                fixture.Step(true);
                fixture.Step(true);
                Assert(fixture.Live.Spawns.Count == 2 && fixture.Live.DeleteCalls.Count == 0,
                    "the vehicle was skipped or a held key deleted the results");
                Assert(fixture.Synthetic.Spawns.Count == 0, "the trainer submitted synthetic work");
                Assert(fixture.Live.Spawns[0].Kind == EntityKindV1.Ped && fixture.Live.Spawns[0].Model == PedModel
                    && Math.Abs(fixture.Live.Spawns[0].Position.X - 8.585786f) < 0.0001f
                    && Math.Abs(fixture.Live.Spawns[0].Position.Y - 18.585786f) < 0.0001f
                    && fixture.Live.Spawns[0].Position.Z == 30.25f && fixture.Live.Spawns[0].Heading == 45f,
                    "ped was not placed two metres to the player's left at the observed heading");
                Assert(fixture.Live.Spawns[1].Kind == EntityKindV1.Vehicle && fixture.Live.Spawns[1].Model == VehicleModel
                    && fixture.Live.Spawns[1].Position.X == -10f && fixture.Live.Spawns[1].Position.Y == 42f
                    && fixture.Live.Spawns[1].Position.Z == 50f && fixture.Live.Spawns[1].Heading == 90f,
                    "vehicle was not placed two metres to the right of the updated player position");
                Assert(fixture.Live.Spawns[0].LogBeforeSubmission ==
                    "trainer-demo player position=(10,20,30.25) heading_degrees=45 status=Ok"
                    && fixture.Live.Spawns[1].LogBeforeSubmission ==
                    "trainer-demo player position=(-10,40,50) heading_degrees=90 status=Ok",
                    "each submission must be preceded by the observed player position and heading in invariant culture");
                Assert(fixture.Logged("spawn", "kind=Ped", "offset_m=2.0", "offset=(-")
                    && fixture.Logged("spawn", "kind=Vehicle", "offset_m=2.0", "offset=(0,2,0)"),
                    "spawn logs did not contain the submitted offsets");
                Assert(fixture.Logged("spawn_result", "kind=Ped", "state=Ready")
                    && fixture.Logged("spawn_result", "kind=Vehicle", "state=Ready"),
                    "a terminal spawn was omitted from the log");
                Assert(fixture.Logged("readback", "kind=Ped", "status=Ok",
                        "handle=(0x80378E08930AD740,0x000200016B1E96DE)", "health=180", "position=(61,62,63)",
                        "model=0xFEDCBA9876543210")
                    && fixture.Logged("readback", "kind=Vehicle", "status=Ok", "handle=702", "health=450", "position=(71,72,73)",
                        "model=0xABCDEF0123456789"), "logs did not contain the observed snapshot values");

                Assert(fixture.Press() == ManagedStatus.Completed, "confirmed second-press deletions did not complete the demo");
                fixture.Step(true);
                fixture.Unload();
                Assert(fixture.Live.DeleteCalls.Count == 2 && fixture.Live.DeleteCalls[0] == 201UL
                    && fixture.Live.DeleteCalls[1] == 202UL && fixture.Synthetic.DeleteCalls.Count == 0,
                    "second press did not delete the two issued entities exactly once");
                Assert(fixture.Logged("delete", "kind=Ped", "status=Ok", "confirmed=True")
                    && fixture.Logged("delete", "kind=Vehicle", "status=Ok", "confirmed=True"),
                    "deletion receipts were not logged");
            }
        }

        private static void SendFromChild(string name)
        {
            var start = new System.Diagnostics.ProcessStartInfo(
                typeof(TrainerDemoLiveWorldTests).Assembly.Location, "--signal " + name)
            {
                UseShellExecute = false,
                CreateNoWindow = true
            };
            using (var child = System.Diagnostics.Process.Start(start))
            {
                if (!child.WaitForExit(5000))
                {
                    child.Kill();
                    throw new TimeoutException("Signal sender timed out");
                }
                Assert(child.ExitCode == 0, "signal sender failed");
            }
        }

        private static void BackgroundSignals(bool vehicle)
        {
            const string mode = "SENTINEL_TRAINER_VEHICLE_ONLY";
            string oldMode = Environment.GetEnvironmentVariable(mode);
            const string variable = "SENTINEL_TRAINER_SIGNAL_ID";
            string previous = Environment.GetEnvironmentVariable(variable);
            string id = Guid.NewGuid().ToString("N");
            string prefix = @"Local\TrainerDemo-" + id;
            try
            {
                Environment.SetEnvironmentVariable(variable, id);
                Environment.SetEnvironmentVariable(mode, vehicle ? "1" : null);
                using (var spawn = new EventWaitHandle(false, EventResetMode.AutoReset, prefix + "-spawn"))
                using (var delete = new EventWaitHandle(false, EventResetMode.AutoReset, prefix + "-delete"))
                using (Fixture fixture = new Fixture())
                {
                    fixture.Io.Focused = false;
                    delete.Set();
                    fixture.Step(false);
                    Assert(fixture.Live.Spawns.Count == 0, "early delete triggered spawn");
                    SendFromChild(prefix + "-spawn");
                    fixture.Step(false);
                    Assert(fixture.Live.Spawns.Count == 1, "unfocused spawn was missed");
                    spawn.Set();
                    fixture.Step(false);
                    fixture.Step(false);
                    var kind = vehicle ? EntityKindV1.Vehicle : EntityKindV1.Ped;
                    Assert(fixture.Live.Spawns.Count == 1 && fixture.Live.Spawns[0].Kind == kind
                        && fixture.Live.Spawns[0].Model == (vehicle ? VehicleModel : PedModel)
                        && fixture.Logged("readback", "kind=" + kind, "status=Ok"), "expected only one " + kind);
                    fixture.AssertDeleteCalls();
                    SendFromChild(prefix + "-delete");
                    fixture.Step(false);
                    delete.Set();
                    fixture.Step(false);
                    fixture.AssertDeleteCalls(vehicle ? 202UL : 201UL);
                }
            }
            finally
            {
                Environment.SetEnvironmentVariable(variable, previous);
                Environment.SetEnvironmentVariable(mode, oldMode);
            }
        }

        private static void VehicleRequiresAPlayerAtSubmission()
        {
            using (Fixture fixture = new Fixture())
            {
                fixture.Press();
                fixture.Live.HasPlayer = false;
                fixture.Step(true);
                Assert(fixture.Live.Spawns.Count == 1 && fixture.Logged("player_unavailable",
                    "kind=Vehicle", "status=NotFound"), "the vehicle used a stale player observation");
                fixture.Press();
                Assert(fixture.Live.DeleteCalls.Count == 1 && fixture.Live.DeleteCalls[0] == 201UL,
                    "player loss prevented deletion of the issued ped");
            }
        }

        private static void UnavailablePlayerAndWorldAreSafe()
        {
            using (Fixture fixture = new Fixture())
            {
                fixture.Io.InputAvailable = false;
                fixture.Press();
                Assert(fixture.Logged("trigger_unavailable", "status=Unsupported"), "missing input was silent");
                fixture.Io.InputAvailable = true;
                fixture.Io.ConsoleStatus = NativeCallStatus.NotReady;
                fixture.Press();
                Assert(fixture.Live.PlayerCalls == 0, "unknown console state allowed world work");
                fixture.Io.ConsoleStatus = NativeCallStatus.Ok;
                fixture.Synthetic.Live = null;
                fixture.Press();
                Assert(fixture.Logged("player_unavailable", "status=Unsupported"), "missing live world was silent");
                fixture.Synthetic.Live = fixture.Live;
                fixture.Live.PlayerStatus = NativeCallStatus.NotReady;
                fixture.Press();
                Assert(fixture.Logged("player_unavailable", "status=NotReady"), "pending player was silent");
                fixture.Live.PlayerStatus = NativeCallStatus.Ok;
                fixture.Live.HasPlayer = false;
                fixture.Press();
                Assert(fixture.Logged("player_unavailable", "status=NotFound"), "an empty player query was silent");
                Assert(fixture.Live.Spawns.Count == 0 && fixture.Synthetic.Spawns.Count == 0,
                    "an unavailable player or world caused a spawn");
                Assert(!fixture.Logged("player", "status=Ok"), "an unavailable observation published a player pose");
                fixture.Live.HasPlayer = true;
                fixture.Press();
                Assert(fixture.Live.Spawns.Count == 1, "an earlier player refusal prevented a fresh attempt");
            }
        }

        private static void EarlySecondTriggerDeletesOnlyIssuedEntities()
        {
            using (Fixture fixture = new Fixture())
            {
                fixture.Live.Pending = true;
                fixture.Press();
                fixture.Press();
                Assert(fixture.Live.Spawns.Count == 1 && fixture.Live.DeleteCalls.Count == 0,
                    "pending creation triggered an early delete or another spawn");
                fixture.Live.Pending = false;
                fixture.Step(true);
                Assert(fixture.Live.Spawns.Count == 1 && fixture.Live.DeleteCalls.Count == 1
                    && fixture.Live.DeleteCalls[0] == 201UL && fixture.Live.CancelCalls == 0,
                    "second press did not wait for the pending result before deleting it");
            }
        }

        private static void PendingDeletesPollOriginalIssuances()
        {
            using (Fixture fixture = new Fixture())
            {
                fixture.Press();
                fixture.Step(true);
                fixture.Step(true);
                fixture.Live.PedDeleteStatus = NativeCallStatus.NotReady;
                fixture.Live.VehicleDeleteStatus = NativeCallStatus.NotReady;

                Assert(fixture.Press() == ManagedStatus.Ok, "trainer completed while deletion was pending");
                fixture.AssertDeleteCalls(201, 202);
                Assert(fixture.Logged("delete_pending", "kind=Ped", "status=NotReady")
                    && fixture.Logged("delete_pending", "kind=Vehicle", "status=NotReady")
                    && !fixture.Logged("delete", "confirmed=True"), "pending deletion was reported as complete");

                fixture.Io.Focused = false;
                fixture.Live.VehicleDeleteStatus = NativeCallStatus.Ok;
                Assert(fixture.Step(false) == ManagedStatus.Ok, "vehicle completion ended ped polling");
                fixture.AssertDeleteCalls(201, 202, 201, 202);
                Assert(fixture.Logged("delete", "kind=Vehicle", "status=Ok", "confirmed=True")
                    && !fixture.Logged("delete", "kind=Ped"), "final results were logged before the matching receipt");

                fixture.Live.PedDeleteStatus = NativeCallStatus.Ok;
                Assert(fixture.Step(false) == ManagedStatus.Completed, "both confirmed deletions did not complete the demo");
                fixture.Step(true);
                fixture.AssertDeleteCalls(201, 202, 201, 202, 201);
                Assert(fixture.LogCount("delete", "kind=Ped", "status=Ok", "confirmed=True") == 1
                    && fixture.LogCount("delete", "kind=Vehicle", "status=Ok", "confirmed=True") == 1,
                    "confirmed deletion logs were missing or duplicated");
                Assert(fixture.LogCount("delete_pending", "kind=Ped") == 1,
                    "pending deletion emitted another log on each poll");
            }
        }

        private static void TerminalDeleteFailureStopsPollingThatEntity()
        {
            using (Fixture fixture = new Fixture())
            {
                fixture.Press();
                fixture.Step(true);
                fixture.Step(true);
                fixture.Live.PedDeleteStatus = NativeCallStatus.NotReady;
                fixture.Live.VehicleDeleteStatus = NativeCallStatus.NotReady;
                fixture.Press();

                fixture.Live.PedDeleteStatus = NativeCallStatus.TimedOut;
                Assert(fixture.Step(true) == ManagedStatus.Ok, "ped timeout stopped pending vehicle deletion");
                Assert(fixture.Logged("delete", "kind=Ped", "status=TimedOut", "confirmed=False"),
                    "ped timeout was omitted or reported as confirmed");

                fixture.Live.VehicleDeleteStatus = NativeCallStatus.Ok;
                Assert(fixture.Step(true) == ManagedStatus.Completed, "terminal delete outcomes did not complete cleanup");
                fixture.Press();
                fixture.AssertDeleteCalls(201, 202, 201, 202, 202);
                fixture.Unload();
                Assert(fixture.Logged("unload", "ped_outstanding=True", "vehicle_outstanding=False"),
                    "unconfirmed deletion was lost from the host cleanup inventory");
            }
        }

        private static void UncertainFailuresDoNotRepeatEffects()
        {
            using (Fixture fixture = new Fixture())
            {
                fixture.Live.SpawnFailure = NativeCallStatus.TimedOut;
                fixture.Press();
                fixture.Step(true);
                fixture.Press();
                Assert(fixture.Logged("spawn_result", "status=TimedOut", "may_have_started=True")
                    && fixture.Live.Spawns.Count == 1 && fixture.Live.DeleteCalls.Count == 0,
                    "an uncertain spawn retried, spawned another entity, or manufactured a result");
            }
            using (Fixture fixture = new Fixture())
            {
                fixture.Live.ReadbackStatus = NativeCallStatus.NotReady;
                fixture.Live.PedDeleteStatus = NativeCallStatus.Fault;
                fixture.Press();
                fixture.Step(true);
                fixture.Step(true);
                Assert(fixture.Logged("readback", "kind=Ped", "status=NotReady"),
                    "failed readback did not log its status");
                fixture.Press();
                fixture.Press();
                fixture.Unload();
                Assert(fixture.Live.DeleteCalls.Count == 2
                    && fixture.Logged("delete", "kind=Ped", "status=Fault", "confirmed=False")
                    && fixture.Logged("delete", "kind=Vehicle", "status=Ok", "confirmed=True"),
                    "delete failure aborted the other cleanup, reported success, or was retried");
            }
        }

        private static void UnloadLeavesPendingWorkWithTheHost()
        {
            using (Fixture fixture = new Fixture())
            {
                fixture.Live.Pending = true;
                fixture.Press();
                fixture.Step(true);
                int polls = fixture.Live.PollCalls;
                fixture.Unload();
                fixture.Unload();
                Assert(fixture.Live.PollCalls == polls && fixture.Live.CancelCalls == 0
                    && fixture.Live.DeleteCalls.Count == 0, "unload entered the closed world lifecycle");
                Assert(fixture.Logged("unload", "pending_requests=True"), "unload did not report pending work");
            }
            using (Fixture fixture = new Fixture())
            {
                fixture.Live.PedDeleteStatus = NativeCallStatus.NotReady;
                fixture.Press();
                fixture.Step(true);
                fixture.Step(true);
                fixture.Press();
                fixture.Unload();
                fixture.AssertDeleteCalls(201, 202);
                Assert(fixture.Logged("unload", "ped_delete_pending=True", "vehicle_delete_pending=False"),
                    "unload did not report the pending deletion");
            }
        }

        private static void InvalidModelConfigurationDoesNotSubmit()
        {
            Environment.SetEnvironmentVariable(VehicleModelVariable, "0x0000");
            using (Fixture fixture = new Fixture())
            {
                fixture.Press();
                Assert(fixture.Logged("ready", "models=unconfigured") && fixture.Live.PlayerCalls == 0
                    && fixture.Live.Spawns.Count == 0, "invalid model configuration armed the trainer");
            }
        }

        private static void CatalogDefaultsWorkWithoutConsole()
        {
            Environment.SetEnvironmentVariable(PedModelVariable, null);
            Environment.SetEnvironmentVariable(VehicleModelVariable, null);
            foreach (bool includeConsole in new[] { false, true })
            {
                using (Fixture fixture = new Fixture(includeConsole))
                {
                    fixture.Io.ConsoleStatus = NativeCallStatus.Unsupported;
                    fixture.Press();
                    fixture.Step(true);
                    Assert(fixture.Live.Spawns.Count == 2
                        && fixture.Live.Spawns[0].Model == 0x903978ED51A7B94AUL
                        && fixture.Live.Spawns[1].Model == 0xF061C09618DF81F2UL,
                        "the VISE catalog defaults did not spawn through available input without a console");
                }
            }
        }

        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new InvalidOperationException(message);
        }

        private sealed class Fixture : IDisposable
        {
            internal readonly DemoIo Io = new DemoIo();
            internal readonly DemoWorld Synthetic;
            internal readonly DemoWorld Live;
            private readonly IManagedProgramV1 _plugin = new TrainerDemoPlugin();
            private ulong _tick;

            internal Fixture(bool includeConsole = true)
            {
                Synthetic = new DemoWorld(Io.Log);
                Live = new DemoWorld(Io.Log);
                Synthetic.Live = Live;
                ChildWorldServiceProxy world = new ChildWorldServiceProxy(new ChildLoader(), Synthetic);
                _plugin.OnLoad(new PluginContextV1(Io, Io, world, null, includeConsole ? Io : null));
            }

            internal int Step(bool down)
            {
                Io.KeyDown = down;
                StepResultV1 result = _plugin.OnTick(new TickV1(++_tick, 0.016, 0));
                Assert(result.TickCount == _tick && (result.Status == ManagedStatus.Ok
                    || result.Status == ManagedStatus.Completed), "trainer faulted or returned an invalid tick count");
                return result.Status;
            }

            internal int Press()
            {
                Step(false);
                return Step(true);
            }

            internal void AssertDeleteCalls(params ulong[] issuances)
            {
                Assert(Live.DeleteCalls.Count == issuances.Length, "unexpected number of delete calls");
                for (int i = 0; i < issuances.Length; i++)
                    Assert(Live.DeleteCalls[i] == issuances[i], "delete poll changed the original issuance");
            }

            internal bool Logged(string action, params string[] fragments)
            {
                return LogCount(action, fragments) > 0;
            }

            internal int LogCount(string action, params string[] fragments)
            {
                int count = 0;
                foreach (string line in Io.Log)
                {
                    if (!line.StartsWith("trainer-demo " + action + " ", StringComparison.Ordinal)) continue;
                    if (Array.TrueForAll(fragments, fragment => line.Contains(fragment))) count++;
                }
                return count;
            }

            internal void Unload() { _plugin.OnUnload(); }
            public void Dispose() { Unload(); }
        }

        private sealed class DemoIo : MarshalByRefObject, INativeReadOnlyV1, IFacadeServiceProviderV1,
            ILogSinkV1, IConsoleServiceV1, IInputServiceV1
        {
            internal readonly List<string> Log = new List<string>();
            internal bool KeyDown;
            internal bool Focused = true;
            internal bool InputAvailable = true;
            internal bool ConsoleOpen;
            internal NativeCallStatus ConsoleStatus;

            public ulong Time { get { return 0; } }
            public ulong FrameCount { get { return 0; } }
            public double FrameTime { get { return 0; } }
            public void Write(string message) { Log.Add(message); }
            public object GetService(string name) { return InputAvailable && name == typeof(IInputServiceV1).FullName ? this : null; }
            public NativeCallStatus GetIsOpen(out bool open) { open = ConsoleOpen; return ConsoleStatus; }
            public NativeCallStatus Print(string message) { throw new InvalidOperationException("unexpected console write"); }
            public NativeCallStatus RequestOpen(bool open) { throw new InvalidOperationException("unexpected console mutation"); }
            public NativeCallStatus GetFocusState(out bool focused, out string reason)
            { focused = Focused; reason = null; return NativeCallStatus.Ok; }
            public NativeCallStatus IsKeyDown(int key, out bool down, out string reason)
            {
                Assert(key == 0x7A && Focused && !ConsoleOpen, "trigger used the wrong input key or bypassed admission");
                down = KeyDown;
                reason = null;
                return NativeCallStatus.Ok;
            }
            public NativeCallStatus GetControlValue(uint group, uint control, out float value, out string reason)
            { throw new InvalidOperationException("unexpected mapped control query"); }
            public NativeCallStatus IsControlPressed(uint group, uint control, out bool value, out string reason)
            { throw new InvalidOperationException("unexpected mapped control query"); }
            public NativeCallStatus IsControlJustPressed(uint group, uint control, out bool value, out string reason)
            { throw new InvalidOperationException("unexpected mapped control query"); }
            public NativeCallStatus IsControlJustReleased(uint group, uint control, out bool value, out string reason)
            { throw new InvalidOperationException("unexpected mapped control query"); }
            public NativeCallStatus IsControlDisabled(uint group, uint control, out bool value, out string reason)
            { throw new InvalidOperationException("unexpected mapped control query"); }
            public NativeCallStatus IsDisabledControlPressed(uint group, uint control, out bool value, out string reason)
            { throw new InvalidOperationException("unexpected mapped control query"); }
            public NativeCallStatus SetControlDisabled(uint group, uint control, bool value, out string reason)
            { throw new InvalidOperationException("unexpected mapped control mutation"); }
        }

        private sealed class DemoWorld : MarshalByRefObject, ILiveWorldProviderV1, IWorldServiceV1,
            IEntityWorldServiceV1, IEntityLifecycleServiceV1
        {
            internal DemoWorld Live { get; set; }
            internal NativeCallStatus PlayerStatus { get; set; }
            internal NativeCallStatus SpawnFailure { get; set; }
            internal NativeCallStatus ReadbackStatus { get; set; }
            internal NativeCallStatus PedDeleteStatus { get; set; }
            internal NativeCallStatus VehicleDeleteStatus { get; set; }
            internal bool HasPlayer { get; set; }
            internal bool Pending { get; set; }
            internal WorldPositionV1 PlayerPosition { get; set; }
            internal float PlayerHeading { get; set; }
            internal int PlayerCalls { get; private set; }
            internal int PollCalls { get; private set; }
            internal int CancelCalls { get; private set; }
            internal readonly List<Submission> Spawns = new List<Submission>();
            internal readonly List<ulong> DeleteCalls = new List<ulong>();
            private readonly HashSet<ulong> _issued = new HashSet<ulong>();
            private readonly List<string> _log;

            internal DemoWorld(List<string> log)
            {
                _log = log;
                HasPlayer = true;
                PlayerPosition = new WorldPositionV1(10, 20, 30);
                PlayerHeading = 45f;
            }

            public NativeCallStatus GetLiveWorld(out IWorldServiceV1 service)
            { service = Live; return Live == null ? NativeCallStatus.Unsupported : NativeCallStatus.Ok; }

            public EntityQueryV1 GetPlayerEntities()
            {
                PlayerCalls++;
                return new EntityQueryV1(PlayerStatus, PlayerStatus == NativeCallStatus.Ok && HasPlayer
                    ? new[] { PlayerSnapshot() } : new EntitySnapshotV1[0]);
            }

            public EntityStateV1 GetEntityState(ulong generation, ulong issuance)
            {
                Assert(generation == 77, "facade changed the host-issued generation");
                if (issuance == 99) return new EntityStateV1 { Snapshot = PlayerSnapshot() };
                Assert(_issued.Contains(issuance), "readback used an unissued entity");
                if (ReadbackStatus != NativeCallStatus.Ok)
                    return new EntityStateV1 { Snapshot = new EntitySnapshotV1(generation, issuance, ReadbackStatus) };
                bool ped = issuance == 201;
                return new EntityStateV1
                {
                    Snapshot = new EntitySnapshotV1(generation, issuance, NativeCallStatus.Ok,
                        ped ? EntityKindV1.Ped : EntityKindV1.Vehicle, ped ? PedModel : VehicleModel,
                        ped ? new WorldPositionV1(61, 62, 63) : new WorldPositionV1(71, 72, 73), 45f),
                    Fields = EntityFieldsV1.Health | (ped ? EntityFieldsV1.NativeHandle : EntityFieldsV1.Handle),
                    Handle = ped ? 0 : 702,
                    NativeHandleLow = ped ? 0x80378E08930AD740UL : 0,
                    NativeHandleHigh = ped ? 0x000200016B1E96DEUL : 0,
                    Health = ped ? 180 : 450
                };
            }

            private EntitySnapshotV1 PlayerSnapshot()
            {
                return new EntitySnapshotV1(77, 99, NativeCallStatus.Ok, EntityKindV1.Ped,
                    0x1234567890ABCDEFUL, PlayerPosition, PlayerHeading);
            }

            public WorldRequestV1 SpawnPed(ulong model, WorldPositionV1 position, float heading, uint timeout)
            { return Submit(EntityKindV1.Ped, model, position, heading, timeout); }

            public WorldRequestV1 SpawnVehicle(ulong model, WorldPositionV1 position, float heading, uint timeout)
            { return Submit(EntityKindV1.Vehicle, model, position, heading, timeout); }

            private WorldRequestV1 Submit(EntityKindV1 kind, ulong model, WorldPositionV1 position, float heading, uint timeout)
            {
                Assert(timeout == 60000, "trainer did not pass the 60-second live spawn timeout");
                string previousLog = _log.Count == 0 ? null : _log[_log.Count - 1];
                Spawns.Add(new Submission(kind, model, position, heading, previousLog));
                return new WorldRequestV1((ulong)Spawns.Count, 77, RequestStateV1.Requested, NativeCallStatus.Ok, model, 0, 0);
            }

            public WorldRequestV1 Poll(ulong owner, ulong request)
            {
                Assert(owner == 77 && request > 0 && request <= (ulong)Spawns.Count, "poll used a foreign ticket");
                PollCalls++;
                Submission entry = Spawns[(int)request - 1];
                if (Pending) return new WorldRequestV1(request, owner, RequestStateV1.Pending, NativeCallStatus.Ok,
                    entry.Model, 0, 0, true);
                if (SpawnFailure != NativeCallStatus.Ok)
                    return new WorldRequestV1(request, owner, RequestStateV1.TimedOut, SpawnFailure, entry.Model, 0, 0, true);
                ulong issuance = entry.Kind == EntityKindV1.Ped ? 201UL : 202UL;
                Assert(_issued.Add(issuance), "a completed spawn was polled again");
                return new WorldRequestV1(request, owner, RequestStateV1.Ready, NativeCallStatus.Ok,
                    entry.Model, owner, issuance, true);
            }

            public NativeCallStatus DeleteEntity(ulong generation, ulong issuance, uint timeout)
            {
                Assert(generation == 77 && _issued.Contains(issuance) && timeout == 5000,
                    "delete used an uninvolved entity or unexpected timeout");
                DeleteCalls.Add(issuance);
                NativeCallStatus status = issuance == 201 ? PedDeleteStatus : VehicleDeleteStatus;
                if (status == NativeCallStatus.Ok) _issued.Remove(issuance);
                return status;
            }

            public WorldRequestV1 Cancel(ulong owner, ulong request)
            { CancelCalls++; throw new InvalidOperationException("unexpected cancellation"); }
            public WorldRequestV1 RequestModel(ulong model, uint timeout)
            { throw new InvalidOperationException("unexpected separate model request"); }
            public ModelReadinessV1 GetModelReadiness(ulong model)
            { throw new InvalidOperationException("unexpected model readiness query"); }
            public EntityQueryV1 GetEntities(EntityKindV1 kind)
            { throw new InvalidOperationException("unexpected ambient query"); }
            public NativeCallStatus MutateEntity(EntityMutationV1 mutation)
            { throw new InvalidOperationException("unexpected entity mutation"); }
        }

        private sealed class Submission
        {
            internal readonly EntityKindV1 Kind;
            internal readonly ulong Model;
            internal readonly WorldPositionV1 Position;
            internal readonly float Heading;
            internal readonly string LogBeforeSubmission;

            internal Submission(EntityKindV1 kind, ulong model, WorldPositionV1 position, float heading,
                string logBeforeSubmission)
            {
                Kind = kind;
                Model = model;
                Position = position;
                Heading = heading;
                LogBeforeSubmission = logBeforeSubmission;
            }
        }
    }
}
