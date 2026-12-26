using System;
using System.Diagnostics;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    internal sealed class WorldRequestTracker
    {
        internal readonly AsyncSpawnSubmission Submission;
        internal readonly ulong RequestId;
        internal readonly ulong OwnerGeneration;
        private readonly long _acceptedAt;
        private WorldRequestV1 _snapshot;
        private WorldRequestV1 _backendSnapshot;
        private bool _quiescent;

        internal WorldRequestTracker(AsyncSpawnSubmission submission,
            AsyncSpawnObservation observation, long acceptedAt)
        {
            Submission = submission;
            RequestId = observation.Snapshot.RequestId;
            OwnerGeneration = observation.Snapshot.OwnerGeneration;
            _acceptedAt = acceptedAt;
            _snapshot = observation.Snapshot;
            _backendSnapshot = observation.Snapshot;
            _quiescent = observation.Quiescent;
        }

        internal WorldRequestV1 Snapshot { get { return _snapshot; } }
        internal bool Quiescent { get { return _quiescent; } }
        internal bool IsTerminal { get { return Terminal(_snapshot.State); } }

        internal bool DeadlinePassed(long now)
        {
            return (double)(now - _acceptedAt) / Stopwatch.Frequency * 1000.0
                >= Submission.TimeoutMilliseconds;
        }

        internal void SetCallerTerminal(RequestStateV1 state, NativeCallStatus status,
            bool uncertainStart = false)
        {
            if (IsTerminal)
            {
                return;
            }
            _snapshot = new WorldRequestV1(RequestId, OwnerGeneration,
                state, status, Submission.ModelKey, 0, 0,
                Started(_snapshot) || Started(_backendSnapshot) || uncertainStart);
        }

        internal bool Observe(AsyncSpawnObservation observation, bool publish = true)
        {
            WorldRequestV1 next = observation.Snapshot;
            bool valid = ValidSnapshot(next, Submission, OwnerGeneration, true)
                && next.RequestId == RequestId
                && (!Started(_backendSnapshot) || Started(next))
                && (_backendSnapshot.State != RequestStateV1.Pending
                    || next.State != RequestStateV1.Requested)
                && (!Terminal(_backendSnapshot.State) || SameTerminal(_backendSnapshot, next))
                && (!_quiescent || observation.Quiescent)
                && (!observation.Quiescent || Terminal(next.State));
            if (!valid)
            {
                SetCallerTerminal(RequestStateV1.Failed, NativeCallStatus.BadState, true);
                return false;
            }
            _backendSnapshot = next;
            _quiescent = observation.Quiescent;
            if (publish && !IsTerminal)
            {
                _snapshot = next;
            }
            return true;
        }

        internal static bool ValidSnapshot(WorldRequestV1 snapshot,
            AsyncSpawnSubmission submission, ulong ownerGeneration, bool accepted)
        {
            bool terminal = Terminal(snapshot.State);
            bool failed = snapshot.State == RequestStateV1.Failed;
            bool timedOut = snapshot.State == RequestStateV1.TimedOut;
            bool cancelled = snapshot.State == RequestStateV1.Cancelled;
            bool spawnResult = snapshot.State == RequestStateV1.Ready
                && submission.Operation != AsyncSpawnOperation.Model;
            return snapshot.Size == WorldRequestV1.ByteSize
                && snapshot.Version == WorldRequestV1.RecordVersion
                && snapshot.Reserved == 0
                && (snapshot.Flags & ~WorldRequestV1.MayHaveStartedFlag) == 0
                && (uint)snapshot.State <= (uint)RequestStateV1.Cancelled
                && NativeCallStatusInfo.IsKnown(snapshot.Status)
                && snapshot.ModelKey == submission.ModelKey
                && ((snapshot.RequestId == 0) == (snapshot.OwnerGeneration == 0))
                && (snapshot.RequestId == 0
                    ? (!accepted && failed)
                    : snapshot.OwnerGeneration == ownerGeneration)
                && (terminal || snapshot.RequestId != 0)
                && (failed ? (int)snapshot.Status < 0
                    && snapshot.Status != NativeCallStatus.TimedOut
                    && snapshot.Status != NativeCallStatus.Cancelled
                    : timedOut ? snapshot.Status == NativeCallStatus.TimedOut
                    : cancelled ? snapshot.Status == NativeCallStatus.Cancelled
                    : snapshot.Status == NativeCallStatus.Ok)
                && (snapshot.State != RequestStateV1.Requested || snapshot.Flags == 0)
                && (spawnResult
                    ? snapshot.EntityGeneration != 0 && snapshot.EntityIssuance != 0
                    : snapshot.EntityGeneration == 0 && snapshot.EntityIssuance == 0);
        }

        internal static bool Terminal(RequestStateV1 state)
        {
            return (uint)state >= (uint)RequestStateV1.Ready
                && (uint)state <= (uint)RequestStateV1.Cancelled;
        }

        private static bool Started(WorldRequestV1 snapshot)
        {
            return (snapshot.Flags & WorldRequestV1.MayHaveStartedFlag) != 0;
        }

        private static bool SameTerminal(WorldRequestV1 previous, WorldRequestV1 next)
        {
            return previous.State == next.State && previous.Status == next.Status
                && previous.Flags == next.Flags
                && previous.EntityGeneration == next.EntityGeneration
                && previous.EntityIssuance == next.EntityIssuance;
        }
    }
}
