using System;
using System.Diagnostics;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    internal interface IPlayerObservationDeliveryTimer
    {
        ulong ElapsedMilliseconds { get; }
        void Stop();
    }

    internal interface IPlayerObservationDeliveryTimerFactory
    {
        IPlayerObservationDeliveryTimer StartNew();
    }

    internal sealed class StopwatchPlayerObservationDeliveryTimerFactory : IPlayerObservationDeliveryTimerFactory
    {
        internal static readonly StopwatchPlayerObservationDeliveryTimerFactory Instance =
            new StopwatchPlayerObservationDeliveryTimerFactory();

        private StopwatchPlayerObservationDeliveryTimerFactory() { }

        public IPlayerObservationDeliveryTimer StartNew()
        {
            return new StopwatchPlayerObservationDeliveryTimer();
        }

        private sealed class StopwatchPlayerObservationDeliveryTimer : IPlayerObservationDeliveryTimer
        {
            private readonly Stopwatch _stopwatch = Stopwatch.StartNew();

            public ulong ElapsedMilliseconds { get { return (ulong)_stopwatch.ElapsedMilliseconds; } }
            public void Stop() { _stopwatch.Stop(); }
        }
    }

    internal sealed class ResidentPlayerObservationSource
    {
        internal const string EnvironmentVariable = "SENTINEL_PLAYER_OBSERVATIONS";
        private readonly IFacadeNativeCallbackV1 _callbacks;
        private readonly ulong _generation;
        private readonly IPlayerObservationDeliveryTimerFactory _timerFactory;

        internal ResidentPlayerObservationSource(IFacadeNativeCallbackV1 callbacks, ulong generation)
            : this(callbacks, generation, StopwatchPlayerObservationDeliveryTimerFactory.Instance)
        {
        }

        internal ResidentPlayerObservationSource(IFacadeNativeCallbackV1 callbacks, ulong generation,
            IPlayerObservationDeliveryTimerFactory timerFactory)
        {
            if (timerFactory == null) throw new ArgumentNullException("timerFactory");
            _callbacks = callbacks;
            _generation = generation;
            _timerFactory = timerFactory;
        }

        internal static bool Enabled
        {
            get { return Environment.GetEnvironmentVariable(EnvironmentVariable) == "1"; }
        }

        internal NativeCallStatus Read(out PlayerSnapshotV1 snapshot, out string reason)
        {
            snapshot = null;
            reason = PlayerServiceReasons.ServiceUnavailable;
            if (_callbacks == null) return NativeCallStatus.Unsupported;
            ulong[] words = new ulong[16];
            words[15] = _generation;
            ulong[] result;
            IPlayerObservationDeliveryTimer delivery = _timerFactory.StartNew();
            NativeCallStatus status = (NativeCallStatus)_callbacks.Invoke(40, words, null, out result);
            delivery.Stop();
            if (!NativeCallStatusInfo.IsKnown(status)) status = NativeCallStatus.BadState;
            if (status != NativeCallStatus.Ok)
            {
                reason = status == NativeCallStatus.NotReady ? PlayerServiceReasons.ObservationNotReady
                    : status == NativeCallStatus.NotFound ? PlayerServiceReasons.NoPlayer
                    : status == NativeCallStatus.StaleRequest ? PlayerServiceReasons.StaleGeneration
                    : status == NativeCallStatus.Unsupported ? PlayerServiceReasons.ServiceUnavailable
                    : PlayerServiceReasons.MalformedObservation;
                return status;
            }
            reason = PlayerServiceReasons.MalformedObservation;
            if (result == null || result.Length != 16 || result[0] != 1 || result[15] != _generation
                || result[9] > int.MaxValue) return NativeCallStatus.BadState;
            for (int i = 5; i <= 8; i++)
                if (result[i] > uint.MaxValue) return NativeCallStatus.BadState;
            for (int i = 10; i < 15; i++)
                if (result[i] != 0) return NativeCallStatus.BadState;
            PlayerSnapshotV1 observed = new PlayerSnapshotV1 {
                IsReadOnlyObservation = true, SupportedFields = PlayerObservationFields.Supported,
                ObservationGeneration = _generation, ObservationSequence = result[1],
                ObservationFrame = result[2], ObservationAgeMilliseconds = result[3],
                PlayerPedModelKey = result[4],
                PlayerPedPosition = new WorldPositionV1(FacadeWordCodec.FloatFromBits(result[5]),
                    FacadeWordCodec.FloatFromBits(result[6]), FacadeWordCodec.FloatFromBits(result[7])),
                PlayerPedHeadingDegrees = FacadeWordCodec.FloatFromBits(result[8]),
                ObservedHealth = (int)result[9]
            };
            if (!PlayerObservationFields.IsValid(observed)) return NativeCallStatus.BadState;
            ulong transportAge = delivery.ElapsedMilliseconds;
            if (transportAge > PlayerObservationFields.MaximumAgeMilliseconds - observed.ObservationAgeMilliseconds)
            {
                reason = PlayerServiceReasons.ObservationNotReady;
                return NativeCallStatus.NotReady;
            }
            observed.ObservationAgeMilliseconds += transportAge;
            snapshot = observed;
            reason = null;
            return NativeCallStatus.Ok;
        }
    }
}
