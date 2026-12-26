using System;
using System.Globalization;
using Sentinel.Managed.Contract;
using Rage.Native;

namespace Sentinel.Managed.Controls
{
    // Runs in the existing Controls profile, without exposing native/world tails.
    internal sealed class PlayerObservationSample
    {
        private int _attempts;
        private ulong _lastFrame;
        private ulong _lastSequence;

        internal void Tick(ILogSinkV1 log, ulong frame)
        {
            if (Environment.GetEnvironmentVariable("SENTINEL_PLAYER_OBSERVATIONS") != "1"
                || _attempts >= 12 || (_attempts != 0 && frame - _lastFrame < 120)) return;
            _attempts++;
            _lastFrame = frame;
            try
            {
                PlayerSnapshotV1 observation = Rage.Game.GetPlayerObservation();
                log.Write(string.Format(CultureInfo.InvariantCulture,
                    "player-observation sample={0} generation={1} sequence={2} export_frame={3} managed_frame={4} age_ms={5} supported=pose,health model={6:X16} position={7:R},{8:R},{9:R} heading={10:R} health={11} repeated={12}",
                    _attempts, observation.ObservationGeneration, observation.ObservationSequence,
                    observation.ObservationFrame, frame, observation.ObservationAgeMilliseconds,
                    observation.PlayerPedModelKey, observation.PlayerPedPosition.X,
                    observation.PlayerPedPosition.Y, observation.PlayerPedPosition.Z,
                    observation.PlayerPedHeadingDegrees, observation.ObservedHealth,
                    observation.ObservationSequence == _lastSequence));
                _lastSequence = observation.ObservationSequence;
            }
            catch (NativeCallException error)
            {
                string state = error.Status == NativeCallStatus.Unsupported ? "missing-provider"
                    : error.Status == NativeCallStatus.NotFound ? "no-player"
                    : error.Status == NativeCallStatus.NotReady ? "not-ready"
                    : error.Status == NativeCallStatus.StaleRequest ? "stale-generation"
                    : "failed";
                log.Write("player-observation state=" + state + " status=" + error.Status);
            }
        }
    }
}
