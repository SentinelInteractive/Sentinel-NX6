using System;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Host callback shapes for the player service. A host that observes
    // real player state supplies these managed delegates; the proxy is
    // an opt-in adapter over them and owns no player state of its own.
    // A null delegate means that operation has no host observation
    // behind it and reports Unsupported instead of inventing state.
    internal delegate NativeCallStatus PlayerSnapshotCallback(
        out PlayerSnapshotV1 snapshot, out string reason);

    internal delegate NativeCallStatus SetPlayerWantedLevelCallback(
        int wantedLevel, out string reason);

    internal delegate NativeCallStatus SetPlayerTimeScaleCallback(
        float timeScale, out string reason);

    // Default-domain player service handed (through the facade service
    // provider) to the plugin generation. It forwards to the supplied
    // host callbacks exactly once per call and validates every raw
    // result: unknown statuses and an Ok with a null snapshot are
    // malformed host output and become BadState with no payload.
    // Ordinary callback exceptions become Fault (the callback was
    // entered, so a mutation may have taken effect). Invalid mutation
    // arguments are rejected locally with InvalidArgument without
    // entering the host callback. Nothing here retries, and no
    // callback absence is filled with fabricated player state.
    internal sealed class PlayerServiceProxy : MarshalByRefObject, IPlayerServiceV1
    {
        private const string UnknownStatusReason =
            "The host player callback returned an unknown NativeCallStatus.";
        private const string NullSnapshotReason =
            "The host player callback returned Ok with a null player snapshot.";
        private const string FaultReason =
            "The host player callback faulted.";
        private const string RefusedReason =
            "The host player callback refused the operation without supplying a reason.";

        private readonly PlayerSnapshotCallback _getSnapshot;
        private readonly SetPlayerWantedLevelCallback _setWantedLevel;
        private readonly SetPlayerTimeScaleCallback _setTimeScale;

        internal PlayerServiceProxy(PlayerSnapshotCallback getSnapshot,
            SetPlayerWantedLevelCallback setWantedLevel,
            SetPlayerTimeScaleCallback setTimeScale)
        {
            // Null callbacks are permitted: each one makes only its own
            // operation Unsupported, mirroring a host that published no
            // tail for that operation.
            _getSnapshot = getSnapshot;
            _setWantedLevel = setWantedLevel;
            _setTimeScale = setTimeScale;
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        public NativeCallStatus GetPlayerSnapshot(out PlayerSnapshotV1 snapshot, out string reason)
        {
            snapshot = null;
            reason = null;
            if (_getSnapshot == null)
            {
                reason = PlayerServiceReasons.ServiceUnavailable;
                return NativeCallStatus.Unsupported;
            }
            try
            {
                PlayerSnapshotV1 observed;
                string observedReason;
                NativeCallStatus raw = _getSnapshot(out observed, out observedReason);
                if (!NativeCallStatusInfo.IsKnown(raw))
                {
                    reason = UnknownStatusReason;
                    return NativeCallStatus.BadState;
                }
                if (raw == NativeCallStatus.Ok)
                {
                    if (observed == null)
                    {
                        reason = NullSnapshotReason;
                        return NativeCallStatus.BadState;
                    }
                    // Hand out an independent copy, never the
                    // host-owned instance, and no reason on Ok.
                    snapshot = observed.Clone();
                    reason = null;
                    return NativeCallStatus.Ok;
                }
                snapshot = null;
                reason = RefusalReason(observedReason);
                return raw;
            }
            catch (Exception)
            {
                snapshot = null;
                reason = FaultReason;
                return NativeCallStatus.Fault;
            }
        }

        public NativeCallStatus SetWantedLevel(int wantedLevel, out string reason)
        {
            reason = null;
            if (wantedLevel < PlayerServiceLimits.MinWantedLevel
                || wantedLevel > PlayerServiceLimits.MaxWantedLevel)
            {
                reason = PlayerServiceReasons.InvalidWantedLevel;
                return NativeCallStatus.InvalidArgument;
            }
            if (_setWantedLevel == null)
            {
                reason = PlayerServiceReasons.ServiceUnavailable;
                return NativeCallStatus.Unsupported;
            }
            try
            {
                string observedReason;
                NativeCallStatus raw = _setWantedLevel(wantedLevel, out observedReason);
                if (!NativeCallStatusInfo.IsKnown(raw))
                {
                    reason = UnknownStatusReason;
                    return NativeCallStatus.BadState;
                }
                reason = raw == NativeCallStatus.Ok ? null : RefusalReason(observedReason);
                return raw;
            }
            catch (Exception)
            {
                reason = FaultReason;
                return NativeCallStatus.Fault;
            }
        }

        public NativeCallStatus SetTimeScale(float timeScale, out string reason)
        {
            reason = null;
            if (!Finite(timeScale) || timeScale < 0f)
            {
                reason = PlayerServiceReasons.InvalidTimeScale;
                return NativeCallStatus.InvalidArgument;
            }
            if (_setTimeScale == null)
            {
                reason = PlayerServiceReasons.ServiceUnavailable;
                return NativeCallStatus.Unsupported;
            }
            try
            {
                string observedReason;
                NativeCallStatus raw = _setTimeScale(timeScale, out observedReason);
                if (!NativeCallStatusInfo.IsKnown(raw))
                {
                    reason = UnknownStatusReason;
                    return NativeCallStatus.BadState;
                }
                reason = raw == NativeCallStatus.Ok ? null : RefusalReason(observedReason);
                return raw;
            }
            catch (Exception)
            {
                reason = FaultReason;
                return NativeCallStatus.Fault;
            }
        }

        private static string RefusalReason(string observedReason)
        {
            return string.IsNullOrEmpty(observedReason) ? RefusedReason : observedReason;
        }

        private static bool Finite(float value)
        {
            return value >= -float.MaxValue && value <= float.MaxValue;
        }
    }
}
