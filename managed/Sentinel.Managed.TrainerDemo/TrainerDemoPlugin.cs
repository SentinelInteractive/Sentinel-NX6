using System;
using System.Diagnostics;
using System.Globalization;
using Rage.Native;
using Sentinel;
using Sentinel.Managed.Contract;

[assembly: SentinelPlugin("Sentinel.Managed.TrainerDemo", Version = "0.1.0")]
[assembly: Rage.Attributes.Plugin("Sentinel.Managed.TrainerDemo")]

namespace Sentinel.Managed.TrainerDemo
{
    /// <summary>
    /// Trainer demo over the Rage facade (WorldFixture contract shape:
    /// IManagedProgramV1, PluginContextV1 on load, LocalCompatibility
    /// binding per tick). One trigger spawns a ped (+2,0,0) and a
    /// vehicle (0,+2,0) around the current player; the next trigger
    /// deletes both. Models come only from observation: ped model =
    /// player ped's observed Model; vehicle model = readable player
    /// vehicle's observed Model, else the explicit
    /// SENTINEL_TRAINER_DEMO_VEHICLE_MODEL hex64 env value, else no
    /// spawn at all. AUTORUN=1 does both triggers automatically.
    /// Readback is complete only when position, health, model and
    /// the full title handle (TitleHandle words) all read
    /// successfully. Host Delete Ok alone verifies deletion;
    /// NotReady is the only delete outcome polled again.
    /// </summary>
    public sealed partial class TrainerDemoPlugin : IManagedProgramV1
    {
        public const string AutorunEnvVar = "SENTINEL_TRAINER_DEMO_AUTORUN";
        public const string VehicleModelEnvVar = "SENTINEL_TRAINER_DEMO_VEHICLE_MODEL";
        public const string TriggerVkEnvVar = "SENTINEL_TRAINER_DEMO_TRIGGER_VK";

        public const uint SpawnTimeoutMilliseconds = 60000u;
        public const long SpawnBudgetMilliseconds = 60000;
        public const int MaxSpawnPolls = 7200;
        public const int MaxDeleteAttempts = 300;
        public const long DeleteBudgetMilliseconds = 30000;
        public const long AutorunDeleteDelayMilliseconds = 1000;
        public const ulong PlayerWaitLogIntervalTicks = 120;

        private const int VkF1 = 0x70;
        private const int VkF9 = 0x78;
        private const int VkF24 = 0x87;

        private enum DemoState { Idle, Spawning, Spawned, Deleting, Terminal }

        private sealed class PlayerObs
        {
            public bool Available;
            public int StatusCode;
            public string StatusNameText = "Unsupported";
            public string Reason = "not_queried";
            public ModelKey PedModel;
            public WorldPosition Position;
            public float HeadingDegrees;
            public ulong Generation;
            public ulong Issuance;
        }

        private sealed class Side
        {
            public readonly string Kind;
            public Rage.Entity Entity;
            public bool ReceiptReady;
            public bool ReadbackComplete;
            public bool SpawnFailed;
            public bool CancelAttempted;
            public int Polls;
            public int ReadbackAttempts;
            public int DeleteAttempts;
            public int LastLoggedState = -1;
            public RequestState LastState;
            public NativeCallStatus LastStatus;
            public bool LastTerminal;
            public bool LastMay;
            public ulong Generation;
            public ulong Issuance;
            public string HandleLow = "unavailable";
            public string HandleHigh = "unavailable";
            public bool DeleteVerified;
            public bool DeleteFailed;
            public bool DeleteUncertain;
            public Func<RequestState> Poll;
            public Func<RequestState> Cancel;
            public Func<Rage.Entity> ReceiptOf;
            public Func<NativeCallStatus> StatusOf;
            public Func<bool> TerminalOf;
            public Func<bool> MayOf;

            public Side(string kind) { Kind = kind; }
        }

        private PluginContextV1 _contract;
        private Sentinel.PluginContext _pluginContext;
        private LiveDemo _liveDemo;
        private readonly Stopwatch _stopwatch = new Stopwatch();
        private readonly Func<long> _elapsed;
        private ulong _ticks;
        private DemoState _state = DemoState.Idle;
        private string _terminalReason;
        private bool _autorun;
        private int _triggerVk = VkF9;
        private string _triggerKeyName;
        private bool _keyWasDown;
        private bool _keyDead;
        private Side _ped = new Side("Ped");
        private Side _veh = new Side("Vehicle");
        private long _spawnStart;
        private long _autorunDeleteAt = -1;
        private long _deleteStart;
        private string _deleteTerminalReason;
        private bool _vehicleMissingLogged;
        private bool _noContextLogged;

        public TrainerDemoPlugin() : this(null) { }

        public TrainerDemoPlugin(Func<long> elapsedMilliseconds)
        {
            _elapsed = elapsedMilliseconds ?? (() => _stopwatch.ElapsedMilliseconds);
        }

