using System;
using System.Collections.Generic;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    internal sealed class HostSpawnWorldService : MarshalByRefObject, IWorldServiceV1,
        IEntityWorldServiceV1, IEntityLifecycleServiceV1
    {
        private const int MaximumTickets = 128;
        private const double MaximumOffsetSquared = 50.0 * 50.0;
        private readonly object _gate = new object();
        private readonly HostSpawnCallbacks _callbacks;
        private readonly NativeCallStatus _creationStatus;
        private readonly Dictionary<ulong, Ticket> _tickets = new Dictionary<ulong, Ticket>();
        private WorldOwnerNative _owner;
        private ulong _playerIssuance;
        private SpawnResultNative? _observedPlayer;
        private int _closing;

        private sealed class Ticket
        {
            internal SpawnResultNative Receipt;
            internal NativeCallStatus Error;
            internal bool DeleteSubmitted;
            internal NativeCallStatus? DeleteOutcome;
        }

        internal HostSpawnWorldService(HostSpawnCallbacks callbacks)
        {
            _callbacks = callbacks;
            WorldOwnerNative owner = WorldOwnerNative.Initialized();
            try
            {
                _creationStatus = Map(callbacks.Open(ref owner));
                if (_creationStatus == NativeCallStatus.Ok
                    && (owner.Size != WorldOwnerNative.ByteSize || owner.Version != 1
                        || owner.Id == 0 || owner.Generation == 0))
                    _creationStatus = NativeCallStatus.BadState;
            }
            catch (Exception) { _creationStatus = NativeCallStatus.Fault; }

            // Keep a returned capability for close even if its header was malformed.
            if (owner.Id != 0 && owner.Generation != 0)
            {
                _owner = WorldOwnerNative.Initialized();
                _owner.Id = owner.Id;
                _owner.Generation = owner.Generation;
            }
        }

        public override object InitializeLifetimeService() { return null; }

        internal NativeCallStatus Availability
        {
            get { return Volatile.Read(ref _closing) != 0 ? NativeCallStatus.BadState : _creationStatus; }
        }

        internal void BeginClose() { Interlocked.Exchange(ref _closing, 1); }

        internal NativeCallStatus TryClose()
        {
            BeginClose();
            if (Monitor.IsEntered(_gate) || !Monitor.TryEnter(_gate)) return NativeCallStatus.NotReady;
            try
            {
                if (_owner.Id != 0)
                {
                    NativeCallStatus status = Map(_callbacks.Close(_owner));
                    if (status != NativeCallStatus.Ok && status != NativeCallStatus.StaleRequest) return status;
                    _owner = default(WorldOwnerNative);
                }
                _tickets.Clear();
                _playerIssuance = 0;
                _observedPlayer = null;
                return NativeCallStatus.Ok;
            }
            catch (Exception) { return NativeCallStatus.Fault; }
            finally { Monitor.Exit(_gate); }
        }

        public WorldRequestV1 RequestModel(ulong model, uint timeoutMilliseconds)
        {
            return WorldServiceProxy.Failure(model, ModelStatus(model, timeoutMilliseconds));
        }

        public ModelReadinessV1 GetModelReadiness(ulong model)
        {
            return new ModelReadinessV1(model, false, ModelStatus(model, 1));
        }

        private NativeCallStatus ModelStatus(ulong model, uint timeout)
        {
            if (model == 0 || !ValidTimeout(timeout)) return NativeCallStatus.InvalidArgument;
            NativeCallStatus status = Availability;
            return status == NativeCallStatus.Ok ? NativeCallStatus.Unsupported : status;
        }

        public WorldRequestV1 SpawnPed(ulong model, WorldPositionV1 position, float heading, uint timeout)
        {
            return Submit(EntityKindV1.Ped, model, position, heading, timeout);
        }

        public WorldRequestV1 SpawnVehicle(ulong model, WorldPositionV1 position, float heading, uint timeout)
        {
            return Submit(EntityKindV1.Vehicle, model, position, heading, timeout);
        }

        private WorldRequestV1 Submit(EntityKindV1 kind, ulong model, WorldPositionV1 position,
            float heading, uint timeout)
        {
            if (model == 0 || !ValidTimeout(timeout) || !Finite(position) || !WorldServiceProxy.Finite(heading))
                return WorldServiceProxy.Failure(model, NativeCallStatus.InvalidArgument);
            lock (_gate)
            {
                NativeCallStatus admission = Availability;
                if (admission != NativeCallStatus.Ok) return WorldServiceProxy.Failure(model, admission);
                if (_tickets.Count >= MaximumTickets)
                    return WorldServiceProxy.Failure(model, NativeCallStatus.LimitExceeded);

                SpawnResultNative player;
                // Validation must leave the original lookup time intact in the host.
                NativeCallStatus status = ReadPlayer(out player, _playerIssuance);
                if (status != NativeCallStatus.Ok) return WorldServiceProxy.Failure(model, status);
                // The caller's absolute target is based on the player pose it
                // just read. Convert that same pose to the native displacement.
                SpawnResultNative anchor = _observedPlayer ?? player;
                if (anchor.Entity.Issuance != player.Entity.Issuance)
                    return WorldServiceProxy.Failure(model, NativeCallStatus.StaleRequest);
                if (Math.Abs(Math.IEEERemainder((double)heading - anchor.HeadingDegrees, 360.0)) > 0.001)
                    return WorldServiceProxy.Failure(model, NativeCallStatus.Unsupported);
                var offset = new WorldPositionV1(position.X - anchor.Position.X,
                    position.Y - anchor.Position.Y, position.Z - anchor.Position.Z);
                if ((double)offset.X * offset.X + (double)offset.Y * offset.Y
                    + (double)offset.Z * offset.Z > MaximumOffsetSquared)
                    return WorldServiceProxy.Failure(model, NativeCallStatus.Bounds);

                var request = new SpawnRequestNative
                {
                    Size = SpawnRequestNative.ByteSize, Version = 1, Kind = (uint)kind,
                    Model = model, Offset = offset, TimeoutMilliseconds = timeout
                };
                try
                {
                    SpawnResultNative receipt;
                    status = (NativeCallStatus)_callbacks.Submit(_owner, request, out receipt);
                    if (!NativeCallStatusInfo.IsKnown(status))
                        return WorldServiceProxy.Failure(model, NativeCallStatus.BadState, true);
                    if (status != NativeCallStatus.Ok) return WorldServiceProxy.Failure(model, status);
                    if (!ValidTicket(receipt, receipt.Ticket, (uint)kind, model)
                        || receipt.Status != (int)NativeCallStatus.NotReady || receipt.Flags != 0
                        || _tickets.ContainsKey(receipt.Ticket))
                        return WorldServiceProxy.Failure(model, NativeCallStatus.BadState, true);
                    _tickets.Add(receipt.Ticket, new Ticket { Receipt = receipt });
                    return ToRequest(receipt);
                }
                catch (Exception) { return WorldServiceProxy.Failure(model, NativeCallStatus.Fault, true); }
            }
        }

        public WorldRequestV1 Poll(ulong generation, ulong id)
        {
            return Update(generation, id, HostSpawnCallbacks.PollTicket);
        }

        public WorldRequestV1 Cancel(ulong generation, ulong id)
        {
            return Update(generation, id, HostSpawnCallbacks.CancelTicket);
        }

        private WorldRequestV1 Update(ulong generation, ulong id, uint operation)
        {
            lock (_gate)
            {
                NativeCallStatus status = CheckIdentity(generation, id);
                if (status != NativeCallStatus.Ok) return WorldServiceProxy.Failure(0, status);
                Ticket ticket;
                if (!_tickets.TryGetValue(id, out ticket))
                    return WorldServiceProxy.Failure(0, NativeCallStatus.StaleRequest);
                if (ticket.Receipt.Status != (int)NativeCallStatus.NotReady)
                {
                    // Poll (never a repeated Cancel) may still observe a
                    // retained terminal receipt: the V6 host freezes the
                    // TimedOut/Cancelled outcome after native admission, but
                    // a later owned hit can add MayHaveStarted to that frozen
                    // receipt. Until that proof is cached, keep reading it
                    // through PollTicket; Cancel stays a cached no-op here.
                    if (operation == HostSpawnCallbacks.PollTicket
                        && ticket.Error == NativeCallStatus.Ok
                        && NeedsRetainedObservation(ticket.Receipt))
                        ObserveRetainedTerminal(ticket);
                    return ToRequest(ticket.Receipt);
                }
                status = Refresh(ticket, operation);
                return status == NativeCallStatus.Ok || status == NativeCallStatus.NotReady
                    ? ToRequest(ticket.Receipt)
                    : new WorldRequestV1(id, generation, RequestStateV1.Failed, status,
                        ticket.Receipt.Model, 0, 0, true);
            }
        }

        public NativeCallStatus DeleteEntity(ulong generation, ulong issuance, uint timeout)
        {
            if (!ValidTimeout(timeout)) return NativeCallStatus.InvalidArgument;
            lock (_gate)
            {
                NativeCallStatus status = CheckIdentity(generation, issuance);
                if (status != NativeCallStatus.Ok) return status;
                if (issuance == _playerIssuance)
                {
                    SpawnResultNative player;
                    status = ReadPlayer(out player, issuance);
                    if (status == NativeCallStatus.NotFound) return NativeCallStatus.StaleRequest;
                    if (status != NativeCallStatus.Ok) return status;
                    return player.Entity.Issuance == issuance ? NativeCallStatus.Unsupported : NativeCallStatus.StaleRequest;
                }
                Ticket ticket;
                if (!_tickets.TryGetValue(issuance, out ticket) || ticket.Receipt.Status != (int)NativeCallStatus.Ok)
                    return NativeCallStatus.StaleRequest;
                if (ticket.Error != NativeCallStatus.Ok) return ticket.Error;
                if (ticket.DeleteOutcome.HasValue)
                    return ticket.DeleteOutcome.Value == NativeCallStatus.Ok
                        ? NativeCallStatus.StaleRequest : ticket.DeleteOutcome.Value;

                if (ticket.DeleteSubmitted)
                {
                    status = Refresh(ticket, HostSpawnCallbacks.PollTicket);
                    if (status == NativeCallStatus.Ok)
                        status = Has(ticket.Receipt, SpawnResultNative.DeleteRequested)
                            ? (NativeCallStatus)ticket.Receipt.DeleteStatus : NativeCallStatus.BadState;
                }
                else
                {
                    ticket.DeleteSubmitted = true;
                    try { status = Map(_callbacks.Delete(_owner, ticket.Receipt.Entity, timeout)); }
                    catch (Exception) { status = NativeCallStatus.Fault; }
                    if (status == NativeCallStatus.Ok) status = NativeCallStatus.BadState;
                }
                if (status != NativeCallStatus.NotReady) ticket.DeleteOutcome = status;
                return status;
            }
        }

        public EntityQueryV1 GetPlayerEntities()
        {
            lock (_gate)
            {
                SpawnResultNative player;
                NativeCallStatus status = ReadPlayer(out player);
                if (status == NativeCallStatus.Ok)
                {
                    _playerIssuance = player.Entity.Issuance;
                    _observedPlayer = player;
                    return new EntityQueryV1(status, new[] { ToState(player).Snapshot });
                }
                return EmptyQuery(status == NativeCallStatus.NotFound ? NativeCallStatus.Ok : status);
            }
        }

        public EntityStateV1 GetEntityState(ulong generation, ulong issuance)
        {
            lock (_gate)
            {
                NativeCallStatus status = CheckIdentity(generation, issuance);
                if (status != NativeCallStatus.Ok) return StateFailure(generation, issuance, status);
                if (issuance == _playerIssuance)
                {
                    SpawnResultNative player;
                    status = ReadPlayer(out player);
                    if (status == NativeCallStatus.NotFound) status = NativeCallStatus.StaleRequest;
                    if (status != NativeCallStatus.Ok) return StateFailure(generation, issuance, status);
                    if (player.Entity.Issuance != issuance)
                        return StateFailure(generation, issuance, NativeCallStatus.StaleRequest);
                    _observedPlayer = player;
                    return ToState(player);
                }
                Ticket ticket;
                if (!_tickets.TryGetValue(issuance, out ticket) || ticket.Receipt.Status != (int)NativeCallStatus.Ok)
                    return StateFailure(generation, issuance, NativeCallStatus.StaleRequest);
                status = Refresh(ticket, HostSpawnCallbacks.PollTicket);
                if (status != NativeCallStatus.Ok) return StateFailure(generation, issuance, status);
                if (Has(ticket.Receipt, SpawnResultNative.EntityGone))
                    return StateFailure(generation, issuance, NativeCallStatus.StaleRequest);
                if (ticket.DeleteOutcome.HasValue)
                    return StateFailure(generation, issuance, ticket.DeleteOutcome.Value);
                if (Has(ticket.Receipt, SpawnResultNative.DeleteRequested))
                    return StateFailure(generation, issuance, (NativeCallStatus)ticket.Receipt.DeleteStatus);
                if (ticket.DeleteSubmitted)
                {
                    ticket.Error = NativeCallStatus.BadState;
                    return StateFailure(generation, issuance, ticket.Error);
                }
                return ToState(ticket.Receipt);
            }
        }

        public EntityQueryV1 GetEntities(EntityKindV1 kind)
        {
            if ((uint)kind > (uint)EntityKindV1.Object) return EmptyQuery(NativeCallStatus.InvalidArgument);
            NativeCallStatus status = Availability;
            return EmptyQuery(status == NativeCallStatus.Ok ? NativeCallStatus.Unsupported : status);
        }

        public NativeCallStatus MutateEntity(EntityMutationV1 mutation)
        {
            if (mutation.Version != EntityMutationV1.RecordVersion
                || !Enum.IsDefined(typeof(EntityMutationKindV1), mutation.Kind)) return NativeCallStatus.InvalidArgument;
            EntityStateV1 entity = GetEntityState(mutation.EntityGeneration, mutation.EntityIssuance);
            return entity.Snapshot.Status == NativeCallStatus.Ok ? NativeCallStatus.Unsupported : entity.Snapshot.Status;
        }

        private NativeCallStatus CheckIdentity(ulong generation, ulong id)
        {
            if (generation == 0 || id == 0) return NativeCallStatus.InvalidArgument;
            NativeCallStatus status = Availability;
            if (status != NativeCallStatus.Ok) return status;
            return generation == _owner.Generation ? NativeCallStatus.Ok : NativeCallStatus.StaleRequest;
        }

        private NativeCallStatus ReadPlayer(out SpawnResultNative player, ulong validateIssuance = 0)
        {
            player = default(SpawnResultNative);
            NativeCallStatus status = Availability;
            if (status != NativeCallStatus.Ok) return status;
            try
            {
                uint operation = validateIssuance == 0 ? HostSpawnCallbacks.PollPlayer : HostSpawnCallbacks.ValidatePlayer;
                status = Map(_callbacks.Poll(_owner, operation, validateIssuance, out player));
                if (status != NativeCallStatus.Ok) return status;
                return ValidHeader(player) && player.Ticket == 0 && player.Kind == (uint)EntityKindV1.Ped
                    && player.Status == 0 && player.DeleteStatus == 0 && player.Flags == 0
                    && ValidReadback(player, HostSpawnCallbacks.PlayerEntityId, player.Entity.Issuance)
                    ? NativeCallStatus.Ok : NativeCallStatus.BadState;
            }
            catch (Exception) { return NativeCallStatus.Fault; }
        }

        private NativeCallStatus Refresh(Ticket ticket, uint operation)
        {
            if (ticket.Error != NativeCallStatus.Ok) return ticket.Error;
            SpawnResultNative previous = ticket.Receipt;
            try
            {
                SpawnResultNative receipt;
                NativeCallStatus status = Map(_callbacks.Poll(_owner, operation, previous.Ticket, out receipt));
                if (status == NativeCallStatus.Ok)
                {
                    if (ValidTicket(receipt, previous.Ticket, previous.Kind, previous.Model)
                        && Advances(previous, receipt))
                        ticket.Receipt = receipt;
                    else
                        status = NativeCallStatus.BadState;
                }
                if (status != NativeCallStatus.Ok && status != NativeCallStatus.NotReady) ticket.Error = status;
                return status;
            }
            catch (Exception)
            {
                ticket.Error = NativeCallStatus.Fault;
                return ticket.Error;
            }
        }

        private static bool NeedsRetainedObservation(SpawnResultNative receipt)
        {
            if (receipt.Status == (int)NativeCallStatus.Ok
                || receipt.Status == (int)NativeCallStatus.NotReady
                || !Has(receipt, SpawnResultNative.Retained)) return false;
            // A spawn-budget refusal can still gain creator proof and then
            // clear Retained when its internal failed-spawn cleanup finishes.
            // A retained StalledHit receipt is observed the same way until
            // cleanup clears Retained; its started proof (empty when the
            // creator/delete never entered) is preserved by Advances.
            if (receipt.Status == (int)NativeCallStatus.SpawnBudgetExceeded
                || receipt.Status == (int)NativeCallStatus.StalledHit) return true;
            // Any other retained terminal receipt is only observed until
            // creator proof is cached. For the frozen TimedOut/Cancelled
            // stops the host observation always re-adds Retained, so once
            // MayHaveStarted is present there is no further public transition.
            return !Has(receipt, SpawnResultNative.MayHaveStarted);
        }

        private void ObserveRetainedTerminal(Ticket ticket)
        {
            SpawnResultNative previous = ticket.Receipt;
            NativeCallStatus status;
            SpawnResultNative receipt;
            try
            {
                status = Map(_callbacks.Poll(_owner, HostSpawnCallbacks.PollTicket,
                    previous.Ticket, out receipt));
            }
            catch (Exception) { return; }
            // A refused observation is not a replacement outcome: keep the
            // frozen terminal receipt (and its MayHaveStarted bit) unchanged,
            // do not latch ticket.Error, and let the next Poll retry. The
            // polling problem must not fabricate a start flag.
            if (status != NativeCallStatus.Ok) return;
            if (ValidTicket(receipt, previous.Ticket, previous.Kind, previous.Model)
                && Advances(previous, receipt))
                ticket.Receipt = receipt;
            // An invalid or non-stable receipt is not creator proof either.
            // Preserve the cached terminal receipt instead of replacing it;
            // pending and successful receipts keep their BadState latching
            // in Refresh above.
        }

        private bool ValidTicket(SpawnResultNative value, ulong id, uint kind, ulong model)
        {
            if (!ValidHeader(value) || id == 0 || id == HostSpawnCallbacks.PlayerEntityId
                || value.Ticket != id || value.Kind != kind || value.Model != model
                || !NativeCallStatusInfo.IsKnown((NativeCallStatus)value.Status)) return false;
            uint deleteFlags = value.Flags & (SpawnResultNative.DeleteRequested | SpawnResultNative.DeleteMayHaveStarted
                | SpawnResultNative.DeleteRetained | SpawnResultNative.EntityGone);
            if (value.Status != 0)
                return deleteFlags == 0 && value.DeleteStatus == 0 && EmptyReadback(value)
                    && (value.Status != (int)NativeCallStatus.StalledHit || !Has(value, SpawnResultNative.MayHaveStarted))
                    && (value.Status != (int)NativeCallStatus.NotReady || !Has(value, SpawnResultNative.Retained));
            if (!Has(value, SpawnResultNative.MayHaveStarted) || Has(value, SpawnResultNative.Retained)
                || !ValidReadback(value, id, id)) return false;
            if (!Has(value, SpawnResultNative.DeleteRequested)) return deleteFlags == 0 && value.DeleteStatus == 0;

            var deletion = (NativeCallStatus)value.DeleteStatus;
            bool gone = Has(value, SpawnResultNative.EntityGone);
            bool started = Has(value, SpawnResultNative.DeleteMayHaveStarted);
            bool retained = Has(value, SpawnResultNative.DeleteRetained);
            switch (deletion)
            {
                case NativeCallStatus.Ok: return gone && started && !retained;
                case NativeCallStatus.StaleRequest: return gone && !started && !retained;
                case NativeCallStatus.StalledHit: return !gone && !started;
                case NativeCallStatus.NotReady: return !gone && !retained;
                case NativeCallStatus.TimedOut: return !gone || (started && retained);
                default: return !gone && NativeCallStatusInfo.IsKnown(deletion);
            }
        }

        private static bool Advances(SpawnResultNative previous, SpawnResultNative next)
        {
            uint removed = previous.Flags & ~next.Flags;
            if (removed != 0)
            {
                // The only legitimate flag removal is Retained clearing on a
                // SpawnBudgetExceeded or StalledHit receipt after its
                // internal cleanup completes. That transition keeps the same
                // status (checked again below). Spawn-budget clearing must
                // carry creator proof in the clearing receipt; StalledHit
                // clearing must preserve exactly the started proof already
                // cached (empty for a pre-entry stall), neither dropping nor
                // fabricating it. Every other removal is a regression.
                bool budgetExceeded = previous.Status == (int)NativeCallStatus.SpawnBudgetExceeded;
                bool stalledHit = previous.Status == (int)NativeCallStatus.StalledHit;
                bool startedPreserved = budgetExceeded
                    ? Has(next, SpawnResultNative.MayHaveStarted)
                    : Has(next, SpawnResultNative.MayHaveStarted)
                        == Has(previous, SpawnResultNative.MayHaveStarted);
                if (removed != SpawnResultNative.Retained
                    || !(budgetExceeded || stalledHit)
                    || next.Status != previous.Status
                    || !startedPreserved) return false;
            }
            if (previous.Status != (int)NativeCallStatus.NotReady && (previous.Status != next.Status
                || previous.HandleLow != next.HandleLow || previous.HandleHigh != next.HandleHigh
                || previous.Health != next.Health || previous.HeadingDegrees != next.HeadingDegrees
                || previous.Position.X != next.Position.X || previous.Position.Y != next.Position.Y
                || previous.Position.Z != next.Position.Z)) return false;
            return !Has(previous, SpawnResultNative.DeleteRequested)
                || previous.DeleteStatus == (int)NativeCallStatus.NotReady || previous.DeleteStatus == next.DeleteStatus;
        }

        private static bool ValidHeader(SpawnResultNative value)
        {
            return value.Size == SpawnResultNative.ByteSize && value.Version == 1 && value.Reserved == 0
                && (value.Flags & ~SpawnResultNative.AllFlags) == 0
                && value.Entity.Size == WorldEntityRefNative.ByteSize && value.Entity.Version == 1;
        }

        private bool ValidReadback(SpawnResultNative value, ulong id, ulong issuance)
        {
            return issuance != 0 && issuance != HostSpawnCallbacks.PlayerEntityId
                && value.Entity.Id == id && value.Entity.Issuance == issuance && value.Entity.Generation == _owner.Generation
                && value.HandleLow != 0 && value.Model != 0 && value.Health >= 0 && Finite(value.Position)
                && WorldServiceProxy.Finite(value.HeadingDegrees);
        }

        private static bool EmptyReadback(SpawnResultNative value)
        {
            return value.Entity.Id == 0 && value.Entity.Issuance == 0 && value.Entity.Generation == 0
                && value.HandleLow == 0 && value.HandleHigh == 0 && value.Health == 0 && value.HeadingDegrees == 0
                && value.Position.X == 0 && value.Position.Y == 0 && value.Position.Z == 0;
        }

        private WorldRequestV1 ToRequest(SpawnResultNative value)
        {
            var raw = (NativeCallStatus)value.Status;
            RequestStateV1 state;
            switch (raw)
            {
                case NativeCallStatus.NotReady: state = RequestStateV1.Pending; break;
                case NativeCallStatus.Ok: state = RequestStateV1.Ready; break;
                case NativeCallStatus.TimedOut: state = RequestStateV1.TimedOut; break;
                case NativeCallStatus.Cancelled: state = RequestStateV1.Cancelled; break;
                default: state = RequestStateV1.Failed; break;
            }
            return new WorldRequestV1(value.Ticket, _owner.Generation, state,
                raw == NativeCallStatus.NotReady ? NativeCallStatus.Ok : raw, value.Model,
                value.Entity.Generation, value.Entity.Issuance, Has(value, SpawnResultNative.MayHaveStarted));
        }

        private static EntityStateV1 ToState(SpawnResultNative value)
        {
            var state = new EntityStateV1
            {
                Snapshot = new EntitySnapshotV1(value.Entity.Generation, value.Entity.Issuance, NativeCallStatus.Ok,
                    (EntityKindV1)value.Kind, value.Model, value.Position, value.HeadingDegrees),
                Fields = EntityFieldsV1.Health | EntityFieldsV1.Exists | EntityFieldsV1.NativeHandle,
                Health = value.Health,
                Exists = true,
                HandleLow = value.HandleLow,
                HandleHigh = value.HandleHigh,
                NativeHandleLow = value.HandleLow,
                NativeHandleHigh = value.HandleHigh
            };
            if (value.HandleHigh == 0 && value.HandleLow <= int.MaxValue)
            {
                state.Fields |= EntityFieldsV1.Handle;
                state.Handle = (int)value.HandleLow;
            }
            return state;
        }

        private static EntityStateV1 StateFailure(ulong generation, ulong issuance, NativeCallStatus status)
        {
            return new EntityStateV1 { Snapshot = new EntitySnapshotV1(generation, issuance, status) };
        }

        private static EntityQueryV1 EmptyQuery(NativeCallStatus status)
        {
            return new EntityQueryV1(status, new EntitySnapshotV1[0]);
        }

        private static bool ValidTimeout(uint timeout)
        {
            return timeout != 0 && timeout <= WorldRequestV1.MaximumTimeoutMilliseconds;
        }

        private static bool Finite(WorldPositionV1 position)
        {
            return WorldServiceProxy.Finite(position.X) && WorldServiceProxy.Finite(position.Y)
                && WorldServiceProxy.Finite(position.Z);
        }

        private static bool Has(SpawnResultNative value, uint flag) { return (value.Flags & flag) != 0; }

        private static NativeCallStatus Map(int raw)
        {
            var status = (NativeCallStatus)raw;
            return NativeCallStatusInfo.IsKnown(status) ? status : NativeCallStatus.BadState;
        }
    }
}
