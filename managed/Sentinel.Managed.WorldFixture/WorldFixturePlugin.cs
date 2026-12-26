using System;
using System.Diagnostics;
using System.Globalization;
using System.Threading;
using Rage.Native;
using Sentinel;
using Sentinel.Managed.Contract;

[assembly: SentinelPlugin("Sentinel.Managed.WorldFixture", Version = "0.1.0")]
[assembly: Rage.Attributes.Plugin("Sentinel.Managed.WorldFixture")]

namespace Sentinel.Managed.WorldFixture
{
    /// <summary>
    /// Synthetic world-companion integration fixture. Implements
    /// IManagedProgramV1 directly so OnLoad receives the contract
    /// PluginContextV1 and can cast context.WorldService to the optional
    /// companions (IEntityWorldServiceV1, IEntitySnapshotServiceV1,
    /// IEntityLifecycleServiceV1, IEntityColorsServiceV1). On the first
    /// tick it enumerates Ped/Vehicle/Object through both the companion
    /// and the Rage facade (minting allowed references first), logs a
    /// snapshot and typed reads per entity kind, applies the eight
    /// mutations (SetPosition, SetRotation, SetHealth, SetModel,
    /// SetEngineRunning, SetPhysicsActive via MutateEntity;
    /// SetColors via the colors companion; Delete via the lifecycle
    /// companion), logs foreign/stale probes, and re-enumerates.
    /// Every outcome is logged as an exact status integer; nothing is
    /// retried. Later ticks are no-ops. OnUnload logs only: world
    /// admission is already closing by then.
    ///
    /// Live mode (opt-in, exact env SENTINEL_WORLD_FIXTURE_LIVE=1): a
    /// bounded, read-mostly tick loop instead of the synthetic scenario.
    /// It enumerates Ped/Vehicle/Object through the entity-world
    /// companion (at most one attempt per second, 240s budget from
    /// OnLoad), logs per-kind counts with exact status name/code plus
    /// precisely why a kind is missing (companion_absent, empty_ok,
    /// status_not_ok, null_query/null_entities, exception type), logs
    /// one snapshot for the first row of each kind that appears, and on
    /// the first object row attempts a single companion SetPosition
    /// (+1 Z). Only an Ok set is followed by a read-back: if that
    /// read-back fails or shows anything but the target, the restore
    /// is not attempted (restoration_conflict, effect unresolved). If
    /// it matches, a restore SetPosition to the original coordinates
    /// and a final read-back follow, and object_set_restored is logged
    /// only when the final read-back verifies the original coordinates
    /// (otherwise restoration_unverified); a status alone never earns
    /// that claim. The readback is observation only -- no atomic
    /// conditional restore exists, so CAS-style exclusion between the
    /// readback and the restore cannot be proven. Every non-Ok,
    /// exception, or invalid-snapshot outcome is terminal and logged,
    /// never retried. No other mutation and no deletion is issued in
    /// live mode.
    ///
    /// Expected current live_host outcome: no entity reader/writer is
    /// semantically proven, so enumeration returns Unsupported (-6),
    /// not an Ok zero count and not NotReady. Live mode then logs every
    /// kind count as unavailable with status Unsupported, one
    /// snapshot-unavailable line per kind, the object mutation as
    /// skipped (no issued object, mutation_attempted=False) and the
    /// restore as not_started, and terminates. The real
    /// SetPosition-then-restore path above runs only for a future
    /// qualified source that returns Ok rows held from a host-issued
    /// object snapshot; it is never reached on Unsupported.
    ///
    /// VISE mode (live mode plus SENTINEL_WORLD_ENTITY_NATIVES=1)
    /// queries each kind on the first tick. Only NotReady results are
    /// polled again, at one-second intervals within the same 240s
    /// budget. The first issued snapshot per kind logs the available
    /// fields. An issued player ped enables one host-owned heading
    /// change and restore. Identical pending calls poll its status.
    /// </summary>
    public sealed class WorldFixturePlugin : IManagedProgramV1
    {
        public const string LiveModeEnvVar = "SENTINEL_WORLD_FIXTURE_LIVE";
        public const string EntityNativesEnvVar = "SENTINEL_WORLD_ENTITY_NATIVES";
        public const long LiveBudgetMilliseconds = 240000;
        public const long LiveRetryMilliseconds = 1000;
        public const float LiveObjectOffsetZ = 1.0f;
        public const ulong LiveHeartbeatTickInterval = 120;

        private PluginContextV1 _contract;
        private Sentinel.PluginContext _pluginContext;
        private IWorldServiceV1 _service;
        private ulong _ticks;
        private ulong _cleanups;
        private bool _ran;

        private readonly Stopwatch _stopwatch = new Stopwatch();
        private readonly Func<long> _elapsedMilliseconds;
        private bool _liveMode;
        private bool _entityNativesGate;
        private bool _liveTerminal;
        private string _liveTerminalReason;
        private string _liveLastSummary;
        private int _liveAttempts;
        private double _liveTickSeconds;
        private long _liveNextAttemptAtMilliseconds;
        private bool _liveSnapshotLoggedPed;
        private bool _liveSnapshotLoggedVehicle;
        private bool _liveSnapshotLoggedObject;
        private readonly ViseObservation[] _viseObservations =
        {
            new ViseObservation(EntityKindV1.Ped),
            new ViseObservation(EntityKindV1.Vehicle),
            new ViseObservation(EntityKindV1.Object)
        };
        private long _viseLoadedAtMilliseconds;
        private int _viseHeadingCalls;
        private string _viseHeadingOutcome;

        public WorldFixturePlugin() : this(null) { }

        /// <summary>Uses a supplied monotonic millisecond clock for fixture diagnostics.</summary>
        public WorldFixturePlugin(Func<long> elapsedMilliseconds)
        {
            _elapsedMilliseconds = elapsedMilliseconds ?? (() => _stopwatch.ElapsedMilliseconds);
        }