        public void OnLoad(PluginContextV1 context)
        {
            _contract = context;
            _pluginContext = context == null ? null : new Sentinel.PluginContext(
                context.LogSink, context.NativeReadOnly, context.WorldService,
                context.NativeCallService, context.ConsoleService);
            if (UsesLiveDemo(context))
            {
                _liveDemo = new LiveDemo();
                using (Rage.LocalCompatibility.Enter(_pluginContext)) _liveDemo.Load();
                return;
            }

            if (!_stopwatch.IsRunning) _stopwatch.Start();
            _autorun = Environment.GetEnvironmentVariable(AutorunEnvVar) == "1";
            _triggerVk = ParseTriggerVk(Environment.GetEnvironmentVariable(TriggerVkEnvVar), _triggerVk);
            _triggerKeyName = FormatTriggerKey(_triggerVk);
            ulong envValue;
            string envText = DescribeVehicleEnv(out envValue);
            Log("trainer-demo ready contract={0} autorun={1} autorun_env={2} trigger_key={3} trigger_vk={4} trigger_vk_env={5} vehicle_model_env={6} vehicle_model_env_name={7} vehicle_model_env_value={8} spawn_timeout_ms={9} world_service_null={10} state=idle",
                context != null ? context.ContractVersion.ToString(CultureInfo.InvariantCulture) : "0",
                _autorun.ToString(), AutorunEnvVar, _triggerKeyName,
                _triggerVk.ToString(CultureInfo.InvariantCulture), TriggerVkEnvVar,
                envText, VehicleModelEnvVar,
                envValue == 0 ? "none" : FormatModel(envValue),
                SpawnTimeoutMilliseconds.ToString(CultureInfo.InvariantCulture),
                (context == null || context.WorldService == null).ToString());
        }

        public StepResultV1 OnTick(TickV1 tick)
        {
            _ticks++;
            if (_liveDemo != null)
            {
                using (Rage.LocalCompatibility.Enter(_pluginContext)) return _liveDemo.Tick(_ticks);
            }
            if (_state == DemoState.Terminal) return new StepResultV1(0, _ticks);
            if (_pluginContext == null)
            {
                if (!_noContextLogged)
                {
                    _noContextLogged = true;
                    Log("trainer-demo fault tick={0} status=-6 status_name=Unsupported reason=no_plugin_context action=none", tick.Index);
                }
                return new StepResultV1(0, _ticks);
            }
            try
            {
                using (Rage.LocalCompatibility.Enter(_pluginContext)) RunTick(tick);
            }
            catch (Exception ex)
            {
                Log("trainer-demo fault tick={0} status=-5 status_name=Fault error={1}", tick.Index, ex.GetType().Name);
                MarkTerminal("fault_" + ex.GetType().Name);
            }
            return new StepResultV1(0, _ticks);
        }

        public void OnUnload()
        {
            if (_liveDemo != null)
            {
                using (Rage.LocalCompatibility.Enter(_pluginContext)) _liveDemo.Unload();
                return;
            }
            Log("trainer-demo unload ticks={0} state={1} terminal={2} reason={3} ped_spawned={4} ped_readback_complete={5} ped_deleted_verified={6} vehicle_spawned={7} vehicle_readback_complete={8} vehicle_deleted_verified={9}",
                _ticks, StateName(_state), (_state == DemoState.Terminal).ToString(),
                _terminalReason ?? "not_terminal",
                _ped.ReceiptReady.ToString(), _ped.ReadbackComplete.ToString(), _ped.DeleteVerified.ToString(),
                _veh.ReceiptReady.ToString(), _veh.ReadbackComplete.ToString(), _veh.DeleteVerified.ToString());
        }

        // ------------------------------------------------------------ tick

        private void RunTick(TickV1 tick)
        {
            bool keyPressed = PollKeyEdge(tick);
            if (_state == DemoState.Idle)
            {
                if (keyPressed) { LogTrigger(tick, "key"); TryStartSpawn(tick); }
                else if (_autorun) TryStartSpawn(tick);
            }
            else if (_state == DemoState.Spawning) PollSpawns(tick);
            else if (_state == DemoState.Spawned)
            {
                if (keyPressed) { LogTrigger(tick, "key"); BeginDelete(tick, "key", "demo_complete"); }
                else if (_autorun && _autorunDeleteAt >= 0 && _elapsed() >= _autorunDeleteAt)
                {
                    LogTrigger(tick, "autorun");
                    BeginDelete(tick, "autorun", "demo_complete");
                }
            }
            else if (_state == DemoState.Deleting) PollDeletes(tick);
        }

        private bool PollKeyEdge(TickV1 tick)
        {
            if (_keyDead) return false;
            bool down;
            NativeCallStatus fail = NativeCallStatus.Ok;
            bool failed = false;
            try { down = Rage.Input.IsKeyDown(_triggerVk); }
            catch (NativeCallException ex) { down = false; fail = ex.Status; failed = true; }
            catch (Exception) { down = false; fail = NativeCallStatus.Fault; failed = true; }
            if (failed)
            {
                _keyDead = true;
                Log("trainer-demo key_unavailable tick={0} status={1} status_name={2} trigger_key={3} trigger_vk={4} action=key_polling_disabled autorun={5}",
                    tick.Index, (int)fail, StatusName(fail), _triggerKeyName, _triggerVk, _autorun.ToString());
                return false;
            }
            bool pressed = down && !_keyWasDown;
            _keyWasDown = down;
            return pressed;
        }

