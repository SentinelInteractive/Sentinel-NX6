using System;

namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Exact, bounded rejection reasons for <see cref="IFrameServiceV1"/>.
    /// Implementations return one of these strings (or null on Ok) in the
    /// out reason parameter; they never propagate arbitrary host text, so
    /// a reason stays bounded and stable across the boundary. The Rage
    /// facade surfaces the reason verbatim on the thrown
    /// NativeCallException (exception Data["Reason"]).
    /// </summary>
    public static class FrameServiceReasons
    {
        /// <summary>The host supplied no frame service tail behind this service.</summary>
        public const string ServiceUnavailable = "frame service unavailable";

        /// <summary>
        /// A resident frame service is installed but the host frame
        /// observation is still pending: GetFrameSnapshot answers
        /// NotReady with this reason. No paused, loading, clock or tick
        /// state is fabricated.
        /// </summary>
        public const string PendingHost = "frame snapshot pending host: no host frame observation is available yet";
    }

    /// <summary>
    /// Copied host observation of frame state. Every field is present
    /// only when the host explicitly observed it:
    ///
    /// - <see cref="HasGameTimeMilliseconds"/> is true only when the
    ///   host supplies a game clock qualified in milliseconds. The
    ///   facade never reinterprets a frame count, a tick sequence or
    ///   any other counter as millisecond game time.
    /// - <see cref="HasTickCount"/> is true only when the host supplies
    ///   its tick sequence. The facade documents the value as host
    ///   ticks (the host tick sequence), never as a duration.
    ///
    /// A snapshot returned with Ok must be non-null; the facade rejects
    /// a null snapshot as BadState. Fields whose Has flag is false
    /// carry no meaning and are ignored by the facade.
    /// </summary>
    [Serializable]
    public sealed class FrameSnapshotV1
    {
        public bool IsPaused { get; set; }
        public bool IsLoading { get; set; }

        /// <summary>True only when the host supplies an explicit millisecond game clock.</summary>
        public bool HasGameTimeMilliseconds { get; set; }

        /// <summary>Game time in milliseconds; meaningful only when <see cref="HasGameTimeMilliseconds"/>.</summary>
        public uint GameTimeMilliseconds { get; set; }

        /// <summary>True only when the host supplies its tick sequence.</summary>
        public bool HasTickCount { get; set; }

        /// <summary>Host tick sequence value; meaningful only when <see cref="HasTickCount"/>.</summary>
        public ulong TickCount { get; set; }

        /// <summary>
        /// An independent copy of every field. Host adapters must hand
        /// out a clone, never the host-owned instance, so later host
        /// mutation cannot rewrite a snapshot already delivered across
        /// the boundary.
        /// </summary>
        public FrameSnapshotV1 Clone()
        {
            return new FrameSnapshotV1
            {
                IsPaused = IsPaused,
                IsLoading = IsLoading,
                HasGameTimeMilliseconds = HasGameTimeMilliseconds,
                GameTimeMilliseconds = GameTimeMilliseconds,
                HasTickCount = HasTickCount,
                TickCount = TickCount
            };
        }
    }

    /// <summary>
    /// Optional frame host service supplied to a plugin through the
    /// facade service provider (IFacadeServiceProviderV1). Host
    /// implementations must derive from MarshalByRefObject so they cross
    /// the AppDomain boundary by reference, not by value.
    ///
    /// The single method returns a NativeCallStatus plus the copied
    /// snapshot and an out reason (null exactly when the status is Ok).
    /// Ordinary rejections return a status instead of throwing. A null
    /// service reference (no host frame tail) means the facade reports
    /// Unsupported; implementations must never fabricate paused,
    /// loading, clock or tick state to fill that gap.
    /// </summary>
    public interface IFrameServiceV1
    {
        /// <summary>Reads one copied frame snapshot.</summary>
        NativeCallStatus GetFrameSnapshot(out FrameSnapshotV1 snapshot, out string reason);
    }
}
