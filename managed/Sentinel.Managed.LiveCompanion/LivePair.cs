using System;
using System.Globalization;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Companion
{
    internal sealed class LivePair
    {
        private readonly ILogSinkV1 log;
        private readonly Func<long> clock;
        private EventWaitHandle start, stop;
        private Rage.EntitySpawnRequest<Rage.Ped> ped;
        private Rage.EntitySpawnRequest<Rage.Vehicle> car;
        private bool closed, closing, disposed, ready, unresolved, failed;
        private string stage = "signals";
        private readonly ReleaseState pedRelease = new ReleaseState(), carRelease = new ReleaseState();
        private WorldPositionV1 anchor;
        private float heading;

        internal LivePair(ILogSinkV1 sink, string signal, Func<long> monotonicMilliseconds = null)
        {
            log = sink;
            clock = monotonicMilliseconds ?? delegate { return (long)(System.Diagnostics.Stopwatch.GetTimestamp() * (1000.0 / System.Diagnostics.Stopwatch.Frequency)); };
            Guid id;
            string prefix = @"Local\Companion-" + signal;
            if (!Guid.TryParseExact(signal, "N", out id) || id == Guid.Empty
                || !EventWaitHandle.TryOpenExisting(prefix + "-spawn", out start)
                || !EventWaitHandle.TryOpenExisting(prefix + "-delete", out stop))
            {
                closed = true;
                Write("signals unavailable world=Live");
                return;
            }
            Write("ready world=Live signal=" + signal);
            Write("readiness stage=signals status=Ok gameplay=unverified");
        }

        private void Write(string message) { log.Write("companion " + message); }

        private void Failure(string operation, NativeCallStatus status)
        {
            if (failed) return;
            failed = true;
            Write("first_failure stage=" + operation + " status=" + status);
        }

        private WorldPosition Offset(double metres)
        {
            double radians = heading * Math.PI / 180;
            return new WorldPosition((float)(anchor.X + metres * Math.Cos(radians)),
                (float)(anchor.Y + metres * Math.Sin(radians)), anchor.Z);
        }

        internal void Advance()
        {
            if (closed) return;
            try
            {
                if (closing) { AdvanceCleanup(false); return; }
                if (stop.WaitOne(0)) { Close(); return; }
                if (ready) return;
                if (ped == null)
                {
                    if (!start.WaitOne(0)) return;
                    stage = "player";
                    Rage.Ped player = Rage.World.GetPlayerPed(Rage.WorldMode.Live);
                    if (player == null) { Write("player unavailable"); Failure(stage, NativeCallStatus.NotFound); Close(); return; }
                    EntityStateV1 state = Rage.World.GetEntityState(player);
                    if (state.Snapshot.Status != NativeCallStatus.Ok ||
                        ((state.Fields & EntityFieldsV1.Exists) != 0 && !state.Exists))
                    { Write("player unavailable status=" + state.Snapshot.Status);
                        Failure(stage, state.Snapshot.Status == NativeCallStatus.Ok ? NativeCallStatus.NotFound : state.Snapshot.Status); Close(); return; }
                    anchor = state.Snapshot.Position;
                    heading = state.Snapshot.HeadingDegrees;
                    Write("readiness stage=player status=Ok gameplay=unverified");
                    stage = "spawn-Ped";
                    ped = Rage.World.CreatePed(Rage.WorldMode.Live, new ModelKey(0x903978ED51A7B94AUL),
                        Offset(-2), heading, 15000);
                    Write("submitted Ped state=" + ped.State + " status=" + ped.Status + " timeout_ms=15000");
                }
                else if (car == null)
                {
                    if (!Observe(ped)) return;
                    stage = "spawn-Vehicle";
                    car = Rage.World.CreateVehicle(Rage.WorldMode.Live, new ModelKey(0xF061C09618DF81F2UL),
                        Offset(2), heading, 15000);
                    Write("submitted Vehicle state=" + car.State + " status=" + car.Status + " timeout_ms=15000");
                }
                else if (Observe(car))
                {
                    ready = true;
                    Write("pair acquired seating unavailable");
                }
            }
            catch (Rage.Native.NativeCallException error) { Write("service unavailable status=" + error.Status); Failure(stage, error.Status); Close(); }
            catch { Failure(stage, NativeCallStatus.Fault); Close(); throw; }
        }

        private bool Observe<T>(Rage.EntitySpawnRequest<T> request) where T : Rage.Entity
        {
            if (!request.IsTerminal) request.Poll();
            if (!request.IsTerminal) return false;
            Write(typeof(T).Name + " result=" + request.State + " status=" + request.Status + " may_have_started=" + request.MayHaveStarted);
            T entity;
            if (request.TryGetEntity(out entity))
            {
                EntityStateV1 state = Rage.World.GetEntityState(entity);
                if (state.Snapshot.Status != NativeCallStatus.Ok)
                {
                    Write("acquired " + typeof(T).Name + " reference_valid=" + entity.Reference.IsValid + " identity=unavailable");
                    Write("readback " + typeof(T).Name + " status=" + state.Snapshot.Status + " handle=unavailable position=unavailable persistence=unverified");
                    Failure("readback-" + typeof(T).Name, state.Snapshot.Status);
                    return true;
                }
                Write(string.Format(CultureInfo.InvariantCulture, "acquired {0} generation={1:X16} issuance={2:X16}",
                    typeof(T).Name, state.Snapshot.EntityGeneration, state.Snapshot.EntityIssuance));
                string handle = (state.Fields & EntityFieldsV1.FullHandle) != 0
                    ? string.Format(CultureInfo.InvariantCulture, "handle_lo={0:X16} handle_hi={1:X16}", state.HandleLow, state.HandleHigh)
                    : "handle=unavailable";
                Write(string.Format(CultureInfo.InvariantCulture, "readback {0} status={1} {2} position=({3:R},{4:R},{5:R}) persistence=unverified",
                    typeof(T).Name, state.Snapshot.Status, handle, state.Snapshot.Position.X, state.Snapshot.Position.Y, state.Snapshot.Position.Z));
                return true;
            }
            Failure("spawn-" + typeof(T).Name, request.Status);
            Close();
            return false;
        }

        private bool Release<T>(Rage.EntitySpawnRequest<T> request, ReleaseState release, bool final) where T : Rage.Entity
        {
            if (request == null || release.Done) return true;
            string kind = typeof(T).Name;
            string operation = "cancel-" + kind;
            try
            {
                if (!release.Started)
                {
                    release.Started = true;
                    if (!request.IsTerminal)
                    {
                        release.CancelStartedAt = clock();
                        request.Cancel();
                        Write(kind + " cancel=" + request.Status + " state=" + request.State + " may_have_started=" + request.MayHaveStarted);
                        release.CancelPending = !request.IsTerminal;
                        if (release.CancelPending && !final) return false;
                    }
                }
                if (release.CancelPending)
                {
                    long now = clock();
                    if (now < release.CancelStartedAt || now - release.CancelStartedAt >= 5000)
                    {
                        unresolved = true;
                        Failure(operation, NativeCallStatus.TimedOut);
                        Write(kind + " cancellation=TimedOut ownership=unknown");
                        release.Done = true;
                        return true;
                    }
                    request.Poll();
                    Write(kind + " cancel_observed=" + request.Status + " state=" + request.State + " may_have_started=" + request.MayHaveStarted);
                    release.CancelPending = !request.IsTerminal;
                    if (release.CancelPending && !final) return false;
                    if (release.CancelPending) Write("cleanup abandoned " + kind + " cancellation=Pending");
                }
                T entity;
                if (request.TryGetEntity(out entity))
                {
                    operation = "delete-" + kind;
                    long now = clock();
                    if (release.Pending && (now < release.DeleteStartedAt || now - release.DeleteStartedAt >= 5000))
                    {
                        unresolved = true;
                        Failure("delete-" + kind, NativeCallStatus.TimedOut);
                        Write(kind + " delete=TimedOut absence=unverified");
                        release.Done = true;
                        return true;
                    }
                    if (!release.Pending) release.DeleteStartedAt = now;
                    NativeCallStatus status = Rage.World.Delete(entity);
                    if (status == NativeCallStatus.NotReady)
                    {
                        if (!release.Pending) Write("delete_pending " + kind + " status=NotReady timeout_ms=5000");
                        release.Pending = true;
                        if (!final) return false;
                        unresolved = true;
                        Failure("delete-" + kind, status);
                        Write("cleanup abandoned " + kind + " status=NotReady");
                    }
                    unresolved |= status != NativeCallStatus.Ok;
                    if (status != NativeCallStatus.Ok) Failure("delete-" + kind, status);
                    Write(kind + " delete=" + status + " absence=unverified");
                }
                else
                {
                    // A frozen cancellation can precede creator entry. The public
                    // request carries no acknowledgement of host cleanup.
                    bool debt = !request.IsTerminal || request.MayHaveStarted
                        || request.State == Sentinel.RequestState.Cancelled
                        || request.State == Sentinel.RequestState.TimedOut
                        || request.State == Sentinel.RequestState.Failed;
                    unresolved |= debt;
                    if (debt) Failure("cancel-" + kind, request.Status);
                    Write("cleanup " + kind + " entity=none state=" + request.State + " may_have_started=" + request.MayHaveStarted + " unresolved=" + debt
                        + (debt ? " ownership=unknown" : ""));
                }
            }
            catch (Exception error)
            {
                unresolved = true;
                var native = error as Rage.Native.NativeCallException;
                Failure(operation, native == null ? NativeCallStatus.Fault : native.Status);
                Write("cleanup failed stage=" + operation + " " + error.GetType().Name);
            }
            release.Done = true;
            return true;
        }

        private void Close()
        {
            if (closed) return;
            closing = true;
            AdvanceCleanup(false);
        }

        private void AdvanceCleanup(bool final)
        {
            if (!Release(car, carRelease, final)) return;
            if (!Release(ped, pedRelease, final)) return;
            closed = true;
            Write("closed unresolved=" + unresolved);
        }

        internal void Unload()
        {
            if (disposed) return;
            disposed = true;
            try { if (!closed) { closing = true; AdvanceCleanup(true); } }
            finally
            {
                if (stop != null) stop.Dispose();
                if (start != null) start.Dispose();
            }
            Write("unload unresolved=" + unresolved);
        }

        private sealed class ReleaseState
        {
            internal bool Started, Pending, Done, CancelPending;
            internal long DeleteStartedAt, CancelStartedAt;
        }
    }
}