        private void LogTrigger(TickV1 tick, string source)
        {
            Log("trainer-demo trigger tick={0} source={1} trigger_key={2} trigger_vk={3} state={4}",
                tick.Index, source, _triggerKeyName, _triggerVk, StateName(_state));
        }

        // ------------------------------------------------------------ player/models

        private static void Fail(PlayerObs obs, NativeCallStatus status, string reason)
        {
            obs.StatusCode = (int)status;
            obs.StatusNameText = StatusName(status);
            obs.Reason = reason;
        }

        private PlayerObs ObservePlayer()
        {
            PlayerObs obs = new PlayerObs();
            Rage.Ped ped;
            try { ped = Rage.World.GetPlayerPed(); }
            catch (NativeCallException ex) { Fail(obs, ex.Status, "get_player_ped_" + StatusName(ex.Status)); return obs; }
            catch (Exception ex) { Fail(obs, NativeCallStatus.Fault, "exception_" + ex.GetType().Name); return obs; }
            if (ped == null)
            {
                obs.StatusCode = (int)NativeCallStatus.Ok;
                obs.StatusNameText = "Ok";
                obs.Reason = "no_player_ped";
                return obs;
            }
            // Heading/snapshot first: any failure refuses the start.
            // No default heading is ever substituted.
            EntitySnapshotV1 snap;
            try { snap = Rage.World.GetEntity(ped); }
            catch (NativeCallException ex) { Fail(obs, ex.Status, "snapshot_unavailable"); return obs; }
            catch (Exception ex) { Fail(obs, NativeCallStatus.Fault, "exception_" + ex.GetType().Name); return obs; }
            if (snap.Status != NativeCallStatus.Ok || snap.EntityGeneration == 0 || snap.EntityIssuance == 0)
            {
                Fail(obs, snap.Status, "snapshot_unavailable");
                return obs;
            }
            if (!Finite(snap.HeadingDegrees)) { Fail(obs, NativeCallStatus.BadState, "heading_nonfinite"); return obs; }
            try { obs.Position = ped.Position; }
            catch (NativeCallException ex) { Fail(obs, ex.Status, "position_unavailable"); return obs; }
            catch (Exception ex) { Fail(obs, NativeCallStatus.Fault, "exception_" + ex.GetType().Name); return obs; }
            if (!obs.Position.IsFinite) { Fail(obs, NativeCallStatus.BadState, "position_nonfinite"); return obs; }
            try { obs.PedModel = ped.Model; }
            catch (NativeCallException ex) { Fail(obs, ex.Status, "ped_model_unavailable"); return obs; }
            catch (Exception ex) { Fail(obs, NativeCallStatus.Fault, "exception_" + ex.GetType().Name); return obs; }
            if (!obs.PedModel.IsValid) { Fail(obs, NativeCallStatus.BadState, "ped_model_unavailable"); return obs; }
            obs.Available = true;
            obs.StatusCode = (int)NativeCallStatus.Ok;
            obs.StatusNameText = "Ok";
            obs.Reason = "none";
            obs.HeadingDegrees = snap.HeadingDegrees;
            obs.Generation = snap.EntityGeneration;
            obs.Issuance = snap.EntityIssuance;
            return obs;
        }

        private bool ResolveVehicleModel(out ModelKey model, out string source)
        {
            model = new ModelKey(0);
            source = "none";
            Rage.Vehicle vehicle = null;
            try { vehicle = Rage.World.GetPlayerVehicle(); }
            catch (Exception) { vehicle = null; }
            if (vehicle != null)
            {
                try
                {
                    ModelKey observed = vehicle.Model;
                    if (observed.IsValid) { model = observed; source = "player_vehicle_model"; return true; }
                }
                catch (Exception) { }
            }
            ulong envValue;
            if (TryParseVehicleEnv(out envValue)) { model = new ModelKey(envValue); source = "env_vehicle_model"; return true; }
            return false;
        }

        // ------------------------------------------------------------ spawn

