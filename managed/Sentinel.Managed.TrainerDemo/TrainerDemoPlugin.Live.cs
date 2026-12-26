using System;
using System.Globalization;
using System.Threading;
using Rage.Native;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.TrainerDemo
{
    public sealed partial class TrainerDemoPlugin
    {
        private static bool UsesLiveDemo(PluginContextV1 context)
        {
            if (context == null || Environment.GetEnvironmentVariable(AutorunEnvVar) != null
                || Environment.GetEnvironmentVariable(VehicleModelEnvVar) != null
                || Environment.GetEnvironmentVariable(TriggerVkEnvVar) != null)
            {
                return false;
            }
            if (Environment.GetEnvironmentVariable(LiveDemo.PedModelVariable) != null
                || Environment.GetEnvironmentVariable(LiveDemo.VehicleModelVariable) != null)
            {
                return true;
            }

            ILiveWorldProviderV1 provider = context.WorldService as ILiveWorldProviderV1;
            if (provider == null) return false;
            try
            {
                IWorldServiceV1 service;
                return provider.GetLiveWorld(out service) == NativeCallStatus.Ok && service != null;
            }
            catch (Exception) { return false; }
        }

        private sealed class LiveDemo
        {
            internal const string PedModelVariable = "SENTINEL_TRAINER_PED_MODEL";
            internal const string VehicleModelVariable = "SENTINEL_TRAINER_VEHICLE_MODEL";
            private const int TriggerVirtualKey = 0x7A;
            private const ulong DefaultPedModel = 0x903978ED51A7B94AUL;
            private const ulong DefaultVehicleModel = 0xF061C09618DF81F2UL;
            private const double SpawnOffsetMetres = 2.0;

            private ModelKey _pedModel;
            private ModelKey _vehicleModel;
            private bool _keyReleased;
            private NativeCallStatus? _triggerFailure;
            private bool _started;
            private bool _deleteRequested;
            private bool _finished;
            private Rage.EntitySpawnRequest<Rage.Ped> _pedRequest;
            private Rage.EntitySpawnRequest<Rage.Vehicle> _vehicleRequest;
            private Rage.Ped _ped;
            private Rage.Vehicle _vehicle;
            private NativeCallStatus? _pedDeleteStatus;
            private NativeCallStatus? _vehicleDeleteStatus;
            private EventWaitHandle _spawnSignal;
            private EventWaitHandle _deleteSignal;

            internal void Load()
            {
                _pedModel = ReadModel(PedModelVariable, DefaultPedModel);
                _vehicleModel = ReadModel(VehicleModelVariable, DefaultVehicleModel);
                _finished = !_pedModel.IsValid || !_vehicleModel.IsValid;
                string signalId = Environment.GetEnvironmentVariable("SENTINEL_TRAINER_SIGNAL_ID");
                if (!_finished && signalId != null)
                {
                    Guid id;
                    if (!Guid.TryParseExact(signalId, "N", out id) || id == Guid.Empty)
                    {
                        _finished = true;
                        Log("invalid signal id");
                        return;
                    }
                    string prefix = @"Local\TrainerDemo-" + id.ToString("N");
                    if (!EventWaitHandle.TryOpenExisting(prefix + "-spawn", out _spawnSignal)
                        || !EventWaitHandle.TryOpenExisting(prefix + "-delete", out _deleteSignal))
                    {
                        CloseSignals();
                        _finished = true;
                        Log("signal events unavailable");
                        return;
                    }
                }
                Log("ready trigger={0} world=Live models={1}", _spawnSignal == null ? "F11" : "signal",
                    _finished ? "unconfigured" : "configured");
            }

            internal StepResultV1 Tick(ulong ticks)
            {
                if (!_finished)
                {
                    bool trigger = !_deleteRequested && ReadTrigger();
                    if (trigger) Log("trigger {0} action={1} tick={2}", _spawnSignal == null ? "key=F11" : "source=signal", _started ? "delete" : "spawn", ticks);
                    if (!_started)
                    {
                        if (trigger) BeginSpawn();
                    }
                    else
                    {
                        _deleteRequested |= trigger;
                        AdvanceSpawns();
                        if (_deleteRequested && _pedRequest == null && _vehicleRequest == null)
                        {
                            AdvanceDelete(EntityKindV1.Ped, ref _ped, ref _pedDeleteStatus);
                            AdvanceDelete(EntityKindV1.Vehicle, ref _vehicle, ref _vehicleDeleteStatus);
                            _finished = _pedDeleteStatus != NativeCallStatus.NotReady
                                && _vehicleDeleteStatus != NativeCallStatus.NotReady;
                        }
                    }
                }
                return new StepResultV1(_finished ? ManagedStatus.Completed : ManagedStatus.Ok, ticks);
            }

            internal void Unload()
            {
                CloseSignals();
                Log("unload pending_requests={0} ped_outstanding={1} vehicle_outstanding={2} ped_delete_pending={3} vehicle_delete_pending={4}",
                    _pedRequest != null || _vehicleRequest != null, _ped != null, _vehicle != null,
                    _pedDeleteStatus == NativeCallStatus.NotReady, _vehicleDeleteStatus == NativeCallStatus.NotReady);
                _pedRequest = null;
                _vehicleRequest = null;
                _ped = null;
                _vehicle = null;
            }

            private void CloseSignals()
            {
                if (_spawnSignal != null) _spawnSignal.Dispose();
                if (_deleteSignal != null) _deleteSignal.Dispose();
                _spawnSignal = _deleteSignal = null;
            }

            private bool ReadTrigger()
            {
                if (_spawnSignal != null)
                {
                    bool delete = _deleteSignal.WaitOne(0);
                    bool spawn = _spawnSignal.WaitOne(0);
                    return _started ? delete : spawn;
                }
                try
                {
                    if (!Rage.Input.HasFocus || IsConsoleOpen())
                    {
                        _keyReleased = false;
                        return false;
                    }
                    bool down = Rage.Input.IsKeyDown(TriggerVirtualKey);
                    bool pressed = _keyReleased && down;
                    _keyReleased = !down;
                    _triggerFailure = null;
                    return pressed;
                }
                catch (NativeCallException error) { ReportTriggerFailure(error.Status); }
                catch (Exception) { ReportTriggerFailure(NativeCallStatus.Fault); }
                return false;
            }

            private static bool IsConsoleOpen()
            {
                try { return Rage.Console.IsOpen; }
                catch (NativeCallException error)
                {
                    if (error.Status != NativeCallStatus.Unsupported) throw;
                    return false;
                }
            }

            private void ReportTriggerFailure(NativeCallStatus status)
            {
                _keyReleased = false;
                if (_triggerFailure != status) Log("trigger_unavailable status={0}", status);
                _triggerFailure = status;
            }

            private void BeginSpawn()
            {
                EntitySnapshotV1 player;
                if (_spawnSignal != null && Environment.GetEnvironmentVariable("SENTINEL_TRAINER_VEHICLE_ONLY") == "1")
                {
                    if (!TryGetPlayerSnapshot(EntityKindV1.Vehicle, out player)) return;
                    _started = true;
                    SubmitVehicle(player);
                    return;
                }
                if (!TryGetPlayerSnapshot(EntityKindV1.Ped, out player)) return;
                _started = true;
                _pedRequest = Submit(EntityKindV1.Ped, _pedModel, player, -SpawnOffsetMetres,
                    (position, heading) => Rage.World.CreatePed(Rage.WorldMode.Live, _pedModel, position, heading,
                        Rage.World.MaximumTimeoutMilliseconds));
            }

            private static bool TryGetPlayerSnapshot(EntityKindV1 kind, out EntitySnapshotV1 snapshot)
            {
                snapshot = default(EntitySnapshotV1);
                NativeCallStatus status;
                try
                {
                    Rage.Ped player = Rage.World.GetPlayerPed(Rage.WorldMode.Live);
                    if (player == null)
                    {
                        status = NativeCallStatus.NotFound;
                    }
                    else
                    {
                        EntityStateV1 state = Rage.World.GetEntityState(player);
                        snapshot = state.Snapshot;
                        status = snapshot.Status;
                        if (status == NativeCallStatus.Ok && HasField(state, EntityFieldsV1.Exists) && !state.Exists)
                            status = NativeCallStatus.NotFound;
                    }
                }
                catch (NativeCallException error) { status = error.Status; }
                catch (Exception) { status = NativeCallStatus.Fault; }

                if (status == NativeCallStatus.Ok) return true;
                Log("player_unavailable kind={0} status={1}", kind, status);
                return false;
            }

            private void AdvanceSpawns()
            {
                if (_pedRequest != null)
                {
                    EntitySnapshotV1 player;
                    if (Observe(EntityKindV1.Ped, ref _pedRequest, ref _ped) && !_deleteRequested
                        && _spawnSignal == null && Environment.GetEnvironmentVariable("SENTINEL_TRAINER_PED_ONLY") != "1"
                        && TryGetPlayerSnapshot(EntityKindV1.Vehicle, out player))
                    {
                        SubmitVehicle(player);
                    }
                }
                else if (_vehicleRequest != null)
                {
                    Observe(EntityKindV1.Vehicle, ref _vehicleRequest, ref _vehicle);
                }
            }

            private void SubmitVehicle(EntitySnapshotV1 player)
            {
                _vehicleRequest = Submit(EntityKindV1.Vehicle, _vehicleModel, player, SpawnOffsetMetres,
                    (position, heading) => Rage.World.CreateVehicle(Rage.WorldMode.Live, _vehicleModel, position, heading,
                        Rage.World.MaximumTimeoutMilliseconds));
            }

            private static Rage.EntitySpawnRequest<TEntity> Submit<TEntity>(EntityKindV1 kind, ModelKey model,
                EntitySnapshotV1 player, double sideOffset,
                Func<WorldPosition, float, Rage.EntitySpawnRequest<TEntity>> create) where TEntity : Rage.Entity
            {
                // Right of the player is (cos(heading), sin(heading)) in the title's XY plane.
                double radians = (player.HeadingDegrees % 360.0) * (Math.PI / 180.0);
                WorldPositionV1 anchor = player.Position;
                WorldPosition position = new WorldPosition((float)(anchor.X + sideOffset * Math.Cos(radians)),
                    (float)(anchor.Y + sideOffset * Math.Sin(radians)), anchor.Z);
                double dx = (double)position.X - anchor.X;
                double dy = (double)position.Y - anchor.Y;
                double offset = Math.Sqrt(dx * dx + dy * dy);
                try
                {
                    Log("player position=({0:R},{1:R},{2:R}) heading_degrees={3:R} status=Ok",
                        anchor.X, anchor.Y, anchor.Z, player.HeadingDegrees);
                    Rage.EntitySpawnRequest<TEntity> request = create(position, player.HeadingDegrees);
                    Log("spawn kind={0} model=0x{1:X16} state={2} status={3} offset_m={4:F1} offset=({5:R},{6:R},0) position=({7:R},{8:R},{9:R})",
                        kind, model.Value, request.State, request.Status, offset, dx, dy, position.X, position.Y, position.Z);
                    return request;
                }
                catch (NativeCallException error) { LogSpawnFault(kind, error.Status, error.MayHaveStarted); }
                catch (Exception) { LogSpawnFault(kind, NativeCallStatus.Fault, true); }
                return null;
            }

            private static bool Observe<TEntity>(EntityKindV1 kind, ref Rage.EntitySpawnRequest<TEntity> request,
                ref TEntity entity) where TEntity : Rage.Entity
            {
                try
                {
                    if (!request.IsTerminal) request.Poll();
                    if (!request.IsTerminal) return false;

                    Log("spawn_result kind={0} state={1} status={2} may_have_started={3}", kind,
                        request.State, request.Status, request.MayHaveStarted);
                    request.TryGetEntity(out entity);
                }
                catch (NativeCallException error) { LogSpawnFault(kind, error.Status, true); }
                catch (Exception) { LogSpawnFault(kind, NativeCallStatus.Fault, true); }
                request = null;
                if (entity == null) return false;
                LogReadback(kind, entity);
                return true;
            }

            private static void LogSpawnFault(EntityKindV1 kind, NativeCallStatus status, bool mayHaveStarted)
            {
                Log("spawn_result kind={0} state=Failed status={1} may_have_started={2}", kind, status, mayHaveStarted);
            }

            private static void LogReadback(EntityKindV1 kind, Rage.Entity entity)
            {
                try
                {
                    EntityStateV1 state = Rage.World.GetEntityState(entity);
                    EntitySnapshotV1 snapshot = state.Snapshot;
                    if (snapshot.Status != NativeCallStatus.Ok)
                    {
                        Log("readback kind={0} status={1}", kind, snapshot.Status);
                        return;
                    }
                    Log("readback kind={0} status=Ok handle={1} health={2} position=({3:R},{4:R},{5:R}) model=0x{6:X16}",
                        kind, FormatHandle(state),
                        FormatField(state, EntityFieldsV1.Health, state.Health), snapshot.Position.X,
                        snapshot.Position.Y, snapshot.Position.Z, snapshot.ModelKey);
                }
                catch (NativeCallException error) { Log("readback kind={0} status={1}", kind, error.Status); }
                catch (Exception) { Log("readback kind={0} status={1}", kind, NativeCallStatus.Fault); }
            }

            private static void AdvanceDelete<TEntity>(EntityKindV1 kind, ref TEntity entity,
                ref NativeCallStatus? status) where TEntity : Rage.Entity
            {
                if (entity == null || (status.HasValue && status != NativeCallStatus.NotReady)) return;

                bool firstAttempt = !status.HasValue;
                NativeCallStatus result;
                try { result = Rage.World.Delete(entity); }
                catch (Exception) { result = NativeCallStatus.Fault; }
                status = result;
                if (result == NativeCallStatus.NotReady)
                {
                    if (firstAttempt) Log("delete_pending kind={0} status={1}", kind, result);
                    return;
                }

                bool confirmed = result == NativeCallStatus.Ok;
                if (confirmed) entity = null;
                Log("delete kind={0} status={1} confirmed={2}", kind, result, confirmed);
            }

            private static bool HasField(EntityStateV1 state, EntityFieldsV1 field)
            {
                return (state.Fields & field) != 0;
            }

            private static string FormatHandle(EntityStateV1 state)
            {
                if (HasField(state, EntityFieldsV1.NativeHandle))
                    return string.Format(CultureInfo.InvariantCulture, "(0x{0:X16},0x{1:X16})",
                        state.NativeHandleLow, state.NativeHandleHigh);
                return FormatField(state, EntityFieldsV1.Handle, state.Handle);
            }

            private static string FormatField(EntityStateV1 state, EntityFieldsV1 field, int value)
            {
                return HasField(state, field) ? value.ToString(CultureInfo.InvariantCulture) : "unavailable";
            }

            private static ModelKey ReadModel(string variable, ulong defaultModel)
            {
                string text = Environment.GetEnvironmentVariable(variable);
                if (text == null) return new ModelKey(defaultModel);
                if (text.StartsWith("0x", StringComparison.OrdinalIgnoreCase)) text = text.Substring(2);
                ulong value;
                return text.Length <= 16 && ulong.TryParse(text, NumberStyles.AllowHexSpecifier,
                    CultureInfo.InvariantCulture, out value) ? new ModelKey(value) : default(ModelKey);
            }

            private static void Log(string format, params object[] values)
            {
                try { Rage.Game.LogTrivial("trainer-demo " + string.Format(CultureInfo.InvariantCulture, format, values)); }
                catch (Exception) { }
            }
        }
    }
}
