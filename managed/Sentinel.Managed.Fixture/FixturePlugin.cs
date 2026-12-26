using System;
using System.Collections.Generic;
using System.Globalization;
using System.Threading;
using Sentinel;
using Sentinel.Managed.Contract;

[assembly: SentinelPlugin("Sentinel.Managed.Fixture", Version = "0.1.0")]
[assembly: Rage.Attributes.Plugin("Sentinel.Managed.Fixture")]

namespace Sentinel.Managed.Fixture
{
    /// <summary>
    /// Synthetic test plugin for the managed bridge. Every tick
    /// increments a counter, reads the Game values and logs one line.
    /// Tick.Flags select the fault behaviours under test:
    /// 1 throws, 2 blocks on a static latch until Release() is
    /// called, 4 arms a throw from OnUnload, 8 writes a malformed
    /// log message (unpaired surrogate, oversized).
    ///
    /// World scenarios (Phase D, public Sentinel.PluginContext.World
    /// and .Native facades only) use flags 16..4194304. Each submits one copied
    /// operation on its initiation tick, retains the request, and
    /// polls it once on later ticks until a terminal snapshot; it
    /// never blocks or resubmits a pending request. Adversarial spawn
    /// scenarios add flags 131072 (log-only negative control), 262144 /
    /// 524288 (cancel/timeout after creator receipt; cancel also needs
    /// action bit 8388608 and >=3 polls), 1048576 / 2097152 (staged or
    /// closing host delete; staged deletes execute only on action bit
    /// 16777216), and 4194304 (hostile native callback output). The runner checks
    /// logs together with independent native counters and registry copies.
    /// The synthetic model keys below are fixture-owned constants:
    /// model request/readiness and spawn operations retain these keys;
    /// the runner configures synthetic delays and failure outcomes for
    /// each case. DeleteEntity is public via World.DeleteEntity
    /// (flag 4096); ReleaseModel is reachable only as a copied
    /// NativeCall through the Native facade (flag 65536, fake-local).
    /// </summary>
    public sealed class FixturePlugin : Rage.Plugin
    {
        private const uint FlagThrowTick = 1;
        private const uint FlagBlockTick = 2;
        private const uint FlagCleanupThrow = 4;
        private const uint FlagMalformedLog = 8;
        private const uint FlagWorldModel = 16;
        private const uint FlagWorldSpawnPed = 32;
        private const uint FlagWorldSpawnVehicle = 64;
        private const uint FlagWorldSpawnTimeout = 128;
        private const uint FlagWorldSpawnCancel = 256;
        private const uint FlagWorldSpawnFailure = 512;
        private const uint FlagWorldInvalidArgs = 1024;
        private const uint FlagWorldNoService = 2048;
        private const uint FlagWorldDeleteEntity = 4096;
        private const uint FlagWorldFakeLifecycle = 8192;
        private const uint FlagWorldFakeCancel = 16384;
        private const uint FlagWorldFakeMalformed = 32768;
        private const uint FlagWorldNativeFake = 65536;
        private const uint FlagWorldLogOnlySpawnPed = 131072;
        private const uint FlagWorldSpawnCancelAfterReceipt = 262144;
        private const uint FlagWorldSpawnTimeoutAfterReceipt = 524288;
        private const uint FlagWorldSpawnDeleteFailed = 1048576;
        private const uint FlagWorldSpawnClosingDelete = 2097152;
        private const uint FlagWorldNativeHostile = 4194304;
        // Action modifier only (never a scenario by itself): the runner
        // adds this bit once native stats prove the creator receipt exists;
        // only then may the cancel-after-receipt scenario cancel.
        private const uint FlagWorldCancelAfterReceiptAction = 8388608;
        // Action modifier only: permits the staged delete (flags 4096 /
        // 1048576) to run on a later tick, after the runner has asserted
        // exactly one live native entity from its own stats.
        private const uint FlagWorldDeleteAction = 16777216;
        private const uint FlagWorldAny = FlagWorldModel | FlagWorldSpawnPed
            | FlagWorldSpawnVehicle | FlagWorldSpawnTimeout | FlagWorldSpawnCancel
            | FlagWorldSpawnFailure | FlagWorldInvalidArgs | FlagWorldNoService
            | FlagWorldDeleteEntity | FlagWorldFakeLifecycle
            | FlagWorldFakeCancel | FlagWorldFakeMalformed | FlagWorldNativeFake
            | FlagWorldLogOnlySpawnPed | FlagWorldSpawnCancelAfterReceipt
            | FlagWorldSpawnTimeoutAfterReceipt | FlagWorldSpawnDeleteFailed
            | FlagWorldSpawnClosingDelete | FlagWorldNativeHostile;

        // Fixture-owned synthetic model keys, one per scenario. They are
        // opaque identifiers, never dereferenced.
        private const ulong ModelKeyReady = 0x1111111111111111UL;
        private const ulong ModelKeySpawnPed = 0x2222222222222222UL;
        private const ulong ModelKeySpawnVehicle = 0x3333333333333333UL;
        private const ulong ModelKeySpawnTimeout = 0x4444444444444444UL;
        private const ulong ModelKeySpawnCancel = 0x5555555555555555UL;
        private const ulong ModelKeySpawnFailure = 0x6666666666666666UL;
        private const ulong ModelKeyDeleteSpawn = 0x7777777777777777UL;
        private const ulong ModelKeySpawnCancelAfterReceipt = 0x8888888888888888UL;
        private const ulong ModelKeySpawnTimeoutAfterReceipt = 0x9999999999999999UL;
        private const ulong ModelKeySpawnDeleteFailed = 0xAAAAAAAAAAAAAAAAUL;
        private const ulong ModelKeySpawnClosingDelete = 0xBBBBBBBBBBBBBBBBUL;
        private const ulong ModelKeyNativeHostile = 0xCCCCCCCCCCCCCCCCUL;
        private const ulong ModelKeyClosingSubmit = 0xDDDDDDDDDDDDDDDDUL;

        // The deadline starts at submission. The runner first proves a native
        // receipt and creator start, then expires wall time without advancing
        // the synthetic creator clock. Model acquisition alone sets Started.
        private const uint TimeoutAfterReceiptMilliseconds = 2000;

        private const int MaxWorldPolls = 40;
        // Keep terminal snapshots across the runner's explicit late completion.
        private const int MaxTerminalRepeatPolls = 18;

        private static readonly ManualResetEvent BlockLatch = new ManualResetEvent(false);
        private static long _tickCountStatic;
        private static long _cleanupAttemptCountStatic;

        private PluginContext _context;
        private ulong _tickCount;
        private ulong _cleanupAttempts;
        private bool _throwOnUnload;
        private ModelRequest _pendingModel;
        private SpawnRequest _pendingSpawn;
        private string _pendingTag;
        private int _pendingPolls;
        // One world scenario per instance: repeated scenario-flag ticks
        // after completion must not resubmit.
        private bool _worldScenarioStarted;
        // Retained-terminals (cancel/timeout-after-receipt, hostile): the
        // first terminal snapshot plus post-terminal repeat poll count.
        private bool _afterReceiptActionDone;
        private bool _terminalDoneLogged;
        private int _terminalPolls;
        private RequestState _terminalState0;
        private int _terminalStatus0;
        private bool _terminalMayHaveStarted0;
        private bool _terminalEntityValid0;
        // Host-backed entity retained for an OnUnload closing delete
        // (failed-delete and closing-delete scenarios only).
        private EntityRef _retainedEntity;
        private bool _hasRetainedEntity;
        private string _retainedTag;
        private bool _deleteReadyLogged;
        // Scenario tag for the OnUnload closing-submit probe (cancel /
        // timeout after receipt, failed host delete only).
        private string _closingSubmitTag;

        public FixturePlugin()
        {
        }

        /// <summary>Total ticks seen by any instance in this AppDomain.</summary>
        public static ulong TickCount
        {
            get { return (ulong)Interlocked.Read(ref _tickCountStatic); }
        }

        /// <summary>Total OnUnload calls seen in this AppDomain.</summary>
        public static ulong CleanupAttemptCount
        {
            get { return (ulong)Interlocked.Read(ref _cleanupAttemptCountStatic); }
        }

        /// <summary>Releases a tick blocked by flag 2.</summary>
        public static void Release()
        {
            BlockLatch.Set();
        }