        private void TryStartSpawn(TickV1 tick)
        {
            PlayerObs player = ObservePlayer();
            if (!player.Available)
            {
                if (_autorun)
                {
                    if (_ticks == 1 || _ticks % PlayerWaitLogIntervalTicks == 0)
                        Log("trainer-demo player_waiting tick={0} available=False status={1} status_name={2} reason={3} action=none",
                            tick.Index, player.StatusCode, player.StatusNameText, player.Reason);
                }
                else
                {
                    Log("trainer-demo player_unavailable tick={0} available=False status={1} status_name={2} reason={3} action=none",
                        tick.Index, player.StatusCode, player.StatusNameText, player.Reason);
                }
                return;
            }

            ModelKey vehicleModel;
            string vehicleSource;
            if (!ResolveVehicleModel(out vehicleModel, out vehicleSource))
            {
                if (!_autorun || !_vehicleMissingLogged)
                {
                    ulong ignored;
                    Log("trainer-demo vehicle_model tick={0} available=False source=none player_vehicle=absent_or_unreadable env={1} env_name={2} hint=set_{2}=0xXXXXXXXXXXXXXXXX_from_a_readable_player_vehicle_model action=none",
                        tick.Index, DescribeVehicleEnv(out ignored), VehicleModelEnvVar);
                    _vehicleMissingLogged = true;
                }
                return;
            }

            WorldPosition pedPos = new WorldPosition(player.Position.X + 2f, player.Position.Y, player.Position.Z);
            WorldPosition vehPos = new WorldPosition(player.Position.X, player.Position.Y + 2f, player.Position.Z);
            if (!pedPos.IsFinite || !vehPos.IsFinite)
            {
                Log("trainer-demo spawn_submit tick={0} skipped=nonfinite_placement status=-1 status_name=InvalidArgument action=none", tick.Index);
                return;
            }

            Log("trainer-demo player tick={0} available=True generation={1} issuance={2} position={3} heading={4} ped_model={5} ped_model_source=player_ped_model vehicle_model={6} vehicle_model_source={7}",
                tick.Index, player.Generation, player.Issuance,
                FormatVector(player.Position.X, player.Position.Y, player.Position.Z),
                FormatFloat(player.HeadingDegrees), FormatModel(player.PedModel.Value),
                FormatModel(vehicleModel.Value), vehicleSource);

            _spawnStart = _elapsed();
            _vehicleMissingLogged = false;
            _state = DemoState.Spawning;
            _ped = new Side("Ped");
            _veh = new Side("Vehicle");
            Submit<Rage.Ped>(tick, _ped, player.PedModel, "player_ped_model", pedPos, 2f, 0f, 0f, player.HeadingDegrees,
                delegate { return Rage.World.SpawnPed(player.PedModel, pedPos, player.HeadingDegrees, SpawnTimeoutMilliseconds); });
            Submit<Rage.Vehicle>(tick, _veh, vehicleModel, vehicleSource, vehPos, 0f, 2f, 0f, player.HeadingDegrees,
                delegate { return Rage.World.SpawnVehicle(vehicleModel, vehPos, player.HeadingDegrees, SpawnTimeoutMilliseconds); });
        }

        private void Submit<T>(TickV1 tick, Side side, ModelKey model, string source,
            WorldPosition pos, float ox, float oy, float oz, float heading,
            Func<Rage.EntitySpawnRequest<T>> submit) where T : Rage.Entity
        {
            Log("trainer-demo spawn_submit tick={0} kind={1} model={2} model_source={3} position={4} offset={5} heading={6} timeout_ms={7}",
                tick.Index, side.Kind, FormatModel(model.Value), source,
                FormatVector(pos.X, pos.Y, pos.Z), FormatVector(ox, oy, oz),
                FormatFloat(heading), SpawnTimeoutMilliseconds);
            try { Store(side, submit()); }
            catch (NativeCallException ex) { MarkSubmitFault(side, ex.Status, ex.MayHaveStarted); }
            catch (Exception) { MarkSubmitFault(side, NativeCallStatus.Fault, false); }
            Log("trainer-demo spawn_submitted tick={0} kind={1} state={2} status={3} status_name={4} may_have_started={5} model={6} position={7}",
                tick.Index, side.Kind, side.LastState.ToString(), (int)side.LastStatus,
                StatusName(side.LastStatus), side.LastMay.ToString(),
                FormatModel(model.Value), FormatVector(pos.X, pos.Y, pos.Z));
        }

        private static void Store<T>(Side side, Rage.EntitySpawnRequest<T> req) where T : Rage.Entity
        {
            side.Poll = req.Poll;
            side.Cancel = req.Cancel;
            side.StatusOf = delegate { return req.Status; };
            side.TerminalOf = delegate { return req.IsTerminal; };
            side.MayOf = delegate { return req.MayHaveStarted; };
            side.ReceiptOf = delegate
            {
                T entity;
                return req.TryGetEntity(out entity) ? (Rage.Entity)entity : null;
            };
            Capture(side, req);
        }

        private static void Capture<T>(Side side, Rage.EntitySpawnRequest<T> req) where T : Rage.Entity
        {
            side.LastState = req.State;
            side.LastStatus = req.Status;
            side.LastTerminal = req.IsTerminal;
            side.LastMay = req.MayHaveStarted;
        }

        private static void MarkSubmitFault(Side side, NativeCallStatus status, bool may)
        {
            side.SpawnFailed = true;
            side.LastState = RequestState.Failed;
            side.LastStatus = status;
            side.LastTerminal = true;
            side.LastMay = may;
        }

        private void LogPoll(TickV1 tick, Side side)
        {
            Log("trainer-demo spawn_poll tick={0} kind={1} poll={2} state={3} status={4} status_name={5} may_have_started={6}",
                tick.Index, side.Kind, side.Polls, side.LastState.ToString(),
                (int)side.LastStatus, StatusName(side.LastStatus), side.LastMay.ToString());
        }