        public void OnLoad(PluginContextV1 context)
        {
            if (!_stopwatch.IsRunning) _stopwatch.Start();
            _liveMode = Environment.GetEnvironmentVariable(LiveModeEnvVar) == "1";
            _entityNativesGate = Environment.GetEnvironmentVariable(EntityNativesEnvVar) == "1";
            if (_liveMode && _entityNativesGate) _viseLoadedAtMilliseconds = _elapsedMilliseconds();
            _contract = context;
            _service = context != null ? context.WorldService : null;
            if (context != null)
            {
                _pluginContext = new Sentinel.PluginContext(
                    context.LogSink, context.NativeReadOnly, context.WorldService,
                    context.NativeCallService, context.ConsoleService);
            }
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture load contract={0} world_service_null={1}",
                context != null ? context.ContractVersion.ToString(CultureInfo.InvariantCulture) : "0",
                (_service == null).ToString()));
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture companions entity_world={0} snapshot={1} lifecycle={2} colors={3}",
                (_service is IEntityWorldServiceV1).ToString(),
                (_service is IEntitySnapshotServiceV1).ToString(),
                (_service is IEntityLifecycleServiceV1).ToString(),
                (_service is IEntityColorsServiceV1).ToString()));
            string mode = string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture mode live={0} env={1} budget_ms={2} retry_ms={3} offset_z={4}",
                _liveMode.ToString(), LiveModeEnvVar,
                LiveBudgetMilliseconds.ToString(CultureInfo.InvariantCulture),
                LiveRetryMilliseconds.ToString(CultureInfo.InvariantCulture),
                FormatFloat(LiveObjectOffsetZ));
            TryLog(_entityNativesGate ? mode + " entity_natives=True entity_natives_env=" + EntityNativesEnvVar : mode);
        }

        public StepResultV1 OnTick(TickV1 tick)
        {
            _ticks++;
            if (_liveMode)
            {
                RunLiveTick(tick);
                return new StepResultV1(0, _ticks);
            }
            if (!_ran)
            {
                _ran = true;
                try
                {
                    using (Rage.LocalCompatibility.Enter(_pluginContext))
                    {
                        RunScenario();
                    }
                }
                catch (Exception ex)
                {
                    TryLog("world-fixture scenario_exception type=" + ex.GetType().Name);
                }
            }
            return new StepResultV1(0, _ticks);
        }

        public void OnUnload()
        {
            _cleanups++;
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture unload ticks={0} cleanups={1}",
                _ticks.ToString(CultureInfo.InvariantCulture),
                _cleanups.ToString(CultureInfo.InvariantCulture)));
            if (_liveMode)
            {
                if (_entityNativesGate && !_liveTerminal)
                {
                    EndViseWait("vise_unloaded", "unloaded", NativeCallStatus.Cancelled,
                        ViseElapsedMilliseconds());
                }
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "world-fixture live unload terminal={0} reason={1} attempts={2} last={3}",
                    _liveTerminal.ToString(),
                    _liveTerminalReason ?? "not_terminal",
                    _liveAttempts.ToString(CultureInfo.InvariantCulture),
                    _liveLastSummary ?? "none"));
            }
        }

        // ------------------------------------------------------------------
        // Live mode (SENTINEL_WORLD_FIXTURE_LIVE=1 only; see class summary)
        // ------------------------------------------------------------------

        private sealed class LiveEnumResult
        {
            public EntitySnapshotV1[] Rows;
            public int StatusCode;
            public string StatusName;
            public string Missing;
            public int Count;
            public bool CountAvailable;

            public string CountText()
            {
                return CountAvailable
                    ? Count.ToString(CultureInfo.InvariantCulture)
                    : "unavailable";
            }
        }

        private sealed class ViseObservation
        {
            public readonly EntityKindV1 Kind;
            public LiveEnumResult Query;
            public EntitySnapshotV1 FirstRow;
            public bool SnapshotComplete;
            public bool StateVerified;

            public ViseObservation(EntityKindV1 kind) { Kind = kind; }

            public string CountText() { return Query == null ? "unavailable" : Query.CountText(); }
        }

        private void RunLiveTick(TickV1 tick)
        {
            if (_liveTerminal)
            {
                if (_ticks % LiveHeartbeatTickInterval == 0)
                {
                    TryLog(string.Format(
                        CultureInfo.InvariantCulture,
                        "world-fixture live heartbeat tick={0} ticks={1} terminal=True reason={2} attempts={3}",
                        tick.Index.ToString(CultureInfo.InvariantCulture),
                        _ticks.ToString(CultureInfo.InvariantCulture),
                        _liveTerminalReason ?? "none",
                        _liveAttempts.ToString(CultureInfo.InvariantCulture)));
                }
                return;
            }

            if (_entityNativesGate)
            {
                RunViseTick(tick);
                return;
            }

            long elapsed = _stopwatch.ElapsedMilliseconds;
            if (elapsed >= LiveBudgetMilliseconds)
            {
                TryLog("world-fixture live set_position_object skipped=budget_expired_no_issued_object mutation_attempted=False restore=not_started restore_attempted=False");
                MarkLiveTerminal("budget_expired", elapsed);
                return;
            }
            if (elapsed < _liveNextAttemptAtMilliseconds) return;

            _liveAttempts++;
            _liveNextAttemptAtMilliseconds = elapsed + LiveRetryMilliseconds;
            try
            {
                LiveEnumResult ped = LiveEnum(EntityKindV1.Ped, "Ped", tick, elapsed);
                LiveEnumResult vehicle = LiveEnum(EntityKindV1.Vehicle, "Vehicle", tick, elapsed);
                LiveEnumResult obj = LiveEnum(EntityKindV1.Object, "Object", tick, elapsed);
                _liveLastSummary = string.Format(
                    CultureInfo.InvariantCulture,
                    "Ped:{0}/{1}/count={2}/missing={3} Vehicle:{4}/{5}/count={6}/missing={7} Object:{8}/{9}/count={10}/missing={11}",
                    ped.StatusCode.ToString(CultureInfo.InvariantCulture), ped.StatusName,
                    ped.CountText(), ped.Missing,
                    vehicle.StatusCode.ToString(CultureInfo.InvariantCulture), vehicle.StatusName,
                    vehicle.CountText(), vehicle.Missing,
                    obj.StatusCode.ToString(CultureInfo.InvariantCulture), obj.StatusName,
                    obj.CountText(), obj.Missing);
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "world-fixture live attempt tick={0} attempt={1} elapsed_ms={2} {3}",
                    tick.Index.ToString(CultureInfo.InvariantCulture),
                    _liveAttempts.ToString(CultureInfo.InvariantCulture),
                    elapsed.ToString(CultureInfo.InvariantCulture),
                    _liveLastSummary));

                if (obj.StatusCode == (int)NativeCallStatus.Unsupported
                    || obj.Missing == "companion_absent")
                {
                    // No semantically proven reader: Unsupported (-6) is
                    // definitive for this source, never an Ok zero count.
                    // Counts and snapshots are unavailable, no object was
                    // issued, so no mutation is attempted and no restore
                    // is started.
                    LiveLogSnapshotUnavailable(EntityKindV1.Ped, "Ped", ped);
                    LiveLogSnapshotUnavailable(EntityKindV1.Vehicle, "Vehicle", vehicle);
                    LiveLogSnapshotUnavailable(EntityKindV1.Object, "Object", obj);
                    TryLog("world-fixture live set_position_object skipped=no_issued_object status=-6 status_name=Unsupported mutation_attempted=False restore=not_started restore_attempted=False counts=unavailable snapshots=unavailable");
                    _liveLastSummary = _liveLastSummary
                        + " object_set=skipped_no_issued_object restore=not_started";
                    MarkLiveTerminal("unsupported_no_issued_object", elapsed);
                    return;
                }
                if (obj.Rows != null && obj.Rows.Length > 0)
                {
                    LiveAttemptObjectSetPosition(obj.Rows[0], tick, elapsed);
                }
            }
            catch (Exception ex)
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "world-fixture live attempt tick={0} attempt={1} elapsed_ms={2} status=-5 status_name=Fault missing=exception_{3} error={3}",
                    tick.Index.ToString(CultureInfo.InvariantCulture),
                    _liveAttempts.ToString(CultureInfo.InvariantCulture),
                    elapsed.ToString(CultureInfo.InvariantCulture),
                    ex.GetType().Name));
                _liveLastSummary = "exception_" + ex.GetType().Name;
            }
        }

        private long ViseElapsedMilliseconds()
        {
            return _elapsedMilliseconds() - _viseLoadedAtMilliseconds;
        }

        private bool EndViseIfBudgetExpired(long elapsed)
        {
            if (elapsed < LiveBudgetMilliseconds) return false;
            EndViseWait("vise_budget_expired", "budget_expired", NativeCallStatus.TimedOut, elapsed);
            return true;
        }

        private void RunViseTick(TickV1 tick)
        {
            double tickDelta = tick.DeltaSeconds;
            if (!double.IsNaN(tickDelta) && !double.IsInfinity(tickDelta) && tickDelta > 0)
                _liveTickSeconds += tickDelta;

            long elapsed = ViseElapsedMilliseconds();
            if (EndViseIfBudgetExpired(elapsed) || elapsed < _liveNextAttemptAtMilliseconds) return;

            _liveAttempts++;
            bool snapshotsComplete = true;
            foreach (ViseObservation observation in _viseObservations)
            {
                elapsed = ViseElapsedMilliseconds();
                if (EndViseIfBudgetExpired(elapsed)) return;
                if (!observation.SnapshotComplete) PollViseObservation(observation, tick, elapsed);
                snapshotsComplete &= observation.SnapshotComplete;
            }

            elapsed = ViseElapsedMilliseconds();
            if (EndViseIfBudgetExpired(elapsed)) return;
            PollViseHeading(tick, elapsed);
            _liveLastSummary = ViseSummary();
            if (snapshotsComplete && _viseHeadingOutcome != null)
                MarkLiveTerminal(_viseObservations[0].Query.Missing == "snapshot_refused_budget"
                    ? "snapshot_refused_budget" : "vise_heading_" + _viseHeadingOutcome, ViseElapsedMilliseconds());
            else
                _liveNextAttemptAtMilliseconds = ViseElapsedMilliseconds() + LiveRetryMilliseconds;
        }

        // The host accepts 256 lines per plugin. Three pending kinds logged
        // every second exhausted it before the 240-second fixture deadline.
        private static bool LogPending(int attempt)
        {
            return attempt <= 2 || attempt % 10 == 0;
        }

        private void PollViseObservation(ViseObservation observation, TickV1 tick, long elapsed)
        {
            string tag = observation.Kind.ToString();
            if (observation.Query == null || observation.Query.StatusCode == (int)NativeCallStatus.NotReady)
            {
                observation.Query = LiveEnum(observation.Kind, tag, tick, elapsed);
                if (observation.Query.StatusCode == (int)NativeCallStatus.NotReady) return;
                if (!observation.Query.CountAvailable)
                {
                    LiveLogSnapshotUnavailable(observation.Kind, tag, observation.Query);
                    observation.SnapshotComplete = true;
                    return;
                }
                if (observation.Query.Count == 0)
                {
                    observation.SnapshotComplete = true;
                    return;
                }
                observation.FirstRow = observation.Query.Rows[0];
            }

            EntitySnapshotV1 row = observation.FirstRow;
            NativeCallStatus status = NativeCallStatus.BadState;
            EntityStateV1 state = null;
            string missing = "invalid_identity";
            if (IsIssuedSnapshot(row, observation.Kind))
            {
                if (ViseElapsedMilliseconds() >= LiveBudgetMilliseconds) return;
                IEntityWorldServiceV1 service = (IEntityWorldServiceV1)_service;
                try
                {
                    state = service.GetEntityState(row.EntityGeneration, row.EntityIssuance);
                    missing = "null_state";
                    if (state != null)
                    {
                        status = state.Snapshot.Status;
                        missing = status == NativeCallStatus.Ok ? "none" : "status_not_ok";
                        if (status == NativeCallStatus.Ok
                            && (!IsIssuedSnapshot(state.Snapshot, observation.Kind)
                                || state.Snapshot.EntityGeneration != row.EntityGeneration
                                || state.Snapshot.EntityIssuance != row.EntityIssuance))
                        {
                            status = NativeCallStatus.BadState;
                            missing = "snapshot_identity_mismatch";
                        }
                    }
                }
                catch (Exception ex)
                {
                    status = NativeCallStatus.Fault;
                    missing = "exception_" + ex.GetType().Name;
                }
            }
            if (status == NativeCallStatus.NotReady)
            {
                if (LogPending(_liveAttempts))
                    TryLog("world-fixture live snapshot_pending kind=" + tag + " status=-18 status_name=NotReady");
                return;
            }

            LogViseSnapshot(tag, row, state, status, missing);
            observation.StateVerified = status == NativeCallStatus.Ok;
            observation.SnapshotComplete = true;
        }

        private static bool IsIssuedSnapshot(EntitySnapshotV1 row, EntityKindV1 kind)
        {
            return row.Size == EntitySnapshotV1.ByteSize && row.Version == EntitySnapshotV1.RecordVersion
                && row.EntityGeneration != 0 && row.EntityIssuance != 0
                && row.Kind == kind && row.Status == NativeCallStatus.Ok;
        }

        private void PollViseHeading(TickV1 tick, long elapsed)
        {
            ViseObservation ped = _viseObservations[0];
            if (!ped.SnapshotComplete || _viseHeadingOutcome != null) return;

            EntitySnapshotV1 row = ped.FirstRow;
            if (!ped.StateVerified || ped.Query.Count != 1 || !IsIssuedSnapshot(row, EntityKindV1.Ped))
            {
                _viseHeadingOutcome = "skipped_no_single_issued_ped";
                TryLog("world-fixture live vise_heading_result skipped=no_single_issued_ped"
                    + " ped_count=" + ped.CountText() + " mutation=not_started restore=not_started");
                return;
            }

            IViseWorldServiceV1 service = _service as IViseWorldServiceV1;
            if (service == null)
            {
                _viseHeadingOutcome = "skipped_companion_absent";
                TryLog("world-fixture live vise_heading_result skipped=companion_absent"
                    + " status=-6 status_name=Unsupported mutation=not_started restore=not_started");
                return;
            }

            bool poll = _viseHeadingCalls++ != 0;
            NativeCallStatus status;
            try { status = service.VerifyPlayerPedHeading(row.EntityGeneration, row.EntityIssuance); }
            catch (Exception) { status = NativeCallStatus.Fault; }

            string mutation = "unverified";
            string restore = "unverified";
            if (status == NativeCallStatus.Ok)
            {
                mutation = restore = "verified";
                _viseHeadingOutcome = "restored";
            }
            else if (status == NativeCallStatus.NotReady)
            {
                if (!LogPending(_viseHeadingCalls)) return;
                mutation = restore = "pending";
            }
            else if (status == NativeCallStatus.Unsupported)
            {
                mutation = "refused";
                restore = "not_started";
                _viseHeadingOutcome = "refused";
            }
            else
            {
                _viseHeadingOutcome = "unverified";
            }
            TryLog(string.Format(CultureInfo.InvariantCulture,
                "world-fixture live vise_heading_result tick={0} elapsed_ms={1} call={2} poll={3} status={4} status_name={5} generation={6} issuance={7} mutation={8} restore={9}",
                tick.Index, elapsed, _viseHeadingCalls, poll, (int)status, StatusName(status),
                row.EntityGeneration, row.EntityIssuance, mutation, restore));
        }

        private void EndViseWait(string reason, string missing, NativeCallStatus status, long elapsed)
        {
            foreach (ViseObservation observation in _viseObservations)
            {
                if (observation.SnapshotComplete) continue;

                string tag = observation.Kind.ToString();
                if (observation.Query != null && observation.Query.CountAvailable)
                {
                    LogViseSnapshot(tag, observation.FirstRow, null, status, missing);
                }
                else
                {
                    TryLog(string.Format(CultureInfo.InvariantCulture,
                        "world-fixture live snapshot kind={0} status={1} status_name={2} count=unavailable unavailable=True missing={3}",
                        tag, (int)status, StatusName(status), missing));
                }
            }

            if (_viseHeadingOutcome == null)
            {
                _viseHeadingOutcome = _viseHeadingCalls == 0 ? "not_started" : "unverified";
                TryLog(string.Format(CultureInfo.InvariantCulture,
                    "world-fixture live vise_heading_result status={0} status_name={1} reason={2} calls={3} mutation={4} restore={4}",
                    (int)status, StatusName(status), missing, _viseHeadingCalls, _viseHeadingOutcome));
            }
            _liveLastSummary = ViseSummary();
            MarkLiveTerminal(reason, elapsed);
        }

        private string ViseSummary()
        {
            return string.Format(CultureInfo.InvariantCulture,
                "ped_count={0} vehicle_count={1} object_count={2} tick_seconds={3:R} heading_calls={4} heading={5}",
                _viseObservations[0].CountText(), _viseObservations[1].CountText(), _viseObservations[2].CountText(),
                _liveTickSeconds, _viseHeadingCalls, _viseHeadingOutcome ?? "pending");
        }

        private LiveEnumResult LiveEnum(EntityKindV1 kind, string tag, TickV1 tick, long elapsed)
        {
            LiveEnumResult result = new LiveEnumResult();
            result.Rows = null;
            result.StatusCode = -6;
            result.StatusName = "Unsupported";
            result.Missing = "companion_absent";
            result.Count = 0;
            result.CountAvailable = false;

            IEntityWorldServiceV1 service = _service as IEntityWorldServiceV1;
            if (service == null)
            {
                LogLiveEnum(tag, tick, elapsed, result, null);
                return result;
            }

            EntityQueryV1 query;
            try
            {
                query = service.GetEntities(kind);
            }
            catch (Exception ex)
            {
                result.StatusCode = -5;
                result.StatusName = "Fault";
                result.Missing = "exception_" + ex.GetType().Name;
                LogLiveEnum(tag, tick, elapsed, result, ex.GetType().Name);
                return result;
            }
            if (query == null || query.Entities == null)
            {
                result.StatusCode = -7;
                result.StatusName = "BadState";
                result.Missing = query == null ? "null_query" : "null_entities";
                LogLiveEnum(tag, tick, elapsed, result, null);
                return result;
            }

            result.StatusCode = (int)query.Status;
            result.StatusName = StatusName(query.Status);
            result.Count = query.Entities.Length;
            result.CountAvailable = query.Status == NativeCallStatus.Ok;
            if (query.Status != NativeCallStatus.Ok)
            {
                result.Missing = _entityNativesGate && query.Status == NativeCallStatus.NotReady
                    ? "pending_capture"
                    : _entityNativesGate && query.Status == NativeCallStatus.LimitExceeded
                        ? "snapshot_refused_budget"
                        : _entityNativesGate && query.Status == NativeCallStatus.Unsupported
                            ? "vise_kind_unavailable" : "status_not_ok";
                if (_entityNativesGate && query.Status == NativeCallStatus.NotReady && !LogPending(_liveAttempts))
                    return result;
                LogLiveEnum(tag, tick, elapsed, result, null);
                return result;
            }

            result.Rows = query.Entities;
            result.Missing = query.Entities.Length > 0 ? "none" : "empty_ok";
            LogLiveEnum(tag, tick, elapsed, result, null);

            if (!_entityNativesGate && query.Entities.Length > 0)
            {
                bool alreadyLogged = kind == EntityKindV1.Ped ? _liveSnapshotLoggedPed
                    : (kind == EntityKindV1.Vehicle ? _liveSnapshotLoggedVehicle
                    : _liveSnapshotLoggedObject);
                if (!alreadyLogged)
                {
                    TryLog("world-fixture live snapshot kind=" + tag + " "
                        + FormatSnapshot(query.Entities[0]));
                    if (kind == EntityKindV1.Ped) _liveSnapshotLoggedPed = true;
                    else if (kind == EntityKindV1.Vehicle) _liveSnapshotLoggedVehicle = true;
                    else _liveSnapshotLoggedObject = true;
                }
            }
            return result;
        }

        private void LogLiveEnum(string tag, TickV1 tick, long elapsed,
            LiveEnumResult result, string errorType)
        {
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture live enum tick={0} elapsed_ms={1} kind={2} status={3} status_name={4} count={5} missing={6}{7}",
                tick.Index.ToString(CultureInfo.InvariantCulture),
                elapsed.ToString(CultureInfo.InvariantCulture),
                tag,
                result.StatusCode.ToString(CultureInfo.InvariantCulture),
                result.StatusName,
                result.CountText(),
                result.Missing,
                errorType == null ? "" : " error=" + errorType));
        }

        private void LiveLogSnapshotUnavailable(EntityKindV1 kind, string tag, LiveEnumResult result)
        {
            if (result.Rows != null && result.Rows.Length > 0) return;
            bool alreadyLogged = kind == EntityKindV1.Ped ? _liveSnapshotLoggedPed
                : (kind == EntityKindV1.Vehicle ? _liveSnapshotLoggedVehicle
                : _liveSnapshotLoggedObject);
            if (alreadyLogged) return;
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture live snapshot kind={0} status={1} status_name={2} count=unavailable unavailable=True missing={3}",
                tag,
                result.StatusCode.ToString(CultureInfo.InvariantCulture),
                result.StatusName,
                result.Missing));
            if (kind == EntityKindV1.Ped) _liveSnapshotLoggedPed = true;
            else if (kind == EntityKindV1.Vehicle) _liveSnapshotLoggedVehicle = true;
            else _liveSnapshotLoggedObject = true;
        }

        private void LogViseSnapshot(string tag, EntitySnapshotV1 row, EntityStateV1 state,
            NativeCallStatus status, string missing)
        {
            EntityFieldsV1 fields = status == NativeCallStatus.Ok ? state.Fields : EntityFieldsV1.None;
            string health = (fields & EntityFieldsV1.Health) != 0
                ? state.Health.ToString(CultureInfo.InvariantCulture)
                : "unavailable";
            string speed = (fields & EntityFieldsV1.Speed) != 0
                ? FormatFloat(state.Speed)
                : "unavailable";
            string rotation = (fields & EntityFieldsV1.Rotation) != 0
                ? FormatVector(state.RotationDegrees.X, state.RotationDegrees.Y, state.RotationDegrees.Z)
                : "unavailable";
            TryLog(string.Format(CultureInfo.InvariantCulture,
                "world-fixture live snapshot kind={0} {1} health={2} max_health=unavailable speed={3} rotation={4} fields={5} state_status={6} state_status_name={7} state_missing={8}",
                tag, FormatSnapshot(status == NativeCallStatus.Ok ? state.Snapshot : row),
                health, speed, rotation, (uint)fields, (int)status, StatusName(status), missing));
        }

        private void LiveAttemptObjectSetPosition(EntitySnapshotV1 row, TickV1 tick, long elapsed)
        {
            ulong generation = row.EntityGeneration;
            ulong issuance = row.EntityIssuance;
            float fromX = row.Position.X;
            float fromY = row.Position.Y;
            float fromZ = row.Position.Z;
            float toX = fromX;
            float toY = fromY;
            float toZ = fromZ + LiveObjectOffsetZ;

            if (generation == 0 || issuance == 0 || row.Status != NativeCallStatus.Ok
                || !IsFinite(fromX) || !IsFinite(fromY) || !IsFinite(fromZ)
                || !IsFinite(toX) || !IsFinite(toY) || !IsFinite(toZ))
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "world-fixture live set_position_object tick={0} elapsed_ms={1} skipped=invalid_snapshot status={2} status_name={3} generation={4} issuance={5} from={6} to={7} snapshot={8}",
                    tick.Index.ToString(CultureInfo.InvariantCulture),
                    elapsed.ToString(CultureInfo.InvariantCulture),
                    ((int)row.Status).ToString(CultureInfo.InvariantCulture),
                    StatusName(row.Status),
                    generation.ToString(CultureInfo.InvariantCulture),
                    issuance.ToString(CultureInfo.InvariantCulture),
                    FormatVector(fromX, fromY, fromZ),
                    FormatVector(toX, toY, toZ),
                    FormatSnapshot(row)));
                _liveLastSummary = _liveLastSummary + " object_set=skipped_invalid_snapshot";
                MarkLiveTerminal("object_snapshot_invalid", elapsed);
                return;
            }

            IEntityWorldServiceV1 service = _service as IEntityWorldServiceV1;
            if (service == null)
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "world-fixture live set_position_object tick={0} elapsed_ms={1} status=-6 status_name=Unsupported missing=companion_absent generation={2} issuance={3} from={4} to={5} restore_attempted=False",
                    tick.Index.ToString(CultureInfo.InvariantCulture),
                    elapsed.ToString(CultureInfo.InvariantCulture),
                    generation.ToString(CultureInfo.InvariantCulture),
                    issuance.ToString(CultureInfo.InvariantCulture),
                    FormatVector(fromX, fromY, fromZ),
                    FormatVector(toX, toY, toZ)));
                MarkLiveTerminal("companion_absent", elapsed);
                return;
            }

            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture live set_position_object tick={0} attempt={1} elapsed_ms={2} generation={3} issuance={4} from={5} to={6}",
                tick.Index.ToString(CultureInfo.InvariantCulture),
                _liveAttempts.ToString(CultureInfo.InvariantCulture),
                elapsed.ToString(CultureInfo.InvariantCulture),
                generation.ToString(CultureInfo.InvariantCulture),
                issuance.ToString(CultureInfo.InvariantCulture),
                FormatVector(fromX, fromY, fromZ),
                FormatVector(toX, toY, toZ)));

            NativeCallStatus setStatus;
            try
            {
                EntityMutationV1 set = new EntityMutationV1(
                    generation, issuance, EntityMutationKindV1.SetPosition,
                    new WorldPositionV1(toX, toY, toZ), 0, 0, false);
                setStatus = service.MutateEntity(set);
            }
            catch (Exception ex)
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "world-fixture live set_position_object_result status=-5 status_name=Fault error={0} generation={1} issuance={2} restore_attempted=False",
                    ex.GetType().Name,
                    generation.ToString(CultureInfo.InvariantCulture),
                    issuance.ToString(CultureInfo.InvariantCulture)));
                _liveLastSummary = _liveLastSummary
                    + " object_set=-5/Fault/exception_" + ex.GetType().Name + " restore=not_attempted";
                MarkLiveTerminal("set_position_exception", elapsed);
                return;
            }
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture live set_position_object_result status={0} status_name={1} generation={2} issuance={3}",
                ((int)setStatus).ToString(CultureInfo.InvariantCulture),
                StatusName(setStatus),
                generation.ToString(CultureInfo.InvariantCulture),
                issuance.ToString(CultureInfo.InvariantCulture)));

            if (setStatus != NativeCallStatus.Ok)
            {
                _liveLastSummary = _liveLastSummary + string.Format(
                    CultureInfo.InvariantCulture,
                    " object_set={0}/{1} restore=not_attempted_not_ok",
                    ((int)setStatus).ToString(CultureInfo.InvariantCulture),
                    StatusName(setStatus));
                MarkLiveTerminal("set_position_" + StatusName(setStatus), elapsed);
                return;
            }

            WorldPositionV1 afterSet;
            bool afterSetOk = LiveReadBack("after_set", generation, issuance, out afterSet);
            if (!afterSetOk || !SamePosition(afterSet, toX, toY, toZ))
            {
                // An Ok set status alone never proves the effect landed
                // at the target. Do not blindly restore over an
                // unverified or moved object: a second unconditional
                // SetPosition could overwrite an unrelated change.
                // The effect is unresolved and this attempt is terminal.
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "world-fixture live restore_position_object skipped=restoration_conflict reason={0} generation={1} issuance={2} expected={3} observed={4} restore_attempted=False effect=unresolved",
                    afterSetOk ? "after_set_position_mismatch" : "after_set_readback_failed",
                    generation.ToString(CultureInfo.InvariantCulture),
                    issuance.ToString(CultureInfo.InvariantCulture),
                    FormatVector(toX, toY, toZ),
                    FormatVector(afterSet.X, afterSet.Y, afterSet.Z)));
                _liveLastSummary = _liveLastSummary + string.Format(
                    CultureInfo.InvariantCulture,
                    " object_set_status=0/Ok_claim_only after_set_readback_ok={0} restore=not_attempted_conflict effect=unresolved",
                    afterSetOk.ToString());
                MarkLiveTerminal("restoration_conflict", elapsed);
                return;
            }

            // The after-set readback matches the target, but a readback
            // is observation only: there is no atomic conditional
            // restore (compare-and-set) API, so this cannot prove that
            // no other writer moved the object between the readback and
            // the restore below, between them on the same
            // generation/issuance. The restore is a second unconditional
            // SetPosition and its effect is accepted only if the final
            // readback verifies the original coordinates. Today's
            // writers always return Unsupported, so this success path
            // is fixture logic for a future qualified source only; it
            // is not live qualification evidence.
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture live restore_position_object_note generation={0} issuance={1} after_set_match=True expected={2} observed={3} atomic_conditional_restore=absent readback=observation_only",
                generation.ToString(CultureInfo.InvariantCulture),
                issuance.ToString(CultureInfo.InvariantCulture),
                FormatVector(toX, toY, toZ),
                FormatVector(afterSet.X, afterSet.Y, afterSet.Z)));

            NativeCallStatus restoreStatus;
            try
            {
                EntityMutationV1 restore = new EntityMutationV1(
                    generation, issuance, EntityMutationKindV1.SetPosition,
                    new WorldPositionV1(fromX, fromY, fromZ), 0, 0, false);
                restoreStatus = service.MutateEntity(restore);
            }
            catch (Exception ex)
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "world-fixture live restore_position_object_result status=-5 status_name=Fault error={0} generation={1} issuance={2}",
                    ex.GetType().Name,
                    generation.ToString(CultureInfo.InvariantCulture),
                    issuance.ToString(CultureInfo.InvariantCulture)));
                _liveLastSummary = _liveLastSummary + string.Format(
                    CultureInfo.InvariantCulture,
                    " object_set_status=0/Ok_claim_only after_set_match=True restore=-5/Fault/exception_{0} effect=unresolved",
                    ex.GetType().Name);
                MarkLiveTerminal("restore_position_exception", elapsed);
                return;
            }
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture live restore_position_object_result status={0} status_name={1} generation={2} issuance={3} restored_to={4}",
                ((int)restoreStatus).ToString(CultureInfo.InvariantCulture),
                StatusName(restoreStatus),
                generation.ToString(CultureInfo.InvariantCulture),
                issuance.ToString(CultureInfo.InvariantCulture),
                FormatVector(fromX, fromY, fromZ)));

            WorldPositionV1 afterRestore;
            bool afterRestoreOk = LiveReadBack(
                "after_restore", generation, issuance, out afterRestore);

            // Status 0 alone never earns the restored claim: the final
            // readback must succeed and show exactly the original
            // coordinates, and the restore call itself must have
            // returned Ok. Anything else is restoration_unverified.
            bool restoredVerified = restoreStatus == NativeCallStatus.Ok
                && afterRestoreOk
                && SamePosition(afterRestore, fromX, fromY, fromZ);
            _liveLastSummary = _liveLastSummary + string.Format(
                CultureInfo.InvariantCulture,
                " object_set_status=0/Ok after_set_match=True restore={0}/{1} after_restore_readback_ok={2} restored_verified={3}",
                ((int)restoreStatus).ToString(CultureInfo.InvariantCulture),
                StatusName(restoreStatus),
                afterRestoreOk.ToString(),
                restoredVerified.ToString());
            MarkLiveTerminal(
                restoredVerified ? "object_set_restored" : "restoration_unverified",
                elapsed);
        }

        private bool LiveReadBack(string label, ulong generation, ulong issuance,
            out WorldPositionV1 position)
        {
            position = new WorldPositionV1();
            IEntitySnapshotServiceV1 service = _service as IEntitySnapshotServiceV1;
            if (service == null)
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "world-fixture live readback_{0} status=-6 status_name=Unsupported missing=companion_absent generation={1} issuance={2}",
                    label,
                    generation.ToString(CultureInfo.InvariantCulture),
                    issuance.ToString(CultureInfo.InvariantCulture)));
                return false;
            }
            EntitySnapshotV1 snapshot;
            try
            {
                snapshot = service.GetEntitySnapshot(generation, issuance);
            }
            catch (Exception ex)
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "world-fixture live readback_{0} status=-5 status_name=Fault missing=exception_{1} error={1} generation={2} issuance={3}",
                    label, ex.GetType().Name,
                    generation.ToString(CultureInfo.InvariantCulture),
                    issuance.ToString(CultureInfo.InvariantCulture)));
                return false;
            }
            position = snapshot.Position;
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture live readback_{0} status={1} status_name={2} missing={3} generation={4} issuance={5} pos={6} snapshot={7}",
                label,
                ((int)snapshot.Status).ToString(CultureInfo.InvariantCulture),
                StatusName(snapshot.Status),
                snapshot.Status == NativeCallStatus.Ok ? "none" : "status_not_ok",
                generation.ToString(CultureInfo.InvariantCulture),
                issuance.ToString(CultureInfo.InvariantCulture),
                FormatVector(snapshot.Position.X, snapshot.Position.Y, snapshot.Position.Z),
                FormatSnapshot(snapshot)));
            return snapshot.Status == NativeCallStatus.Ok;
        }

        private void MarkLiveTerminal(string reason, long elapsed)
        {
            if (_liveTerminal) return;
            _liveTerminal = true;
            _liveTerminalReason = reason;
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture live terminal ticks={0} attempts={1} elapsed_ms={2} reason={3} last={4}",
                _ticks.ToString(CultureInfo.InvariantCulture),
                _liveAttempts.ToString(CultureInfo.InvariantCulture),
                elapsed.ToString(CultureInfo.InvariantCulture),
                reason,
                _liveLastSummary ?? "none"));
        }

        private static bool IsFinite(float value)
        {
            return !float.IsNaN(value) && !float.IsInfinity(value);
        }

        private static bool SamePosition(WorldPositionV1 value, float x, float y, float z)
        {
            return value.X == x && value.Y == y && value.Z == z;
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
                default:
                    return "Unknown(" + ((int)status).ToString(
                        CultureInfo.InvariantCulture) + ")";
            }
        }

        // ------------------------------------------------------------------
        // Scenario
        // ------------------------------------------------------------------

        private void RunScenario()
        {
            EntitySnapshotV1[] pedRows = DirectEnum(EntityKindV1.Ped, "peds");
            EntitySnapshotV1[] vehicleRows = DirectEnum(EntityKindV1.Vehicle, "vehicles");
            EntitySnapshotV1[] objectRows = DirectEnum(EntityKindV1.Object, "objects");

            Rage.Ped[] peds = RageEnum<Rage.Ped>(
                delegate { return Rage.World.GetAllPeds(); }, "peds");
            Rage.Vehicle[] vehicles = RageEnum<Rage.Vehicle>(
                delegate { return Rage.World.GetAllVehicles(); }, "vehicles");
            Rage.Object[] objects = RageEnum<Rage.Object>(
                delegate { return Rage.World.GetAllObjects(); }, "objects");

            Rage.Ped ped = peds != null && peds.Length > 0 ? peds[0] : null;
            Rage.Vehicle vehicle = vehicles != null && vehicles.Length > 0 ? vehicles[0] : null;
            Rage.Object obj = objects != null && objects.Length > 0 ? objects[0] : null;

            EntitySnapshotV1 pedSnap = ped != null ? LogSnapshot("ped", ped) : EmptySnapshot();
            EntitySnapshotV1 vehicleSnap = vehicle != null ? LogSnapshot("vehicle", vehicle) : EmptySnapshot();
            EntitySnapshotV1 objectSnap = obj != null ? LogSnapshot("object", obj) : EmptySnapshot();
            if (ped == null && pedRows.Length > 0) pedSnap = pedRows[0];
            if (vehicle == null && vehicleRows.Length > 0) vehicleSnap = vehicleRows[0];
            if (obj == null && objectRows.Length > 0) objectSnap = objectRows[0];

            if (ped != null) ReadPed(ped);
            if (vehicle != null) ReadVehicle(vehicle);
            if (obj != null) ReadObject(obj);

            if (ped == null && vehicle == null && obj == null)
            {
                TryLog("world-fixture mutate skipped reason=no_entities");
            }
            else
            {
                MutatePed(ped, pedSnap);
                MutateVehicle(vehicle, vehicleSnap);
                MutateObject(obj);
            }

            ForeignProbes(obj, pedSnap);
            DeleteFlow(obj, objectSnap);
            FinishFlow(ped);
        }

        private EntitySnapshotV1[] DirectEnum(EntityKindV1 kind, string tag)
        {
            IEntityWorldServiceV1 service = _service as IEntityWorldServiceV1;
            if (service == null)
            {
                TryLog("world-fixture enum_direct " + tag + " status=-6 count=0");
                return new EntitySnapshotV1[0];
            }
            EntityQueryV1 query;
            try
            {
                query = service.GetEntities(kind);
            }
            catch (Exception ex)
            {
                TryLog("world-fixture enum_direct " + tag + " status=-5 count=0 error=" + ex.GetType().Name);
                return new EntitySnapshotV1[0];
            }
            if (query == null || query.Entities == null)
            {
                TryLog("world-fixture enum_direct " + tag + " status=-7 count=0");
                return new EntitySnapshotV1[0];
            }
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture enum_direct {0} status={1} count={2}",
                tag,
                ((int)query.Status).ToString(CultureInfo.InvariantCulture),
                query.Entities.Length.ToString(CultureInfo.InvariantCulture)));
            for (int i = 0; i < query.Entities.Length; i++)
            {
                TryLog("world-fixture enum_direct_row " + tag + " " + FormatSnapshot(query.Entities[i]));
            }
            return query.Entities;
        }

        private T[] RageEnum<T>(Func<T[]> query, string tag)
        {
            try
            {
                T[] rows = query();
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "world-fixture enum_rage {0} status=0 count={1}",
                    tag,
                    rows.Length.ToString(CultureInfo.InvariantCulture)));
                return rows;
            }
            catch (NativeCallException ex)
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "world-fixture enum_rage {0} status={1} count=0",
                    tag,
                    ((int)ex.Status).ToString(CultureInfo.InvariantCulture)));
                return null;
            }
            catch (Exception ex)
            {
                TryLog("world-fixture enum_rage " + tag + " status=-5 count=0 error=" + ex.GetType().Name);
                return null;
            }
        }

        private EntitySnapshotV1 LogSnapshot(string tag, Rage.Entity entity)
        {
            EntitySnapshotV1 snapshot = Rage.World.GetEntity(entity);
            TryLog("world-fixture snapshot " + tag + " " + FormatSnapshot(snapshot));
            IEntitySnapshotServiceV1 service = _service as IEntitySnapshotServiceV1;
            if (service != null && snapshot.EntityGeneration != 0 && snapshot.EntityIssuance != 0)
            {
                try
                {
                    EntitySnapshotV1 direct = service.GetEntitySnapshot(
                        snapshot.EntityGeneration, snapshot.EntityIssuance);
                    TryLog("world-fixture snapshot_direct " + tag + " " + FormatSnapshot(direct));
                }
                catch (Exception ex)
                {
                    TryLog("world-fixture snapshot_direct " + tag + " status=-5 error=" + ex.GetType().Name);
                }
            }
            return snapshot;
        }

        private void ReadPed(Rage.Ped ped)
        {
            ReadField("ped.position", delegate
            {
                WorldPosition v = ped.Position;
                return FormatVector(v.X, v.Y, v.Z);
            });
            ReadField("ped.model", delegate { return FormatModel(ped.Model.Value); });
            ReadField("ped.rotation", delegate
            {
                Rage.EntityRotation v = ped.Rotation;
                return FormatVector(v.XDegrees, v.YDegrees, v.ZDegrees);
            });
            ReadField("ped.health", delegate { return ped.Health.ToString(CultureInfo.InvariantCulture); });
            ReadField("ped.max_health", delegate { return ped.MaxHealth.ToString(CultureInfo.InvariantCulture); });
            ReadField("ped.handle", delegate { return ped.Handle.ToString(CultureInfo.InvariantCulture); });
            ReadField("ped.exists", delegate { return ped.Exists().ToString(); });
            ReadField("ped.is_dead", delegate { return ped.IsDead.ToString(); });
            ReadField("ped.is_in_vehicle", delegate { return ped.IsInVehicle.ToString(); });
            ReadField("ped.is_position_frozen", delegate { return ped.IsPositionFrozen.ToString(); });
            ReadField("ped.gender", delegate { return ped.Gender.ToString(); });
            ReadField("ped.is_human", delegate { return ped.IsHuman.ToString(); });
            ReadField("ped.weapon_hash", delegate { return FormatModel(ped.WeaponHash); });
            ReadField("ped.armor", delegate { return ped.Armor.ToString(CultureInfo.InvariantCulture); });
            ReadField("ped.current_vehicle", delegate
            {
                Rage.Vehicle v = ped.CurrentVehicle;
                return v == null ? "null" : "valid";
            });
        }

        private void ReadVehicle(Rage.Vehicle vehicle)
        {
            ReadField("vehicle.position", delegate
            {
                WorldPosition v = vehicle.Position;
                return FormatVector(v.X, v.Y, v.Z);
            });
            ReadField("vehicle.model", delegate { return FormatModel(vehicle.Model.Value); });
            ReadField("vehicle.rotation", delegate
            {
                Rage.EntityRotation v = vehicle.Rotation;
                return FormatVector(v.XDegrees, v.YDegrees, v.ZDegrees);
            });
            ReadField("vehicle.health", delegate { return vehicle.Health.ToString(CultureInfo.InvariantCulture); });
            ReadField("vehicle.max_health", delegate { return vehicle.MaxHealth.ToString(CultureInfo.InvariantCulture); });
            ReadField("vehicle.is_dead", delegate { return vehicle.IsDead.ToString(); });
            ReadField("vehicle.is_engine_running", delegate { return vehicle.IsEngineRunning.ToString(); });
            ReadField("vehicle.is_plane", delegate { return vehicle.IsPlane.ToString(); });
            ReadField("vehicle.is_helicopter", delegate { return vehicle.IsHelicopter.ToString(); });
            ReadField("vehicle.is_bike", delegate { return vehicle.IsBike.ToString(); });
            ReadField("vehicle.primary_color", delegate { return vehicle.PrimaryColor.ToString(CultureInfo.InvariantCulture); });
            ReadField("vehicle.secondary_color", delegate { return vehicle.SecondaryColor.ToString(CultureInfo.InvariantCulture); });
            ReadField("vehicle.speed", delegate { return FormatFloat(vehicle.Speed); });
            ReadField("vehicle.occupants", delegate
            {
                return "count=" + vehicle.Occupants.Length.ToString(CultureInfo.InvariantCulture);
            });
        }

        private void ReadObject(Rage.Object obj)
        {
            ReadField("object.position", delegate
            {
                WorldPosition v = obj.Position;
                return FormatVector(v.X, v.Y, v.Z);
            });
            ReadField("object.model", delegate { return FormatModel(obj.Model.Value); });
            ReadField("object.health", delegate { return obj.Health.ToString(CultureInfo.InvariantCulture); });
            ReadField("object.max_health", delegate { return obj.MaxHealth.ToString(CultureInfo.InvariantCulture); });
            ReadField("object.is_fragment", delegate { return obj.IsFragment.ToString(); });
            ReadField("object.exists", delegate { return obj.Exists().ToString(); });
        }

        private void MutatePed(Rage.Ped ped, EntitySnapshotV1 pedSnap)
        {
            if (ped == null)
            {
                TryLog("world-fixture mutate ped.set_position status=-6 skipped=no_ped");
                TryLog("world-fixture invalid.ped.set_engine_running status=-6 skipped=no_ped");
                TryLog("world-fixture invalid.ped.set_health_negative status=-6 skipped=no_ped");
                return;
            }
            LogMutateStatus("ped.set_position", ped.SetPosition(new WorldPosition(11.5f, 12.5f, 13.5f)));
            ReadField("ped.position_after_set", delegate
            {
                WorldPosition v = ped.Position;
                return FormatVector(v.X, v.Y, v.Z);
            });
            LogMutateStatus("ped.set_rotation", ped.SetRotation(new Rage.EntityRotation(1f, 2f, 3f)));
            ReadField("ped.rotation_after_set", delegate
            {
                Rage.EntityRotation v = ped.Rotation;
                return FormatVector(v.XDegrees, v.YDegrees, v.ZDegrees);
            });
            LogMutateStatus("ped.set_health", ped.SetHealth(42));
            ReadField("ped.health_after_set", delegate { return ped.Health.ToString(CultureInfo.InvariantCulture); });
            LogMutateStatus("ped.set_model", ped.SetModel(new ModelKey(0xAAAABBBBCCCCDDDDUL)));
            ReadField("ped.model_after_set", delegate { return FormatModel(ped.Model.Value); });
            InvalidProbes(ped, pedSnap);
        }

        // Direct companion probes (bypass the PluginApi facade): a
        // vehicle-only mutation on a ped, and a negative health. The
        // adapter validates payload shape before resolution, so
        // negative health is InvalidArgument (-1) with no host call
        // in every mode. Wrong-kind engine reaches the host, whose
        // writable check precedes its kind check: InvalidArgument
        // (-1) on a writable source, BadState (-7) on a read-only
        // source. Both must leave the ped unchanged (read-backs).
        private void InvalidProbes(Rage.Ped ped, EntitySnapshotV1 pedSnap)
        {
            IEntityWorldServiceV1 service = _service as IEntityWorldServiceV1;
            if (service == null || pedSnap.EntityGeneration == 0 || pedSnap.EntityIssuance == 0)
            {
                TryLog("world-fixture invalid.ped.set_engine_running status=-6 skipped=no_companion_ref");
                TryLog("world-fixture invalid.ped.set_health_negative status=-6 skipped=no_companion_ref");
                return;
            }
            try
            {
                EntityMutationV1 wrongKind = new EntityMutationV1(
                    pedSnap.EntityGeneration, pedSnap.EntityIssuance,
                    EntityMutationKindV1.SetEngineRunning);
                wrongKind.Boolean = true;
                LogStatus("invalid.ped.set_engine_running", service.MutateEntity(wrongKind));
            }
            catch (Exception ex)
            {
                TryLog("world-fixture invalid.ped.set_engine_running status=-5 error=" + ex.GetType().Name);
            }
            try
            {
                EntityMutationV1 negative = new EntityMutationV1(
                    pedSnap.EntityGeneration, pedSnap.EntityIssuance,
                    EntityMutationKindV1.SetHealth);
                negative.Integer = -1;
                LogStatus("invalid.ped.set_health_negative", service.MutateEntity(negative));
            }
            catch (Exception ex)
            {
                TryLog("world-fixture invalid.ped.set_health_negative status=-5 error=" + ex.GetType().Name);
            }
            ReadField("ped.health_after_invalid", delegate { return ped.Health.ToString(CultureInfo.InvariantCulture); });
            ReadField("ped.position_after_invalid", delegate
            {
                WorldPosition v = ped.Position;
                return FormatVector(v.X, v.Y, v.Z);
            });
            ReadField("ped.model_after_invalid", delegate { return FormatModel(ped.Model.Value); });
        }

        private void MutateVehicle(Rage.Vehicle vehicle, EntitySnapshotV1 vehicleSnap)
        {
            if (vehicle == null)
            {
                TryLog("world-fixture mutate vehicle.set_engine_running status=-6 skipped=no_vehicle");
                TryLog("world-fixture mutate vehicle.set_colors status=-6 skipped=no_vehicle");
                return;
            }
            LogMutateStatus("vehicle.set_engine_running", vehicle.SetEngineRunning(true));
            ReadField("vehicle.engine_running_after_set", delegate { return vehicle.IsEngineRunning.ToString(); });

            IEntityColorsServiceV1 colors = _service as IEntityColorsServiceV1;
            if (colors == null)
            {
                TryLog("world-fixture mutate vehicle.set_colors status=-6");
                return;
            }
            NativeCallStatus colorStatus;
            try
            {
                colorStatus = colors.SetColors(
                    vehicleSnap.EntityGeneration, vehicleSnap.EntityIssuance, 21u, 22u);
            }
            catch (Exception ex)
            {
                TryLog("world-fixture mutate vehicle.set_colors status=-5 error=" + ex.GetType().Name);
                return;
            }
            LogMutateStatus("vehicle.set_colors", colorStatus);
            ReadField("vehicle.primary_color_after_set", delegate { return vehicle.PrimaryColor.ToString(CultureInfo.InvariantCulture); });
            ReadField("vehicle.secondary_color_after_set", delegate { return vehicle.SecondaryColor.ToString(CultureInfo.InvariantCulture); });
        }

        private void MutateObject(Rage.Object obj)
        {
            if (obj == null)
            {
                TryLog("world-fixture mutate object.set_physics_active status=-6 skipped=no_object");
                return;
            }
            LogMutateStatus("object.set_physics_active", obj.SetPhysicsActive(true));
        }

        private void ForeignProbes(Rage.Object obj, EntitySnapshotV1 pedSnap)
        {
            if (obj != null)
            {
                Sentinel.PluginContext foreign = new Sentinel.PluginContext(null, null);
                using (Rage.LocalCompatibility.Enter(foreign))
                {
                    LogStatus("foreign.rage_delete", Rage.World.DeleteEntity(obj));
                }
            }
            else
            {
                TryLog("world-fixture foreign.rage_delete status=-6 skipped=no_object");
            }

            IEntityLifecycleServiceV1 lifecycle = _service as IEntityLifecycleServiceV1;
            if (lifecycle == null)
            {
                TryLog("world-fixture foreign.companion_delete_issuance status=-6");
                TryLog("world-fixture foreign.companion_delete_generation status=-6");
                return;
            }
            ulong generation = pedSnap.EntityGeneration != 0 ? pedSnap.EntityGeneration : 987654321UL;
            ulong issuance = pedSnap.EntityIssuance != 0 ? pedSnap.EntityIssuance : 123456789UL;
            try
            {
                LogStatus("foreign.companion_delete_issuance",
                    lifecycle.DeleteEntity(generation, 0xDEADBEEFDEADBEEFUL, 5000u));
            }
            catch (Exception ex)
            {
                TryLog("world-fixture foreign.companion_delete_issuance status=-5 error=" + ex.GetType().Name);
            }
            try
            {
                LogStatus("foreign.companion_delete_generation",
                    lifecycle.DeleteEntity(0xABCDEFABCDEFABCDUL, issuance, 5000u));
            }
            catch (Exception ex)
            {
                TryLog("world-fixture foreign.companion_delete_generation status=-5 error=" + ex.GetType().Name);
            }
        }

        private void DeleteFlow(Rage.Object obj, EntitySnapshotV1 objectSnap)
        {
            if (obj == null)
            {
                TryLog("world-fixture delete object status=-6 skipped=no_object");
                return;
            }
            LogStatus("delete.object", Rage.World.DeleteEntity(obj));
            LogStatus("delete.object_replay", Rage.World.DeleteEntity(obj));

            EntitySnapshotV1 after = Rage.World.GetEntity(obj);
            TryLog("world-fixture stale.object_snapshot status="
                + ((int)after.Status).ToString(CultureInfo.InvariantCulture));
            ReadField("object.position_after_delete", delegate
            {
                WorldPosition v = obj.Position;
                return FormatVector(v.X, v.Y, v.Z);
            });

            Rage.Object[] remaining = RageEnum<Rage.Object>(
                delegate { return Rage.World.GetAllObjects(); }, "after_delete");
            DirectEnum(EntityKindV1.Object, "after_delete");
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture enum_after_delete objects status=0 count={0}",
                remaining != null ? remaining.Length.ToString(CultureInfo.InvariantCulture) : "-1"));
        }

        private void FinishFlow(Rage.Ped ped)
        {
            if (ped != null)
            {
                ReadField("ped.position_final", delegate
                {
                    WorldPosition v = ped.Position;
                    return FormatVector(v.X, v.Y, v.Z);
                });
            }
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "world-fixture done ticks={0}",
                _ticks.ToString(CultureInfo.InvariantCulture)));
        }

        // ------------------------------------------------------------------
        // Logging helpers
        // ------------------------------------------------------------------

        private void ReadField(string tag, Func<string> reader)
        {
            try
            {
                TryLog("world-fixture read " + tag + " status=0 value=" + reader());
            }
            catch (NativeCallException ex)
            {
                TryLog("world-fixture read " + tag + " status="
                    + ((int)ex.Status).ToString(CultureInfo.InvariantCulture));
            }
            catch (Exception ex)
            {
                TryLog("world-fixture read " + tag + " status=-5 error=" + ex.GetType().Name);
            }
        }

        private void LogMutateStatus(string tag, NativeCallStatus status)
        {
            LogStatus("mutate " + tag, status);
        }

        private void LogStatus(string tag, NativeCallStatus status)
        {
            TryLog("world-fixture " + tag + " status="
                + ((int)status).ToString(CultureInfo.InvariantCulture));
        }

        private static EntitySnapshotV1 EmptySnapshot()
        {
            return new EntitySnapshotV1(0, 0, NativeCallStatus.Unsupported);
        }

        private static string FormatSnapshot(EntitySnapshotV1 snapshot)
        {
            return string.Format(
                CultureInfo.InvariantCulture,
                "status={0} generation={1} issuance={2} kind={3} model={4} pos={5} heading={6}",
                ((int)snapshot.Status).ToString(CultureInfo.InvariantCulture),
                snapshot.EntityGeneration.ToString(CultureInfo.InvariantCulture),
                snapshot.EntityIssuance.ToString(CultureInfo.InvariantCulture),
                snapshot.Kind.ToString(),
                FormatModel(snapshot.ModelKey),
                FormatVector(snapshot.Position.X, snapshot.Position.Y, snapshot.Position.Z),
                FormatFloat(snapshot.HeadingDegrees));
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

        private void TryLog(string message)
        {
            try
            {
                ILogSinkV1 log = _contract != null ? _contract.LogSink
                    : (_pluginContext != null ? _pluginContext.Log : null);
                if (log != null)
                {
                    log.Write(message);
                }
            }
            catch (Exception)
            {
            }
        }
    }
}
