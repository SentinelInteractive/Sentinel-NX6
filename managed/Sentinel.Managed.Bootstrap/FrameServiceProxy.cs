using System;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Host callback shape for the frame service. A host that observes
    // real frame state supplies this managed delegate; the proxy is an
    // opt-in adapter over it and owns no frame state of its own. A null
    // delegate means there is no host frame observation behind the
    // service and it reports Unsupported instead of inventing state.
    internal delegate NativeCallStatus FrameSnapshotCallback(
        out FrameSnapshotV1 snapshot, out string reason);

    // Default-domain frame service handed (through the facade service
    // provider) to the plugin generation. It forwards to the supplied
    // host callback exactly once per call and validates every raw
    // result: unknown statuses and an Ok with a null snapshot are
    // malformed host output and become BadState with no payload.
    // Ordinary callback exceptions become Fault. Nothing here retries,
    // and callback absence is never filled with fabricated frame state:
    // in particular no clock unit or tick sequence is assumed.
    internal sealed class FrameServiceProxy : MarshalByRefObject, IFrameServiceV1
    {
        private const string UnknownStatusReason =
            "The host frame callback returned an unknown NativeCallStatus.";
        private const string NullSnapshotReason =
            "The host frame callback returned Ok with a null frame snapshot.";
        private const string FaultReason =
            "The host frame callback faulted.";
        private const string RefusedReason =
            "The host frame callback refused the operation without supplying a reason.";

        private readonly FrameSnapshotCallback _getSnapshot;

        internal FrameServiceProxy(FrameSnapshotCallback getSnapshot)
        {
            // Null is permitted: the sole operation then reports
            // Unsupported, mirroring a host that published no tail.
            _getSnapshot = getSnapshot;
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        public NativeCallStatus GetFrameSnapshot(out FrameSnapshotV1 snapshot, out string reason)
        {
            snapshot = null;
            reason = null;
            if (_getSnapshot == null)
            {
                reason = FrameServiceReasons.ServiceUnavailable;
                return NativeCallStatus.Unsupported;
            }
            try
            {
                FrameSnapshotV1 observed;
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
                reason = string.IsNullOrEmpty(observedReason) ? RefusedReason : observedReason;
                return raw;
            }
            catch (Exception)
            {
                snapshot = null;
                reason = FaultReason;
                return NativeCallStatus.Fault;
            }
        }
    }
}