        private void PollSide(TickV1 tick, Side side)
        {
            if (side.ReadbackComplete || side.SpawnFailed) return;
            if (!side.ReceiptReady)
            {
                if (side.Poll == null) { side.SpawnFailed = true; return; }
                if (side.LastTerminal && side.LastState != RequestState.Ready) { side.SpawnFailed = true; return; }
                side.Polls++;
                RequestState state;
                if (side.LastTerminal)
                {
                    state = side.LastState;
                }
                else
                {
                    try
                    {
                        state = side.Poll();
                        side.LastState = state;
                        side.LastStatus = side.StatusOf();
                        side.LastTerminal = side.TerminalOf();
                        side.LastMay = side.MayOf();
                    }
                    catch (NativeCallException ex)
                    {
                        side.SpawnFailed = true;
                        side.LastState = RequestState.Failed;
                        side.LastStatus = ex.Status;
                        side.LastTerminal = true;
                        side.LastMay = ex.MayHaveStarted;
                        side.LastLoggedState = (int)side.LastState;
                        LogPoll(tick, side);
                        return;
                    }
                    catch (Exception)
                    {
                        side.SpawnFailed = true;
                        side.LastState = RequestState.Failed;
                        side.LastStatus = NativeCallStatus.Fault;
                        side.LastTerminal = true;
                        side.LastMay = false;
                        side.LastLoggedState = (int)side.LastState;
                        LogPoll(tick, side);
                        return;
                    }
                }
                if ((int)state != side.LastLoggedState)
                {
                    side.LastLoggedState = (int)state;
                    LogPoll(tick, side);
                }
                if (state == RequestState.Ready)
                {
                    Rage.Entity entity = null;
                    try { entity = side.ReceiptOf(); }
                    catch (NativeCallException ex) { side.LastStatus = ex.Status; side.LastMay = ex.MayHaveStarted; }
                    catch (Exception) { side.LastStatus = NativeCallStatus.Fault; }
                    if (entity == null)
                    {
                        side.SpawnFailed = true;
                        side.LastState = RequestState.Failed;
                        side.LastTerminal = true;
                        if (side.LastStatus == NativeCallStatus.Ok) side.LastStatus = NativeCallStatus.BadState;
                        Log("trainer-demo readback tick={0} kind={1} complete=False failed=True status={2} status_name={3} reason=no_entity_receipt",
                            tick.Index, side.Kind, (int)side.LastStatus, StatusName(side.LastStatus));
                        return;
                    }
                    side.Entity = entity;
                    side.ReceiptReady = true;
                }
                else if (side.LastTerminal) { side.SpawnFailed = true; return; }
                else return;
            }
            AttemptReadback(tick, side);
        }

        private void AttemptReadback(TickV1 tick, Side side)
        {
            side.ReadbackAttempts++;
            EntitySnapshotV1 snap = new EntitySnapshotV1();
            bool snapOk = false;
            try
            {
                snap = Rage.World.GetEntity(side.Entity);
                snapOk = snap.Status == NativeCallStatus.Ok;
                if (snapOk) { side.Generation = snap.EntityGeneration; side.Issuance = snap.EntityIssuance; }
            }
            catch (Exception) { snapOk = false; }

            string positionText = "unavailable";
            string healthText = "unavailable";
            string modelText = "unavailable";
            string handleLo = "unavailable";
            string handleHi = "unavailable";
            bool posOk = false, healthOk = false, modelOk = false, handleOk = false;
            try
            {
                WorldPosition p = side.Entity.Position;
                if (p.IsFinite) { posOk = true; positionText = FormatVector(p.X, p.Y, p.Z); }
            }
            catch (Exception) { }
            try { healthText = side.Entity.Health.ToString(CultureInfo.InvariantCulture); healthOk = true; }
            catch (Exception) { }
            try
            {
                ModelKey m = side.Entity.Model;
                if (m.IsValid) { modelOk = true; modelText = FormatModel(m.Value); }
            }
            catch (Exception) { }
            try
            {
                Rage.EntityHandle h = side.Entity.TitleHandle;
                if (h.IsValid) { handleOk = true; handleLo = FormatModel(h.Low); handleHi = FormatModel(h.High); }
            }
            catch (Exception) { }

            bool complete = posOk && healthOk && modelOk && handleOk;
            if (handleOk)
            {
                side.HandleLow = handleLo;
                side.HandleHigh = handleHi;
            }
            string missing = "none";
            if (!complete)
            {
                missing = "";
                if (!posOk) missing += (missing.Length == 0 ? "" : ",") + "position";
                if (!healthOk) missing += (missing.Length == 0 ? "" : ",") + "health";
                if (!modelOk) missing += (missing.Length == 0 ? "" : ",") + "model";
                if (!handleOk) missing += (missing.Length == 0 ? "" : ",") + "full_handle";
            }
            if (complete) side.ReadbackComplete = true;
            if (complete || side.ReadbackAttempts == 1 || side.ReadbackAttempts % 60 == 0)
            {
                Log("trainer-demo readback tick={0} kind={1} attempt={2} complete={3} missing={4} generation={5} issuance={6} handle_lo={7} handle_hi={8} position={9} health={10} model={11} heading={12}",
                    tick.Index, side.Kind, side.ReadbackAttempts, complete.ToString(), missing,
                    side.Generation, side.Issuance, handleLo, handleHi,
                    positionText, healthText, modelText,
                    snapOk ? FormatFloat(snap.HeadingDegrees) : "unavailable");
            }
        }