        public override void OnLoad(PluginContext context)
        {
            _context = context;
            int contractVersion = context != null ? context.ContractVersion : 0;
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture load contract={0}",
                contractVersion));
        }

        public override StepResult OnTick(Tick tick)
        {
            _tickCount++;
            ulong count = _tickCount;
            Interlocked.Increment(ref _tickCountStatic);

            if ((tick.Flags & FlagCleanupThrow) != 0)
            {
                _throwOnUnload = true;
            }

            ulong time = 0;
            ulong frameCount = 0;
            double frameTime = 0;
            if (_context != null && _context.Game != null)
            {
                time = _context.Game.Time;
                frameCount = _context.Game.FrameCount;
                frameTime = _context.Game.FrameTime;
            }

            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture tick index={0} count={1} delta={2} flags={3} time={4} frameCount={5} frameTime={6}",
                tick.Index,
                count,
                tick.DeltaSeconds.ToString("R", CultureInfo.InvariantCulture),
                tick.Flags,
                time,
                frameCount,
                frameTime.ToString("R", CultureInfo.InvariantCulture)));

            StepWorld(tick);

            if ((tick.Flags & FlagBlockTick) != 0)
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture tick blocked index={0} count={1}",
                    tick.Index,
                    count));
                BlockLatch.WaitOne();
                BlockLatch.Reset();
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture tick released index={0} count={1}",
                    tick.Index,
                    count));
            }

            if ((tick.Flags & FlagMalformedLog) != 0)
            {
                TryLog(BuildMalformedLogMessage());
            }

            if ((tick.Flags & FlagThrowTick) != 0)
            {
                throw new InvalidOperationException("fixture tick throw");
            }

            return StepResult.YieldNextTick(count);
        }

        public override void OnUnload()
        {
            _cleanupAttempts++;
            ulong cleanupAttempts = _cleanupAttempts;
            Interlocked.Increment(ref _cleanupAttemptCountStatic);

            try
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture unload count={0} cleanup={1}",
                    _tickCount,
                    cleanupAttempts));
            }
            catch (Exception)
            {
                // A failing log sink must not mask the cleanup outcome.
            }

            if (_pendingModel != null || _pendingSpawn != null)
            {
                // The host retains completion/cleanup obligations for an
                // unfinished request; the copied snapshot cannot release them.
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture world unload_pending tag={0} polls={1}",
                    _pendingTag,
                    _pendingPolls));
            }

            if (_hasRetainedEntity)
            {
                // Admission is already closed here (BeginClose precedes child
                // cleanup): the public delete must be rejected, never succeed.
                NativeCallStatus closingStatus;
                try
                {
                    closingStatus = _context != null && _context.World != null
                        ? _context.World.DeleteEntity(_retainedEntity)
                        : NativeCallStatus.Unsupported;
                }
                catch (Exception)
                {
                    closingStatus = NativeCallStatus.Fault;
                }
                if (_retainedTag == "delete_entity" || _retainedTag == "delete_failed")
                {
                    TryLog(string.Format(
                        CultureInfo.InvariantCulture,
                        "fixture world delete closing status={0} entityValid={1}",
                        (int)closingStatus,
                        _retainedEntity.IsValid));
                }
                else
                {
                    TryLog(string.Format(
                        CultureInfo.InvariantCulture,
                        "fixture world {0} closing_delete status={1} entityValid={2}",
                        _retainedTag,
                        (int)closingStatus,
                        _retainedEntity.IsValid));
                }
                _hasRetainedEntity = false;
                _retainedEntity = EntityRef.Empty;
                _retainedTag = null;
            }

            if (_closingSubmitTag != null)
            {
                // Closing-admission submit probe: a fresh public spawn after
                // cancel/timeout/failed-delete must be rejected (BadState)
                // because admission closed before child cleanup began.
                RequestState closingState = RequestState.Failed;
                NativeCallStatus closingSubmitStatus = NativeCallStatus.Fault;
                bool closingMayHaveStarted = true;
                bool closingEntityValid = false;
                try
                {
                    if (_context != null && _context.World != null)
                    {
                        SpawnRequest closing = _context.World.SpawnPed(
                            new ModelKey(ModelKeyClosingSubmit),
                            new WorldPosition(1.5f, 2.5f, 3.5f), 90f);
                        closingState = closing.State;
                        closingSubmitStatus = closing.Status;
                        closingMayHaveStarted = closing.MayHaveStarted;
                        EntityRef closingEntity;
                        bool closingHas = closing.TryGetEntity(out closingEntity);
                        closingEntityValid = closingHas && closingEntity.IsValid;
                    }
                    else
                    {
                        closingSubmitStatus = NativeCallStatus.Unsupported;
                        closingMayHaveStarted = false;
                    }
                }
                catch (Exception)
                {
                    closingState = RequestState.Failed;
                    closingSubmitStatus = NativeCallStatus.Fault;
                    closingEntityValid = false;
                }
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture world {0} closing_submit state={1} status={2} mayHaveStarted={3} entityValid={4}",
                    _closingSubmitTag,
                    closingState,
                    (int)closingSubmitStatus,
                    closingMayHaveStarted,
                    closingEntityValid));
                _closingSubmitTag = null;
            }

            if (_throwOnUnload)
            {
                throw new InvalidOperationException("fixture cleanup throw");
            }
        }

        // ------------------------------------------------------------------
        // World scenarios. Runs only when a pending request exists or a
        // world flag bit is set, so all pre-existing flag behaviour and
        // log lines are unchanged.
        // ------------------------------------------------------------------

        private void StepWorld(Tick tick)
        {
            if (_pendingModel != null || _pendingSpawn != null)
            {
                PollPending(tick);
                return;
            }
            if ((tick.Flags & FlagWorldAny) == 0 || _worldScenarioStarted)
            {
                return;
            }
            _worldScenarioStarted = true;

            if ((tick.Flags & FlagWorldModel) != 0)
            {
                StartModel();
            }
            else if ((tick.Flags & FlagWorldSpawnPed) != 0)
            {
                StartSpawn("spawn_ped", ModelKeySpawnPed, false, World.DefaultTimeoutMilliseconds);
            }
            else if ((tick.Flags & FlagWorldSpawnVehicle) != 0)
            {
                StartSpawn("spawn_vehicle", ModelKeySpawnVehicle, true, World.DefaultTimeoutMilliseconds);
            }
            else if ((tick.Flags & FlagWorldSpawnTimeout) != 0)
            {
                StartSpawn("spawn_timeout", ModelKeySpawnTimeout, false, 1);
            }
            else if ((tick.Flags & FlagWorldSpawnCancel) != 0)
            {
                RunSpawnCancel();
            }
            else if ((tick.Flags & FlagWorldSpawnFailure) != 0)
            {
                StartSpawn("spawn_failure", ModelKeySpawnFailure, false, World.DefaultTimeoutMilliseconds);
            }
            else if ((tick.Flags & FlagWorldInvalidArgs) != 0)
            {
                RunInvalidArgs();
            }
            else if ((tick.Flags & FlagWorldNoService) != 0)
            {
                RunNoService();
            }
            else if ((tick.Flags & FlagWorldDeleteEntity) != 0)
            {
                RunDeleteEntity();
            }
            else if ((tick.Flags & FlagWorldFakeLifecycle) != 0)
            {
                RunFakeLifecycle();
            }
            else if ((tick.Flags & FlagWorldFakeCancel) != 0)
            {
                RunFakeCancel();
            }
            else if ((tick.Flags & FlagWorldFakeMalformed) != 0)
            {
                RunFakeMalformed();
            }
            else if ((tick.Flags & FlagWorldNativeFake) != 0)
            {
                RunNativeFake();
            }
            else if ((tick.Flags & FlagWorldLogOnlySpawnPed) != 0)
            {
                RunLogOnlySpawnPed();
            }
            else if ((tick.Flags & FlagWorldSpawnCancelAfterReceipt) != 0)
            {
                StartSpawn("spawn_cancel_after_receipt", ModelKeySpawnCancelAfterReceipt,
                    false, World.DefaultTimeoutMilliseconds);
            }
            else if ((tick.Flags & FlagWorldSpawnTimeoutAfterReceipt) != 0)
            {
                StartSpawn("spawn_timeout_after_receipt", ModelKeySpawnTimeoutAfterReceipt,
                    false, TimeoutAfterReceiptMilliseconds);
            }
            else if ((tick.Flags & FlagWorldSpawnDeleteFailed) != 0)
            {
                StartSpawn("delete_failed", ModelKeySpawnDeleteFailed,
                    false, World.DefaultTimeoutMilliseconds);
            }
            else if ((tick.Flags & FlagWorldSpawnClosingDelete) != 0)
            {
                StartSpawn("spawn_closing_delete", ModelKeySpawnClosingDelete,
                    false, World.DefaultTimeoutMilliseconds);
            }
            else if ((tick.Flags & FlagWorldNativeHostile) != 0)
            {
                StartSpawn("native_hostile", ModelKeyNativeHostile,
                    false, World.DefaultTimeoutMilliseconds);
            }
        }

        private void StartModel()
        {
            World world = WorldOrNull("model");
            if (world == null)
            {
                return;
            }

            ModelReadiness before = world.GetModelReadiness(new ModelKey(ModelKeyReady));
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world model readiness_before ready={0} status={1}",
                before.IsReady,
                (int)before.Status));

            ModelRequest request = world.RequestModel(new ModelKey(ModelKeyReady));
            LogRequest("model", "submit", request);
            if (request.IsTerminal)
            {
                FinishModel(request);
            }
            else
            {
                _pendingModel = request;
                _pendingTag = "model";
                _pendingPolls = 0;
            }
        }

        private void StartSpawn(string tag, ulong modelKey, bool vehicle, uint timeoutMilliseconds)
        {
            World world = WorldOrNull(tag);
            if (world == null)
            {
                return;
            }

            SpawnRequest request = SubmitSpawn(world, modelKey, vehicle, timeoutMilliseconds);
            LogRequest(tag, "submit", request);
            if (request.IsTerminal)
            {
                if (tag == "delete_entity" || tag == "delete_failed")
                {
                    _pendingSpawn = request;
                    _pendingTag = tag;
                    _pendingPolls = 0;
                    HandleStagedDelete(tag, request, 0);
                }
                else if (tag == "spawn_closing_delete")
                {
                    FinishRetainedSpawn(tag, request);
                }
                else if (IsRetainedTerminalTag(tag))
                {
                    _pendingSpawn = request;
                    _pendingTag = tag;
                    _pendingPolls = 0;
                    _terminalPolls = 0;
                    HandleRetainedTerminal(tag, request);
                }
                else
                {
                    FinishSpawn(tag, request);
                }
            }
            else
            {
                _pendingSpawn = request;
                _pendingTag = tag;
                _pendingPolls = 0;
            }
        }

        private void RunSpawnCancel()
        {
            World world = WorldOrNull("spawn_cancel");
            if (world == null)
            {
                return;
            }

            SpawnRequest request = SubmitSpawn(
                world, ModelKeySpawnCancel, false, World.DefaultTimeoutMilliseconds);
            LogRequest("spawn_cancel", "submit", request);

            RequestState cancelled = request.Cancel();
            EntityRef entity;
            bool hasEntity = request.TryGetEntity(out entity);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world spawn_cancel cancel state={0} status={1} mayHaveStarted={2} entityValid={3}",
                cancelled,
                (int)request.Status,
                request.MayHaveStarted,
                hasEntity && entity.IsValid));

            RequestState polled = request.Poll();
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world spawn_cancel poll_after state={0} status={1}",
                polled,
                (int)request.Status));
        }

        private void RunInvalidArgs()
        {
            World world = WorldOrNull("invalid");
            if (world == null)
            {
                return;
            }

            ModelKey ready = new ModelKey(ModelKeyReady);
            WorldPosition position = new WorldPosition(1.5f, 2.5f, 3.5f);

            LogRequest("invalid zero_model", null, world.RequestModel(new ModelKey(0)));

            ModelReadiness readiness = world.GetModelReadiness(new ModelKey(0));
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world invalid zero_readiness ready={0} status={1}",
                readiness.IsReady,
                (int)readiness.Status));

            LogRequest("invalid nan_position", null,
                world.SpawnPed(ready, new WorldPosition(float.NaN, 0f, 0f), 0f));
            LogRequest("invalid nan_heading", null,
                world.SpawnPed(ready, position, float.NaN));
            LogRequest("invalid timeout_zero", null,
                world.SpawnPed(ready, position, 0f, 0));
            // 60001 = World.MaximumTimeoutMilliseconds (60000) + 1.
            LogRequest("invalid timeout_over", null,
                world.SpawnPed(ready, position, 0f, 60001u));
        }

        private void RunNoService()
        {
            // A locally built context with no world service: the facade must
            // answer Failed/Unsupported without contacting any backend.
            PluginContext local = new PluginContext(null, null);
            World world = local.World;

            ModelRequest model = world.RequestModel(new ModelKey(ModelKeyReady));
            LogRequest("no_service model", null, model);

            ModelReadiness readiness = world.GetModelReadiness(new ModelKey(ModelKeyReady));
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world no_service readiness ready={0} status={1}",
                readiness.IsReady,
                (int)readiness.Status));

            LogRequest("no_service spawn_ped", null, SubmitSpawn(
                world, ModelKeySpawnPed, false, World.DefaultTimeoutMilliseconds));
            LogRequest("no_service spawn_vehicle", null, SubmitSpawn(
                world, ModelKeySpawnVehicle, true, World.DefaultTimeoutMilliseconds));

            RequestState polled = model.Poll();
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world no_service model_poll state={0} status={1}",
                polled,
                (int)model.Status));
        }

        private void RunLogOnlySpawnPed()
        {
            // Negative control for the runner oracle: emits the same
            // spawn_ped submit/poll/done Ready log shape as a real spawn
            // WITHOUT touching _context.World (no service call at all), so
            // a log-only acceptance check passes here and a stats-based
            // oracle (creator starts / created entities) must fail.
            TryLog("fixture world spawn_ped submit state=Requested status=0 mayHaveStarted=False");
            TryLog("fixture world spawn_ped poll state=Pending status=0 mayHaveStarted=True");
            TryLog("fixture world spawn_ped poll state=Pending status=0 mayHaveStarted=True");
            TryLog("fixture world spawn_ped done state=Ready status=0 mayHaveStarted=True entityValid=True");
        }

        private void RunDeleteEntity()
        {
            // Staged live delete (4096): submit/poll a host-backed spawn on
            // the actual _context.World and retain its EntityRef. Nothing is
            // deleted until the runner's delete-action tick, so the runner
            // can assert exactly one live native entity (kind/model/copied
            // placement/creator) from its own stats before the action.
            World world = WorldOrNull("delete");
            if (world == null)
            {
                return;
            }
            StartSpawn("delete_entity", ModelKeyDeleteSpawn, false, World.DefaultTimeoutMilliseconds);
        }

        private void HandleStagedDelete(string tag, SpawnRequest request, uint tickFlags)
        {
            // Shared staged finish for delete_entity (4096, successful
            // action) and delete_failed (1048576, injected host failure):
            // first terminal observation retains the EntityRef and logs the
            // ready line; the delete itself waits for FlagWorldDeleteAction
            // on a later tick while the request stays pending.
            EntityRef entity;
            bool hasEntity = request.TryGetEntity(out entity);
            bool valid = hasEntity && entity.IsValid;

            if (!_deleteReadyLogged)
            {
                _deleteReadyLogged = true;
                if (valid && request.State == RequestState.Ready)
                {
                    _retainedEntity = entity;
                    _hasRetainedEntity = true;
                    _retainedTag = tag;
                    if (tag == "delete_failed")
                    {
                        _closingSubmitTag = tag;
                    }
                }
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture world delete ready state={0} status={1} mayHaveStarted={2} entityValid={3}",
                    request.State,
                    (int)request.Status,
                    request.MayHaveStarted,
                    valid));
                if (!valid || request.State != RequestState.Ready)
                {
                    _pendingSpawn = null;
                    _pendingTag = null;
                    _pendingPolls = 0;
                    _deleteReadyLogged = false;
                }
                return;
            }

            if ((tickFlags & FlagWorldDeleteAction) == 0)
            {
                return;
            }

            PerformDeleteAction(tag, request, entity, valid);
            _pendingSpawn = null;
            _pendingTag = null;
            _pendingPolls = 0;
            _deleteReadyLogged = false;
        }

        private void PerformDeleteAction(string tag, SpawnRequest request, EntityRef entity, bool valid)
        {
            World world = _context != null ? _context.World : null;
            if (!valid || world == null)
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture world delete live_skip state={0} status={1} entityValid={2}",
                    request.State,
                    (int)request.Status,
                    valid));
                return;
            }

            if (tag == "delete_failed")
            {
                // Injected host delete failure: expect Fault/-5. The entity
                // stays retained (_hasRetainedEntity) for the OnUnload
                // closing delete; a surprise Ok is logged as-is.
                NativeCallStatus failedStatus = world.DeleteEntity(entity);
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture world delete live_failed status={0} entityValid={1} retained={2}",
                    (int)failedStatus,
                    valid,
                    _hasRetainedEntity));
                return;
            }

            // Successful-action guards, in order: empty, invalid deadline,
            // no-service, live ok, replay, foreign.
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world delete empty status={0}",
                (int)world.DeleteEntity(EntityRef.Empty)));
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world delete empty_timeout status={0}",
                (int)world.DeleteEntity(EntityRef.Empty, 0)));
            NativeCallStatus badTimeout = world.DeleteEntity(entity, 0);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world delete live_invalid_timeout status={0} entityValid={1}",
                (int)badTimeout,
                valid));
            PluginContext noService = new PluginContext(null, null);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world delete no_service status={0}",
                (int)noService.World.DeleteEntity(entity)));

            // Public deletion of the host-backed entity, then replay: the
            // facade tombstones the Ok issuance, so the replay is
            // StaleRequest (-17) without further backend contact. The stale
            // ref stays in _retainedEntity for the OnUnload closing probe.
            NativeCallStatus okStatus = world.DeleteEntity(entity);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world delete live_ok status={0} entityValid={1}",
                (int)okStatus,
                valid));
            NativeCallStatus replayStatus = world.DeleteEntity(entity);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world delete live_replay status={0} entityValid={1}",
                (int)replayStatus,
                valid));

            // Foreign identity via the public contract only: an EntityRef
            // issued by a different (fake) world service carries a foreign
            // generation AND issuance (logged from the fake's own fields);
            // the live service must reject it as StaleRequest. A
            // matching-generation/foreign-issuance forgery is not feasible
            // through the public API: the live generation is never exposed,
            // EntityRef has no public constructor or numeric accessor, and
            // reflection is not used here.
            EntityRef foreign;
            ulong foreignGeneration;
            ulong foreignIssuance;
            bool hasForeign = TryMakeForeignEntity(out foreign,
                out foreignGeneration, out foreignIssuance);
            if (hasForeign)
            {
                NativeCallStatus foreignStatus = world.DeleteEntity(foreign);
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture world delete live_foreign status={0} entityValid={1} foreignGeneration={2} foreignIssuance={3}",
                    (int)foreignStatus,
                    foreign.IsValid,
                    foreignGeneration,
                    foreignIssuance));
            }
            else
            {
                TryLog("fixture world delete live_foreign status=-6 entityValid=False foreignGeneration=0 foreignIssuance=0");
            }
            TryLog("fixture world delete foreign_identity_only available=False reason=no_public_entityref_constructor_or_generation_accessor");

            RunDeleteFakeCompanion();
        }

        private bool TryMakeForeignEntity(out EntityRef entity,
            out ulong foreignGeneration, out ulong foreignIssuance)
        {
            FakeWorldService fake = new FakeWorldService();
            PluginContext local = FakeContext(fake);
            SpawnRequest spawn = local.World.SpawnPed(
                new ModelKey(ModelKeyReady), new WorldPosition(1.5f, 2.5f, 3.5f), 90f);
            spawn.Poll();
            spawn.Poll();
            foreignGeneration = fake.LastIssuedEntityGeneration;
            foreignIssuance = fake.LastIssuedEntityIssuance;
            return spawn.TryGetEntity(out entity);
        }

        private void RunDeleteFakeCompanion()
        {
            // Pre-existing fake lifecycle companion, preserved verbatim:
            // a valid issued entity against a null-service context is
            // Unsupported; against the fake it deletes the issued pair
            // exactly once (Ok), a replay is StaleRequest (-17), and an
            // invalid deadline adds no further delete call.
            FakeWorldService fake = new FakeWorldService();
            PluginContext local = FakeContext(fake);
            SpawnRequest spawn = local.World.SpawnPed(
                new ModelKey(ModelKeyReady), new WorldPosition(1.5f, 2.5f, 3.5f), 90f);
            spawn.Poll();
            spawn.Poll();
            EntityRef entity;
            bool hasEntity = spawn.TryGetEntity(out entity);

            PluginContext noService = new PluginContext(null, null);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world delete no_service status={0}",
                (int)noService.World.DeleteEntity(entity)));

            NativeCallStatus okStatus = local.World.DeleteEntity(entity);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world delete ok status={0} hasEntity={1} pairMatchesIssued={2} deleteCalls={3}",
                (int)okStatus,
                hasEntity,
                fake.LastDeleteMatchesIssued,
                fake.DeleteCalls));

            NativeCallStatus replayStatus = local.World.DeleteEntity(entity);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world delete replay status={0} deleteCalls={1}",
                (int)replayStatus,
                fake.DeleteCalls));

            NativeCallStatus timeoutStatus = local.World.DeleteEntity(entity, 0);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world delete invalid_timeout status={0} deleteCalls={1}",
                (int)timeoutStatus,
                fake.DeleteCalls));
        }

        private void FinishRetainedSpawn(string tag, SpawnRequest request)
        {
            // Finish for spawn_closing_delete (2097152) only: no in-tick
            // delete; the entity is retained purely for the OnUnload
            // closing-admission rejection. Staged deletes (delete_entity /
            // delete_failed) go through HandleStagedDelete instead.
            LogSpawnDone(tag, request);
            _pendingTag = null;
            _pendingPolls = 0;

            EntityRef entity;
            bool hasEntity = request.TryGetEntity(out entity);
            bool valid = hasEntity && entity.IsValid;
            if (valid)
            {
                _retainedEntity = entity;
                _hasRetainedEntity = true;
                _retainedTag = tag;
            }

            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world spawn_closing_delete retained entityValid={0} retained={1}",
                valid,
                _hasRetainedEntity));
        }

        private static bool IsRetainedTerminalTag(string tag)
        {
            return tag == "spawn_cancel_after_receipt"
                || tag == "spawn_timeout_after_receipt"
                || tag == "native_hostile";
        }

        private void HandleRetainedTerminal(string tag, SpawnRequest request)
        {
            // First terminal observation: log the done line once and keep
            // the request pending so later ticks re-poll it (facade serves
            // the cached terminal snapshot; no entity may appear and
            // MayHaveStarted must never regress) after any late native
            // completion. Repeats are bounded, then the request is dropped.
            if (!_terminalDoneLogged)
            {
                EntityRef entity;
                bool hasEntity = request.TryGetEntity(out entity);
                _terminalState0 = request.State;
                _terminalStatus0 = (int)request.Status;
                _terminalMayHaveStarted0 = request.MayHaveStarted;
                _terminalEntityValid0 = hasEntity && entity.IsValid;
                _terminalDoneLogged = true;
                _terminalPolls = 0;
                if (tag == "spawn_cancel_after_receipt" || tag == "spawn_timeout_after_receipt")
                {
                    _closingSubmitTag = tag;
                }
                LogSpawnDone(tag, request);
                return;
            }

            _terminalPolls++;
            EntityRef repeatEntity;
            bool repeatHas = request.TryGetEntity(out repeatEntity);
            bool repeatValid = repeatHas && repeatEntity.IsValid;
            bool stable = request.State == _terminalState0
                && (int)request.Status == _terminalStatus0
                && request.MayHaveStarted == _terminalMayHaveStarted0
                && repeatValid == _terminalEntityValid0;
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world {0} repeat_terminal poll={1} state={2} status={3} mayHaveStarted={4} entityValid={5} stable={6}",
                tag,
                _terminalPolls,
                request.State,
                (int)request.Status,
                request.MayHaveStarted,
                repeatValid,
                stable));

            if (_terminalPolls >= MaxTerminalRepeatPolls)
            {
                _pendingSpawn = null;
                _pendingTag = null;
                _pendingPolls = 0;
                _terminalPolls = 0;
                _terminalDoneLogged = false;
                _afterReceiptActionDone = false;
            }
        }

        private void RunNativeFake()
        {
            // Copied-native facade behaviour against a local fake
            // INativeCallServiceV1: inline arguments reach the service
            // bit-for-bit, a valid Ok publishes declared returns with
            // unused slots zero, a failure preserves caller return
            // canaries, a malformed response becomes BadState preserving
            // returns, an unknown id is forwarded to the service, and
            // facade-defined validation rejects before any service call.
            // Records are copied values only; no slot carries an address.
            FakeNativeCallService fake = new FakeNativeCallService();
            PluginContext local = new PluginContext(null, null, null, fake);

            NativeCallV1 request = new NativeCallV1(NativeId.CreatePedFromModelAsync, 13, 1, 5000);
            request.Arguments.Slot00 = ulong.MaxValue;
            request.Arguments.Slot01 = 0x8000000000000000UL;
            request.Arguments.Slot12 = 0x0123456789ABCDEFUL;
            request.Returns.Slot00 = 0xC0FFEE00C0FFEE00UL;
            NativeCallV1 response = local.Native.Call(request);
            bool preserved = fake.LastRequest.NativeId == request.NativeId
                && fake.LastRequest.ArgumentCount == request.ArgumentCount
                && fake.LastRequest.ReturnCount == request.ReturnCount
                && fake.LastRequest.TimeoutMilliseconds == request.TimeoutMilliseconds
                && fake.LastRequest.Size == request.Size
                && fake.LastRequest.Version == request.Version
                && fake.LastRequest.Arguments.Slot00 == request.Arguments.Slot00
                && fake.LastRequest.Arguments.Slot01 == request.Arguments.Slot01
                && fake.LastRequest.Arguments.Slot12 == request.Arguments.Slot12;
            bool unusedReturnsZero = response.Returns.Slot01 == 0
                && response.Returns.Slot02 == 0
                && response.Returns.Slot03 == 0
                && response.Returns.Slot04 == 0
                && response.Returns.Slot05 == 0
                && response.Returns.Slot06 == 0
                && response.Returns.Slot07 == 0;
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world native_fake valid status={0} nativeId={1} arg0={2} arg1={3} arg12={4} preserved={5} return0={6} unusedReturnsZero={7}",
                response.Status,
                response.NativeId,
                fake.LastRequest.Arguments.Slot00.ToString("X16", CultureInfo.InvariantCulture),
                fake.LastRequest.Arguments.Slot01.ToString("X16", CultureInfo.InvariantCulture),
                fake.LastRequest.Arguments.Slot12.ToString("X16", CultureInfo.InvariantCulture),
                preserved,
                response.Returns.Slot00.ToString("X16", CultureInfo.InvariantCulture),
                unusedReturnsZero));

            fake.Mode = "fault";
            NativeCallV1 faultRequest = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 2500);
            faultRequest.Arguments.Slot00 = 0x1111111111111111UL;
            faultRequest.Returns.Slot00 = 0xCA11CA11CA11CA11UL;
            faultRequest.Returns.Slot03 = 0xFEEDFACE12345678UL;
            NativeCallV1 faultResponse = local.Native.Call(faultRequest);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world native_fake fault status={0} startedFlag={1} canariesPreserved={2}",
                faultResponse.Status,
                faultResponse.Flags,
                faultResponse.Returns.Equals(faultRequest.Returns)));

            fake.Mode = null;
            int beforeUnknown = fake.Calls;
            NativeCallV1 unknownRequest = new NativeCallV1((NativeId)999, 0, 0, 5000);
            NativeCallV1 unknownResponse = local.Native.Call(unknownRequest);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world native_fake unknown status={0} callsDelta={1}",
                unknownResponse.Status,
                fake.Calls - beforeUnknown));

            LogNativeMalformed(local, fake, "bad_size_response", "malformed_size");
            LogNativeMalformed(local, fake, "ok_unused_nonzero", "malformed_unused");
            LogNativeMalformed(local, fake, "arg_mismatch", "malformed_args");
            fake.Mode = null;

            NativeCallV1 probe;
            probe = new NativeCallV1(NativeId.None, 0, 0, 5000);
            LogNativeInvalid(local, fake, "zero_id", probe);
            probe = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 5000);
            probe.Version = 2;
            LogNativeInvalid(local, fake, "bad_version", probe);
            probe = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 5000);
            probe.Size = 12345;
            LogNativeInvalid(local, fake, "bad_size_req", probe);
            probe = new NativeCallV1(NativeId.HasModelLoaded, 33, 1, 5000);
            LogNativeInvalid(local, fake, "arg_bounds", probe);
            probe = new NativeCallV1(NativeId.HasModelLoaded, 1, 9, 5000);
            LogNativeInvalid(local, fake, "return_bounds", probe);
            probe = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 5000);
            probe.Flags = NativeCallV1.StartedFlag;
            LogNativeInvalid(local, fake, "flags_nonzero", probe);
            probe = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 5000);
            probe.Status = 9;
            LogNativeInvalid(local, fake, "status_nonzero", probe);
            probe = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 5000);
            probe.Reserved = 1;
            LogNativeInvalid(local, fake, "reserved_nonzero", probe);
            probe = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 0);
            LogNativeInvalid(local, fake, "timeout_zero", probe);
            probe = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 60001u);
            LogNativeInvalid(local, fake, "timeout_over", probe);
            probe = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 5000);
            probe.Arguments.Slot01 = 1;
            LogNativeInvalid(local, fake, "unused_slot", probe);

            PluginContext noNative = new PluginContext(null, null, null, null);
            NativeCallV1 noServiceRequest = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 5000);
            noServiceRequest.Arguments.Slot00 = 9;
            noServiceRequest.Returns.Slot00 = 0xABCDEF0123456789UL;
            NativeCallV1 noServiceResponse = noNative.Native.Call(noServiceRequest);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world native_fake no_service status={0} returnsPreserved={1}",
                noServiceResponse.Status,
                noServiceResponse.Returns.Equals(noServiceRequest.Returns)));

            // D1 advertises a native tail. Its synchronous proxy rejects
            // synthetic ID 2 as NotFound before any host callback.
            if (_context != null && _context.Native != null)
            {
                NativeCallV1 realRequest = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 5000);
                realRequest.Arguments.Slot00 = 9;
                realRequest.Returns.Slot00 = 0xABCDEF0123456789UL;
                NativeCallV1 realResponse = _context.Native.Call(realRequest);
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture world native_fake real_context status={0} startedFlag={1} returnsPreserved={2}",
                    realResponse.Status,
                    realResponse.Flags,
                    realResponse.Returns.Equals(realRequest.Returns)));
            }

            // Throwing service: NativeCalls must not convert a service
            // exception into a typed record; it propagates (possibly
            // started, no automatic retry) after exactly one service call.
            fake.Mode = "throw";
            int beforeThrow = fake.Calls;
            bool threw = false;
            try
            {
                local.Native.Call(new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 5000));
            }
            catch (InvalidOperationException)
            {
                threw = true;
            }
            fake.Mode = null;
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world native_fake throwing_service threw={0} callsDelta={1}",
                threw,
                fake.Calls - beforeThrow));
        }

        private void LogNativeMalformed(PluginContext local, FakeNativeCallService fake,
            string mode, string tag)
        {
            fake.Mode = mode;
            NativeCallV1 request = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 1000);
            request.Arguments.Slot00 = 7;
            request.Returns.Slot00 = 0x0BAD0BAD0BAD0BADUL;
            NativeCallV1 response = local.Native.Call(request);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world native_fake {0} status={1} startedFlag={2} returnsPreserved={3}",
                tag,
                response.Status,
                response.Flags,
                response.Returns.Equals(request.Returns)));
        }

        private void LogNativeInvalid(PluginContext local, FakeNativeCallService fake,
            string tag, NativeCallV1 request)
        {
            int before = fake.Calls;
            NativeCallV1 response = local.Native.Call(request);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world native_fake invalid {0} status={1} callsDelta={2}",
                tag,
                response.Status,
                fake.Calls - before));
        }

        private void PollPending(Tick tick)
        {
            _pendingPolls++;
            if (_pendingPolls > MaxWorldPolls)
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture world {0} poll_budget_exceeded polls={1}",
                    _pendingTag,
                    _pendingPolls));
                _pendingModel = null;
                _pendingSpawn = null;
                _pendingTag = null;
                _pendingPolls = 0;
                _terminalPolls = 0;
                _terminalDoneLogged = false;
                _afterReceiptActionDone = false;
                _deleteReadyLogged = false;
                return;
            }

            if (_pendingModel != null)
            {
                _pendingModel.Poll();
                LogRequest("model", "poll", _pendingModel);
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture world model poll_ready isReady={0}",
                    _pendingModel.IsReady));
                if (_pendingModel.IsTerminal)
                {
                    ModelRequest finished = _pendingModel;
                    _pendingModel = null;
                    FinishModel(finished);
                }
                return;
            }

            _pendingSpawn.Poll();
            LogRequest(_pendingTag, "poll", _pendingSpawn);

            // Cancel-after-receipt gate: Started is already set by
            // AcquireModel, so MayHaveStarted alone is NOT a receipt proof.
            // Require (a) at least 3 pending fixture polls (tick1 =
            // Acquire+Wait, tick2 = SubmitSpawn+PollSpawn, so poll 3 is
            // unambiguously post-receipt), (b) still nonterminal, and
            // (c) the runner's action bit, sent only after native stats
            // prove the creator receipt exists. The runner independently
            // verifies retained_requests==1 and creator starts > 0 here.
            if (_pendingTag == "spawn_cancel_after_receipt"
                && !_afterReceiptActionDone
                && !_pendingSpawn.IsTerminal
                && _pendingSpawn.MayHaveStarted
                && _pendingPolls >= 3
                && (tick.Flags & FlagWorldCancelAfterReceiptAction) != 0)
            {
                _afterReceiptActionDone = true;
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture world spawn_cancel_after_receipt after_receipt polls={0} mayHaveStarted={1} terminal={2} action=True",
                    _pendingPolls,
                    _pendingSpawn.MayHaveStarted,
                    _pendingSpawn.IsTerminal));
                RequestState cancelled = _pendingSpawn.Cancel();
                EntityRef cancelEntity;
                bool cancelHas = _pendingSpawn.TryGetEntity(out cancelEntity);
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture world spawn_cancel_after_receipt cancel polls={0} state={1} status={2} mayHaveStarted={3} entityValid={4}",
                    _pendingPolls,
                    cancelled,
                    (int)_pendingSpawn.Status,
                    _pendingSpawn.MayHaveStarted,
                    cancelHas && cancelEntity.IsValid));
            }

            if (_pendingSpawn.IsTerminal)
            {
                SpawnRequest finished = _pendingSpawn;
                string tag = _pendingTag;
                if (IsRetainedTerminalTag(tag))
                {
                    HandleRetainedTerminal(tag, finished);
                }
                else if (tag == "delete_entity" || tag == "delete_failed")
                {
                    HandleStagedDelete(tag, finished, tick.Flags);
                }
                else if (tag == "spawn_closing_delete")
                {
                    _pendingSpawn = null;
                    FinishRetainedSpawn(tag, finished);
                }
                else
                {
                    _pendingSpawn = null;
                    FinishSpawn(tag, finished);
                }
            }
        }

        private void FinishModel(ModelRequest request)
        {
            World world = _context != null ? _context.World : null;
            bool readyAfter = false;
            int statusAfter = (int)NativeCallStatus.Unsupported;
            if (world != null)
            {
                ModelReadiness after = world.GetModelReadiness(new ModelKey(ModelKeyReady));
                readyAfter = after.IsReady;
                statusAfter = (int)after.Status;
            }
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world model readiness_after ready={0} status={1}",
                readyAfter,
                statusAfter));
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world model done state={0} status={1} mayHaveStarted={2} readinessReady={3}",
                request.State,
                (int)request.Status,
                request.MayHaveStarted,
                readyAfter));
            _pendingTag = null;
            _pendingPolls = 0;
        }

        private void LogSpawnDone(string tag, SpawnRequest request)
        {
            EntityRef entity;
            bool hasEntity = request.TryGetEntity(out entity);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world {0} done state={1} status={2} mayHaveStarted={3} entityValid={4}",
                tag,
                request.State,
                (int)request.Status,
                request.MayHaveStarted,
                hasEntity && entity.IsValid));
        }

        private void FinishSpawn(string tag, SpawnRequest request)
        {
            LogSpawnDone(tag, request);
            _pendingTag = null;
            _pendingPolls = 0;
        }

        private SpawnRequest SubmitSpawn(World world, ulong modelKey, bool vehicle, uint timeoutMilliseconds)
        {
            WorldPosition position = new WorldPosition(1.5f, 2.5f, 3.5f);
            if (vehicle)
            {
                return world.SpawnVehicle(new ModelKey(modelKey), position, 90f, timeoutMilliseconds);
            }
            return world.SpawnPed(new ModelKey(modelKey), position, 90f, timeoutMilliseconds);
        }

        private World WorldOrNull(string tag)
        {
            if (_context == null || _context.World == null)
            {
                TryLog(string.Format(
                    CultureInfo.InvariantCulture,
                    "fixture world {0} unavailable",
                    tag));
                return null;
            }
            return _context.World;
        }

        private void LogRequest(string tagAndPhase, string phase, WorldRequest request)
        {
            // One-shot helpers pass the full "tag phase" in tagAndPhase.
            string label = phase == null ? tagAndPhase : tagAndPhase + " " + phase;
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world {0} state={1} status={2} mayHaveStarted={3}",
                label,
                request.State,
                (int)request.Status,
                request.MayHaveStarted));
        }

        // ------------------------------------------------------------------
        // Fake-service scenarios (backend-independent). The fixture builds a
        // local PluginContext over its own IWorldServiceV1 fake, so facade
        // validation, bit preservation and malformed-response handling are
        // exercised in-process with no host backend involved.
        // ------------------------------------------------------------------

        private void RunFakeLifecycle()
        {
            FakeWorldService fake = new FakeWorldService();
            PluginContext local = FakeContext(fake);
            World world = local.World;
            ModelKey maxKey = new ModelKey(ulong.MaxValue);
            WorldPosition position = new WorldPosition(83.25f, -17.5f, 0.125f);
            float heading = 271.75f;

            // Invalid inputs must be rejected by the facade before the
            // service is ever called.
            LogRequest("fake_invalid zero_model", null, world.RequestModel(new ModelKey(0)));
            LogRequest("fake_invalid timeout_over", null, world.SpawnPed(maxKey, position, heading, 60001u));
            LogRequest("fake_invalid nan_position", null,
                world.SpawnPed(maxKey, new WorldPosition(float.NaN, 0f, 0f), heading));
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_invalid serviceCalls={0}",
                fake.TotalCalls()));

            // Model lifecycle: Requested -> Pending -> Ready.
            ModelRequest model = world.RequestModel(maxKey);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_model submit state={0} status={1} mayHaveStarted={2} model={3}",
                model.State,
                (int)model.Status,
                model.MayHaveStarted,
                fake.LastModelKey.ToString("X16", CultureInfo.InvariantCulture)));
            model.Poll();
            LogRequest("fake_model", "poll", model);
            model.Poll();
            LogRequest("fake_model", "poll", model);

            ModelReadiness readiness = world.GetModelReadiness(maxKey);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_model readiness ready={0} status={1} model={2}",
                readiness.IsReady,
                (int)readiness.Status,
                fake.LastReadinessKey.ToString("X16", CultureInfo.InvariantCulture)));
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_model done state={0} status={1} isReady={2}",
                model.State,
                (int)model.Status,
                model.IsReady));

            // Terminal Poll/Cancel are served from the facade cache: the
            // service must observe zero further calls (no retries).
            int beforeModel = fake.TotalCalls();
            model.Poll();
            model.Cancel();
            int deltaModel = fake.TotalCalls() - beforeModel;
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_model terminal serviceDelta={0} noRetry={1}",
                deltaModel,
                deltaModel == 0 && model.State == RequestState.Ready));

            // Spawn lifecycle with bit preservation into the service.
            SpawnRequest ped = world.SpawnPed(maxKey, position, heading);
            LogRequest("fake_spawn_ped", "submit", ped);
            bool positionPreserved = FloatBitsHex(position.X) == FloatBitsHex(fake.LastPosX)
                && FloatBitsHex(position.Y) == FloatBitsHex(fake.LastPosY)
                && FloatBitsHex(position.Z) == FloatBitsHex(fake.LastPosZ);
            bool headingPreserved = FloatBitsHex(heading) == FloatBitsHex(fake.LastHeading);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_preserved model={0} positionBitsMatch={1} headingBitsMatch={2} position={3},{4},{5} heading={6}",
                fake.LastSpawnModelKey.ToString("X16", CultureInfo.InvariantCulture),
                positionPreserved,
                headingPreserved,
                fake.LastPosX.ToString("R", CultureInfo.InvariantCulture),
                fake.LastPosY.ToString("R", CultureInfo.InvariantCulture),
                fake.LastPosZ.ToString("R", CultureInfo.InvariantCulture),
                fake.LastHeading.ToString("R", CultureInfo.InvariantCulture)));
            ped.Poll();
            LogRequest("fake_spawn_ped", "poll", ped);
            ped.Poll();
            LogRequest("fake_spawn_ped", "poll", ped);
            EntityRef pedEntity;
            bool pedHasEntity = ped.TryGetEntity(out pedEntity);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_spawn_ped done state={0} status={1} entityValid={2}",
                ped.State,
                (int)ped.Status,
                pedHasEntity && pedEntity.IsValid));

            int beforePed = fake.TotalCalls();
            ped.Poll();
            ped.Cancel();
            int deltaPed = fake.TotalCalls() - beforePed;
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_spawn_ped terminal serviceDelta={0} noRetry={1}",
                deltaPed,
                deltaPed == 0 && ped.State == RequestState.Ready));

            SpawnRequest vehicle = world.SpawnVehicle(maxKey, position, heading);
            LogRequest("fake_spawn_vehicle", "submit", vehicle);
            vehicle.Poll();
            LogRequest("fake_spawn_vehicle", "poll", vehicle);
            vehicle.Poll();
            LogRequest("fake_spawn_vehicle", "poll", vehicle);
            EntityRef vehicleEntity;
            bool vehicleHasEntity = vehicle.TryGetEntity(out vehicleEntity);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_spawn_vehicle done state={0} status={1} entityValid={2}",
                vehicle.State,
                (int)vehicle.Status,
                vehicleHasEntity && vehicleEntity.IsValid));
        }

        private void RunFakeCancel()
        {
            FakeWorldService fake = new FakeWorldService();
            PluginContext local = FakeContext(fake);
            World world = local.World;

            SpawnRequest request = world.SpawnPed(
                new ModelKey(ModelKeyReady), new WorldPosition(1.5f, 2.5f, 3.5f), 90f);
            LogRequest("fake_cancel", "submit", request);

            RequestState cancelled = request.Cancel();
            EntityRef entity;
            bool hasEntity = request.TryGetEntity(out entity);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_cancel cancel state={0} status={1} entityValid={2}",
                cancelled,
                (int)request.Status,
                hasEntity && entity.IsValid));

            RequestState polled = request.Poll();
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_cancel poll_after state={0} status={1}",
                polled,
                (int)request.Status));
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_cancel counts poll={0} cancel={1} submitPed={2}",
                fake.PollCalls,
                fake.CancelCalls,
                fake.PedSubmits));
        }

        private void RunFakeMalformed()
        {
            // Each probe uses a fresh fake; the facade must convert every
            // malformed response to Failed/BadState (-7) with no entity,
            // and malformed readiness to ready=False/-7.
            ModelKey ready = new ModelKey(ModelKeyReady);
            WorldPosition position = new WorldPosition(1.5f, 2.5f, 3.5f);

            FakeWorldService badSize = FakeWithMode("bad_size");
            LogRequest("fake_malformed bad_size", null,
                FakeContext(badSize).World.RequestModel(ready));

            FakeWorldService wrongKey = FakeWithMode("wrong_key");
            LogRequest("fake_malformed wrong_key", null,
                FakeContext(wrongKey).World.RequestModel(ready));

            FakeWorldService identitySwitch = FakeWithMode("identity_switch");
            ModelRequest identityModel = FakeContext(identitySwitch).World.RequestModel(ready);
            LogRequest("fake_malformed identity_switch", "submit", identityModel);
            identityModel.Poll();
            LogRequest("fake_malformed identity_switch", "poll", identityModel);

            FakeWorldService readyNoEntity = FakeWithMode("ready_no_entity");
            SpawnRequest noEntitySpawn = FakeContext(readyNoEntity).World.SpawnPed(ready, position, 0f);
            LogRequest("fake_malformed ready_no_entity", "submit", noEntitySpawn);
            noEntitySpawn.Poll();
            LogRequest("fake_malformed ready_no_entity", "poll", noEntitySpawn);
            // The first poll is Pending; the second emits malformed Ready.
            noEntitySpawn.Poll();
            LogRequest("fake_malformed ready_no_entity", "poll", noEntitySpawn);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_malformed raw_ready_no_entity state={0} status={1} entityGeneration={2} entityIssuance={3} pollCalls={4}",
                readyNoEntity.LastPollSnapshot.State,
                (int)readyNoEntity.LastPollSnapshot.Status,
                readyNoEntity.LastPollSnapshot.EntityGeneration,
                readyNoEntity.LastPollSnapshot.EntityIssuance,
                readyNoEntity.PollCalls));
            EntityRef noEntity;
            bool hasEntity = noEntitySpawn.TryGetEntity(out noEntity);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_malformed ready_no_entity rejected state={0} status={1} mayHaveStarted={2} isTerminal={3} hasEntity={4} entityValid={5} pollCalls={6}",
                noEntitySpawn.State,
                (int)noEntitySpawn.Status,
                noEntitySpawn.MayHaveStarted,
                noEntitySpawn.IsTerminal,
                hasEntity,
                noEntity.IsValid,
                readyNoEntity.PollCalls));

            FakeWorldService readinessInconsistent = FakeWithMode("readiness_inconsistent");
            ModelReadiness inconsistent = FakeContext(readinessInconsistent).World.GetModelReadiness(ready);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_malformed readiness_inconsistent ready={0} status={1}",
                inconsistent.IsReady,
                (int)inconsistent.Status));

            FakeWorldService readinessBadSize = FakeWithMode("readiness_bad_size");
            ModelReadiness badReadiness = FakeContext(readinessBadSize).World.GetModelReadiness(ready);
            TryLog(string.Format(
                CultureInfo.InvariantCulture,
                "fixture world fake_malformed readiness_bad_size ready={0} status={1}",
                badReadiness.IsReady,
                (int)badReadiness.Status));
        }

        private static PluginContext FakeContext(FakeWorldService fake)
        {
            return new PluginContext(null, null, fake);
        }

        private static FakeWorldService FakeWithMode(string mode)
        {
            FakeWorldService fake = new FakeWorldService();
            fake.MalformedMode = mode;
            return fake;
        }

        private static string FloatBitsHex(float value)
        {
            byte[] bytes = BitConverter.GetBytes(value);
            uint bits = (uint)bytes[0]
                | ((uint)bytes[1] << 8)
                | ((uint)bytes[2] << 16)
                | ((uint)bytes[3] << 24);
            return bits.ToString("X8", CultureInfo.InvariantCulture);
        }

        /// <summary>
        /// In-process IWorldServiceV1 fake. Normal mode walks each request
        /// Requested -> Pending -> Ready (spawn Ready carries nonzero
        /// entity words) and records every argument and call count.
        /// MalformedMode corrupts exactly one response shape per probe.
        /// </summary>
        private sealed class FakeWorldService : IWorldServiceV1, IEntityLifecycleServiceV1
        {
            private const ulong FakeOwnerGeneration = 424242UL;

            public int ModelSubmits;
            public int PedSubmits;
            public int VehicleSubmits;
            public int PollCalls;
            public int CancelCalls;
            public int ReadinessCalls;
            public ulong LastModelKey;
            public ulong LastReadinessKey;
            public ulong LastSpawnModelKey;
            public float LastPosX;
            public float LastPosY;
            public float LastPosZ;
            public float LastHeading;
            public WorldRequestV1 LastPollSnapshot;
            public string MalformedMode;
            public int DeleteCalls;
            public bool LastDeleteMatchesIssued;
            public ulong LastIssuedEntityGeneration;
            public ulong LastIssuedEntityIssuance;

            private ulong _nextId;
            private readonly List<FakeRequest> _requests = new List<FakeRequest>();
            private readonly List<ulong> _completedModels = new List<ulong>();
            private readonly List<string> _issuedEntities = new List<string>();
            private readonly List<string> _deletedEntities = new List<string>();

            public int TotalCalls()
            {
                return ModelSubmits + PedSubmits + VehicleSubmits
                    + PollCalls + CancelCalls + ReadinessCalls;
            }

            public WorldRequestV1 RequestModel(ulong modelKey, uint timeoutMilliseconds)
            {
                ModelSubmits++;
                LastModelKey = modelKey;
                if (MalformedMode == "bad_size")
                {
                    WorldRequestV1 corrupt = new WorldRequestV1(1, FakeOwnerGeneration,
                        RequestStateV1.Requested, NativeCallStatus.Ok, modelKey, 0, 0);
                    corrupt.Size = 0;
                    return corrupt;
                }
                if (MalformedMode == "wrong_key")
                {
                    return new WorldRequestV1(1, FakeOwnerGeneration,
                        RequestStateV1.Requested, NativeCallStatus.Ok, modelKey + 1, 0, 0);
                }
                return Snapshot(Register("model", modelKey),
                    RequestStateV1.Requested, NativeCallStatus.Ok, false, 0, 0);
            }

            public ModelReadinessV1 GetModelReadiness(ulong modelKey)
            {
                ReadinessCalls++;
                LastReadinessKey = modelKey;
                if (MalformedMode == "readiness_inconsistent")
                {
                    return new ModelReadinessV1(modelKey, true, NativeCallStatus.Fault);
                }
                if (MalformedMode == "readiness_bad_size")
                {
                    ModelReadinessV1 corrupt = new ModelReadinessV1(modelKey, false, NativeCallStatus.Ok);
                    corrupt.Size = 999;
                    return corrupt;
                }
                return new ModelReadinessV1(modelKey, _completedModels.Contains(modelKey), NativeCallStatus.Ok);
            }

            public WorldRequestV1 SpawnPed(ulong modelKey, WorldPositionV1 position,
                float headingDegrees, uint timeoutMilliseconds)
            {
                PedSubmits++;
                CaptureSpawn(modelKey, position, headingDegrees);
                return Snapshot(Register("ped", modelKey),
                    RequestStateV1.Requested, NativeCallStatus.Ok, false, 0, 0);
            }

            public WorldRequestV1 SpawnVehicle(ulong modelKey, WorldPositionV1 position,
                float headingDegrees, uint timeoutMilliseconds)
            {
                VehicleSubmits++;
                CaptureSpawn(modelKey, position, headingDegrees);
                return Snapshot(Register("vehicle", modelKey),
                    RequestStateV1.Requested, NativeCallStatus.Ok, false, 0, 0);
            }

            public WorldRequestV1 Poll(ulong ownerGeneration, ulong requestId)
            {
                PollCalls++;
                FakeRequest request = Find(ownerGeneration, requestId);
                if (request == null)
                {
                    return Stale();
                }
                if (request.HasTerminal)
                {
                    return request.TerminalSnapshot;
                }
                if (MalformedMode == "identity_switch")
                {
                    return new WorldRequestV1(request.Id + 999, FakeOwnerGeneration,
                        RequestStateV1.Pending, NativeCallStatus.Ok, request.ModelKey, 0, 0);
                }
                request.Polls++;
                if (request.Polls == 1)
                {
                    return Snapshot(request, RequestStateV1.Pending, NativeCallStatus.Ok,
                        request.Kind != "model", 0, 0);
                }
                WorldRequestV1 snapshot;
                if (request.Kind == "model")
                {
                    if (!_completedModels.Contains(request.ModelKey))
                    {
                        _completedModels.Add(request.ModelKey);
                    }
                    snapshot = Snapshot(request, RequestStateV1.Ready, NativeCallStatus.Ok, false, 0, 0);
                }
                else if (MalformedMode == "ready_no_entity")
                {
                    snapshot = Snapshot(request, RequestStateV1.Ready, NativeCallStatus.Ok, true, 0, 0);
                }
                else
                {
                    ulong entityGeneration = 9100 + request.Id;
                    ulong entityIssuance = 9200 + request.Id;
                    _issuedEntities.Add(EntityKey(entityGeneration, entityIssuance));
                    LastIssuedEntityGeneration = entityGeneration;
                    LastIssuedEntityIssuance = entityIssuance;
                    snapshot = Snapshot(request, RequestStateV1.Ready, NativeCallStatus.Ok, true,
                        entityGeneration, entityIssuance);
                }
                request.TerminalSnapshot = snapshot;
                request.HasTerminal = true;
                LastPollSnapshot = snapshot;
                return snapshot;
            }

            public WorldRequestV1 Cancel(ulong ownerGeneration, ulong requestId)
            {
                CancelCalls++;
                FakeRequest request = Find(ownerGeneration, requestId);
                if (request == null)
                {
                    return Stale();
                }
                if (request.HasTerminal)
                {
                    return request.TerminalSnapshot;
                }
                bool started = request.Kind != "model" && request.Polls >= 1;
                WorldRequestV1 snapshot = Snapshot(request, RequestStateV1.Cancelled,
                    NativeCallStatus.Cancelled, started, 0, 0);
                request.TerminalSnapshot = snapshot;
                request.HasTerminal = true;
                return snapshot;
            }

            public NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance,
                uint timeoutMilliseconds)
            {
                DeleteCalls++;
                string key = EntityKey(entityGeneration, entityIssuance);
                LastDeleteMatchesIssued = _issuedEntities.Contains(key);
                if (!LastDeleteMatchesIssued || _deletedEntities.Contains(key))
                {
                    return NativeCallStatus.StaleRequest;
                }
                _deletedEntities.Add(key);
                return NativeCallStatus.Ok;
            }

            private static string EntityKey(ulong entityGeneration, ulong entityIssuance)
            {
                return string.Format(CultureInfo.InvariantCulture, "{0}/{1}",
                    entityGeneration, entityIssuance);
            }

            private sealed class FakeRequest
            {
                public ulong Id;
                public string Kind;
                public ulong ModelKey;
                public int Polls;
                public bool HasTerminal;
                public WorldRequestV1 TerminalSnapshot;
            }

            private FakeRequest Register(string kind, ulong modelKey)
            {
                FakeRequest request = new FakeRequest();
                request.Id = ++_nextId;
                request.Kind = kind;
                request.ModelKey = modelKey;
                _requests.Add(request);
                return request;
            }

            private FakeRequest Find(ulong ownerGeneration, ulong requestId)
            {
                if (ownerGeneration != FakeOwnerGeneration)
                {
                    return null;
                }
                for (int i = 0; i < _requests.Count; i++)
                {
                    if (_requests[i].Id == requestId)
                    {
                        return _requests[i];
                    }
                }
                return null;
            }

            private void CaptureSpawn(ulong modelKey, WorldPositionV1 position, float headingDegrees)
            {
                LastSpawnModelKey = modelKey;
                LastPosX = position.X;
                LastPosY = position.Y;
                LastPosZ = position.Z;
                LastHeading = headingDegrees;
            }

            private static WorldRequestV1 Snapshot(FakeRequest request, RequestStateV1 state,
                NativeCallStatus status, bool mayHaveStarted, ulong entityGeneration, ulong entityIssuance)
            {
                return new WorldRequestV1(request.Id, FakeOwnerGeneration, state, status,
                    request.ModelKey, entityGeneration, entityIssuance, mayHaveStarted);
            }

            private static WorldRequestV1 Stale()
            {
                return new WorldRequestV1(0, 0, RequestStateV1.Failed,
                    NativeCallStatus.StaleRequest, 0, 0, 0);
            }
        }

        /// <summary>
        /// In-process INativeCallServiceV1 fake over copied records only.
        /// Default mode answers catalog ids with a declared return slot and
        /// unknown ids with NotFound, echoing arguments and (on failure)
        /// returns unchanged; programmed modes corrupt one response shape.
        /// </summary>
        private sealed class FakeNativeCallService : INativeCallServiceV1
        {
            public int Calls;
            public NativeCallV1 LastRequest;
            public string Mode;

            public NativeCallV1 Call(NativeCallV1 request)
            {
                Calls++;
                LastRequest = request;
                if (Mode == "throw")
                {
                    throw new InvalidOperationException("fake native throw");
                }
                NativeCallV1 response = request;
                if (Mode == "fault")
                {
                    response.Status = (int)NativeCallStatus.Fault;
                    response.Flags = NativeCallV1.StartedFlag;
                    return response;
                }
                if (Mode == "bad_size_response")
                {
                    response.Size = 0;
                    return response;
                }
                if (Mode == "arg_mismatch")
                {
                    response.Arguments.Slot00 = response.Arguments.Slot00 + 1;
                    return response;
                }
                if (Mode == "ok_unused_nonzero")
                {
                    response.Status = (int)NativeCallStatus.Ok;
                    response.Flags = NativeCallV1.StartedFlag;
                    response.Returns.Slot01 = 0xDEADBEEFDEADBEEFUL;
                    return response;
                }
                if (request.NativeId < 1 || request.NativeId > 10)
                {
                    response.Status = (int)NativeCallStatus.NotFound;
                    return response;
                }
                response.Status = (int)NativeCallStatus.Ok;
                response.Flags = NativeCallV1.StartedFlag;
                if (request.ReturnCount >= 1)
                {
                    response.Returns.Slot00 = 0x1234567890ABCDEFUL;
                }
                return response;
            }
        }

        private void TryLog(string message)
        {
            if (_context != null && _context.Log != null)
            {
                _context.Log.Write(message);
            }
        }

        private static string BuildMalformedLogMessage()
        {
            return "fixture malformed " + (char)0xD800 + " " + new string('x', 16384);
        }
    }
}