        private void PollSpawns(TickV1 tick)
        {
            PollSide(tick, _ped);
            PollSide(tick, _veh);
            bool pedSettled = _ped.ReadbackComplete || _ped.SpawnFailed;
            bool vehSettled = _veh.ReadbackComplete || _veh.SpawnFailed;
            long elapsed = _elapsed() - _spawnStart;
            bool expired = elapsed > SpawnBudgetMilliseconds
                || _ped.Polls > MaxSpawnPolls || _veh.Polls > MaxSpawnPolls
                || _ped.ReadbackAttempts > MaxSpawnPolls || _veh.ReadbackAttempts > MaxSpawnPolls;

            if (!pedSettled || !vehSettled)
            {
                if (!expired) return;
                CancelOutstanding(tick, _ped);
                CancelOutstanding(tick, _veh);
                Log("trainer-demo spawn_poll_budget tick={0} elapsed_ms={1} ped_polls={2} vehicle_polls={3} ped_readback_complete={4} vehicle_readback_complete={5}",
                    tick.Index, elapsed, _ped.Polls, _veh.Polls,
                    _ped.ReadbackComplete.ToString(), _veh.ReadbackComplete.ToString());
                if (_ped.ReceiptReady || _veh.ReceiptReady)
                {
                    bool incomplete = (_ped.ReceiptReady && !_ped.ReadbackComplete)
                        || (_veh.ReceiptReady && !_veh.ReadbackComplete);
                    BeginDelete(tick, "spawn_budget_expired",
                        incomplete ? "readback_incomplete_cleanup_complete" : "spawn_budget_expired_cleanup");
                }
                else MarkTerminal("spawn_budget_expired");
                return;
            }

            if (_ped.ReadbackComplete && _veh.ReadbackComplete)
            {
                _state = DemoState.Spawned;
                _autorunDeleteAt = _autorun ? _elapsed() + AutorunDeleteDelayMilliseconds : -1;
                Log("trainer-demo spawned_ready tick={0} ped_ready={1} vehicle_ready={2} ped_polls={3} vehicle_polls={4} autorun_delete_at_ms={5} next=delete_trigger",
                    tick.Index, _ped.ReceiptReady.ToString(), _veh.ReceiptReady.ToString(),
                    _ped.Polls, _veh.Polls, _autorunDeleteAt);
                return;
            }

            Side failed = _ped.SpawnFailed ? _ped : _veh;
            Log("trainer-demo spawn_failed tick={0} kind={1} state={2} status={3} status_name={4} may_have_started={5} ped_ready={6} vehicle_ready={7}",
                tick.Index, failed.Kind, failed.LastState.ToString(), (int)failed.LastStatus,
                StatusName(failed.LastStatus), failed.LastMay.ToString(),
                _ped.ReceiptReady.ToString(), _veh.ReceiptReady.ToString());
            if (_ped.ReceiptReady || _veh.ReceiptReady)
                BeginDelete(tick, "spawn_failed_cleanup", "spawn_failed_cleanup_complete");
            else
                MarkTerminal("spawn_failed_" + failed.Kind.ToLowerInvariant() + "_" + failed.LastState);
        }

        private void CancelOutstanding(TickV1 tick, Side side)
        {
            // Deadline only, once per outstanding request. Host
            // cleanup responsibility is retained host-side after a
            // cancel; the returned snapshot is logged as read.
            if (side.CancelAttempted || side.Cancel == null || side.ReceiptReady || side.LastTerminal) return;
            side.CancelAttempted = true;
            RequestState state;
            NativeCallStatus status = side.LastStatus;
            bool may = side.LastMay;
            try { state = side.Cancel(); }
            catch (NativeCallException ex) { state = RequestState.Failed; status = ex.Status; may = ex.MayHaveStarted; }
            catch (Exception) { state = RequestState.Failed; status = NativeCallStatus.Fault; may = false; }
            if (side.StatusOf != null)
            {
                try { status = side.StatusOf(); may = side.MayOf(); }
                catch (Exception) { }
            }
            side.LastState = state;
            side.LastStatus = status;
            side.LastMay = may;
            side.LastTerminal = state == RequestState.Ready || state == RequestState.Failed
                || state == RequestState.TimedOut || state == RequestState.Cancelled;
            if (state != RequestState.Ready) side.SpawnFailed = true;
            Log("trainer-demo spawn_cancel tick={0} kind={1} attempt=1 state={2} status={3} status_name={4} may_have_started={5} host_retains_cleanup=True",
                tick.Index, side.Kind, state.ToString(), (int)status, StatusName(status), may.ToString());
        }

        // ------------------------------------------------------------ delete

        private void BeginDelete(TickV1 tick, string source, string terminalReason)
        {
            _state = DemoState.Deleting;
            _deleteStart = _elapsed();
            _deleteTerminalReason = terminalReason;
            Log("trainer-demo delete_trigger tick={0} source={1} ped_spawned={2} vehicle_spawned={3}",
                tick.Index, source, _ped.ReceiptReady.ToString(), _veh.ReceiptReady.ToString());
        }

        private static bool DeleteSettled(Side side)
        {
            return !side.ReceiptReady || side.DeleteVerified || side.DeleteFailed || side.DeleteUncertain;
        }

        private void PollDeletes(TickV1 tick)
        {
            PollDeleteSide(tick, _ped);
            PollDeleteSide(tick, _veh);
            if (DeleteSettled(_ped) && DeleteSettled(_veh))
            {
                string reason = (_ped.DeleteUncertain || _veh.DeleteUncertain) ? "delete_unverified"
                    : (_ped.DeleteFailed || _veh.DeleteFailed) ? "delete_failed"
                    : _deleteTerminalReason;
                MarkTerminal(reason);
                return;
            }
            long elapsed = _elapsed() - _deleteStart;
            bool expired = elapsed > DeleteBudgetMilliseconds || _ped.DeleteAttempts > MaxDeleteAttempts
                || _veh.DeleteAttempts > MaxDeleteAttempts;
            if (expired)
            {
                Log("trainer-demo delete_budget tick={0} elapsed_ms={1} ped_attempts={2} vehicle_attempts={3} ped_verified={4} vehicle_verified={5}",
                    tick.Index, elapsed, _ped.DeleteAttempts, _veh.DeleteAttempts,
                    _ped.DeleteVerified.ToString(), _veh.DeleteVerified.ToString());
                MarkTerminal("delete_unverified");
            }
        }

        private void PollDeleteSide(TickV1 tick, Side side)
        {
            if (!side.ReceiptReady || side.DeleteVerified || side.DeleteFailed || side.DeleteUncertain) return;
            if (side.Entity == null)
            {
                side.DeleteFailed = true;
                Log("trainer-demo delete_result tick={0} kind={1} attempt={2} status=-7 status_name=BadState verified=False outcome=failed handle_lo={3} handle_hi={4} reason=missing_entity",
                    tick.Index, side.Kind, side.DeleteAttempts, side.HandleLow, side.HandleHigh);
                return;
            }
            side.DeleteAttempts++;
            Log("trainer-demo delete_request tick={0} kind={1} attempt={2} generation={3} issuance={4} timeout_ms={5} handle_lo={6} handle_hi={7}",
                tick.Index, side.Kind, side.DeleteAttempts, side.Generation, side.Issuance,
                Rage.World.DefaultTimeoutMilliseconds, side.HandleLow, side.HandleHigh);
            NativeCallStatus status;
            try { status = Rage.World.Delete(side.Entity); }
            catch (NativeCallException ex) { status = ex.Status; }
            catch (Exception) { status = NativeCallStatus.Fault; }

            // Host Ok alone verifies: the host confirmed deletion of
            // the entity behind the original title handle. No
            // confirming snapshot is treated as proof. Only
            // NotReady polls again; TimedOut/Fault are uncertain
            // effects and stay final-unverified (never retried).
            // StaleRequest without a prior Ok on this side is final
            // unverified too: it earns no verified claim.
            string outcome;
            if (status == NativeCallStatus.Ok) { side.DeleteVerified = true; outcome = "verified"; }
            else if (status == NativeCallStatus.NotReady) { outcome = "pending"; }
            else if (status == NativeCallStatus.TimedOut || status == NativeCallStatus.Fault
                || status == NativeCallStatus.StaleRequest)
            {
                side.DeleteUncertain = true;
                outcome = "final_unverified";
            }
            else { side.DeleteFailed = true; outcome = "failed"; }
            Log("trainer-demo delete_result tick={0} kind={1} attempt={2} status={3} status_name={4} verified={5} outcome={6} handle_lo={7} handle_hi={8}",
                tick.Index, side.Kind, side.DeleteAttempts, (int)status,
                StatusName(status), side.DeleteVerified.ToString(), outcome, side.HandleLow, side.HandleHigh);
        }

        // ------------------------------------------------------------ helpers

        private void MarkTerminal(string reason)
        {
            if (_state == DemoState.Terminal) return;
            _state = DemoState.Terminal;
            _terminalReason = reason;
            Log("trainer-demo terminal tick={0} elapsed_ms={1} reason={2} ped_spawned={3} ped_readback_complete={4} ped_deleted_verified={5} vehicle_spawned={6} vehicle_readback_complete={7} vehicle_deleted_verified={8} ped_polls={9} vehicle_polls={10} ped_delete_attempts={11} vehicle_delete_attempts={12}",
                _ticks, _elapsed(), reason,
                _ped.ReceiptReady.ToString(), _ped.ReadbackComplete.ToString(), _ped.DeleteVerified.ToString(),
                _veh.ReceiptReady.ToString(), _veh.ReadbackComplete.ToString(), _veh.DeleteVerified.ToString(),
                _ped.Polls, _veh.Polls, _ped.DeleteAttempts, _veh.DeleteAttempts);
        }

        private static string StateName(DemoState state)
        {
            switch (state)
            {
                case DemoState.Idle: return "idle";
                case DemoState.Spawning: return "spawning";
                case DemoState.Spawned: return "spawned";
                case DemoState.Deleting: return "deleting";
                default: return "terminal";
            }
        }

        private static string StatusName(NativeCallStatus status)
        {
            switch (status)
            {
                case NativeCallStatus.Ok: return "Ok";
                case NativeCallStatus.InvalidArgument: return "InvalidArgument";
                case NativeCallStatus.NotFound: return "NotFound";
                case NativeCallStatus.Duplicate: return "Duplicate";
                case NativeCallStatus.Bounds: return "Bounds";
                case NativeCallStatus.Fault: return "Fault";
                case NativeCallStatus.Unsupported: return "Unsupported";
                case NativeCallStatus.BadState: return "BadState";
                case NativeCallStatus.TimedOut: return "TimedOut";
                case NativeCallStatus.Cancelled: return "Cancelled";
                case NativeCallStatus.WouldDeadlock: return "WouldDeadlock";
                case NativeCallStatus.WrongThread: return "WrongThread";
                case NativeCallStatus.BadSignature: return "BadSignature";
                case NativeCallStatus.BadVersion: return "BadVersion";
                case NativeCallStatus.BuildMismatch: return "BuildMismatch";
                case NativeCallStatus.StaleRequest: return "StaleRequest";
                case NativeCallStatus.NotReady: return "NotReady";
                case NativeCallStatus.LimitExceeded: return "LimitExceeded";
                case NativeCallStatus.SpawnBudgetExceeded: return "SpawnBudgetExceeded";
                case NativeCallStatus.StalledHit: return "StalledHit";
                default: return "Unknown(" + ((int)status).ToString(CultureInfo.InvariantCulture) + ")";
            }
        }

        private static bool Finite(float value)
        {
            return value >= -float.MaxValue && value <= float.MaxValue;
        }

        private static string FormatVector(float x, float y, float z)
        {
            return "(" + FormatFloat(x) + ", " + FormatFloat(y) + ", " + FormatFloat(z) + ")";
        }

        private static string FormatFloat(float value)
        {
            return value.ToString("R", CultureInfo.InvariantCulture);
        }

        private static string FormatModel(ulong value)
        {
            return "0x" + value.ToString("X16", CultureInfo.InvariantCulture);
        }

        private static bool TryParseVehicleEnv(out ulong value)
        {
            value = 0;
            string text = Environment.GetEnvironmentVariable(VehicleModelEnvVar);
            if (string.IsNullOrEmpty(text)) return false;
            text = text.Trim();
            if (text.StartsWith("0x", StringComparison.OrdinalIgnoreCase)) text = text.Substring(2);
            if (text.Length != 16) return false;
            ulong parsed;
            if (!ulong.TryParse(text, NumberStyles.HexNumber, CultureInfo.InvariantCulture, out parsed)) return false;
            if (parsed == 0) return false;
            value = parsed;
            return true;
        }

        private static string DescribeVehicleEnv(out ulong value)
        {
            if (TryParseVehicleEnv(out value)) return "valid";
            value = 0;
            string text = Environment.GetEnvironmentVariable(VehicleModelEnvVar);
            return string.IsNullOrEmpty(text) ? "absent" : "invalid";
        }

        private static int ParseTriggerVk(string text, int fallback)
        {
            if (string.IsNullOrEmpty(text)) return fallback;
            text = text.Trim();
            int value;
            bool parsed = text.StartsWith("0x", StringComparison.OrdinalIgnoreCase)
                ? int.TryParse(text.Substring(2), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out value)
                : int.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out value);
            return parsed && value >= InputServiceLimits.MinVirtualKey && value <= InputServiceLimits.MaxVirtualKey
                ? value : fallback;
        }

        private static string FormatTriggerKey(int virtualKey)
        {
            if (virtualKey >= VkF1 && virtualKey <= VkF24)
                return "F" + (virtualKey - VkF1 + 1).ToString(CultureInfo.InvariantCulture);
            if (virtualKey >= 'A' && virtualKey <= 'Z') return ((char)virtualKey).ToString();
            if (virtualKey >= '0' && virtualKey <= '9') return "D" + (char)virtualKey;
            return virtualKey.ToString(CultureInfo.InvariantCulture);
        }

        private void Log(string format, params object[] args)
        {
            TryLog(string.Format(CultureInfo.InvariantCulture, format, args));
        }

        private void TryLog(string message)
        {
            try
            {
                ILogSinkV1 log = _contract != null ? _contract.LogSink
                    : (_pluginContext != null ? _pluginContext.Log : null);
                if (log != null) log.Write(message);
            }
            catch (Exception) { }
        }
    }
}
