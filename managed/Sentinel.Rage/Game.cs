using System;
using Sentinel.Managed.Contract;

namespace Rage
{
    /// <summary>
    /// Static facade over the bound local context. FrameCount and
    /// FrameTime keep their existing source (the context's read-only
    /// native service). Player, PlayerPedId, TimeScale,
    /// MaxWantedLevel, IsPaused, IsLoading, GameTime and TickCount are
    /// backed by the optional host player/frame snapshot services
    /// resolved through the facade service provider; without the
    /// corresponding service they throw Unsupported and never invent
    /// live title state. GameTime is returned only from an explicitly
    /// millisecond-qualified host clock and TickCount only from an
    /// explicit host tick sequence. GetHashKey stays Unsupported: the
    /// repository does not prove the exact name-hash algorithm,
    /// encoding and case rules against known pairs.
    /// </summary>
    public static class Game
    {
        /// <summary>One copied, partial host observation. Frame identifies the
        /// host export, age is monotonic sampler age at delivery. Neither is a
        /// game clock. The SupportedFields mask governs all meaningful values.</summary>
        public static PlayerSnapshotV1 GetPlayerObservation()
        {
            PlayerSnapshotV1 snapshot = FetchPlayerSnapshot("Game.GetPlayerObservation",
                PlayerServiceReasons.ServiceUnavailable);
            if (!snapshot.IsReadOnlyObservation)
                throw LocalCompatibility.Unsupported("Game.GetPlayerObservation", PlayerServiceReasons.PartialObservation);
            if (!PlayerObservationFields.IsValid(snapshot))
                throw LocalCompatibility.Failure(NativeCallStatus.BadState,
                    "Game.GetPlayerObservation", PlayerServiceReasons.MalformedObservation);
            return snapshot.Clone();
        }

        public static void LogTrivial(string message)
        {
            Sentinel.PluginContext context = LocalCompatibility.RequireContext();
            ILogSinkV1 log = context.Log;
            if (log == null)
            {
                throw LocalCompatibility.Unsupported("Game.LogTrivial");
            }
            log.Write(message);
        }

        public static uint FrameCount
        {
            get
            {
                Sentinel.PluginContext context = LocalCompatibility.RequireContext();
                INativeReadOnlyV1 game = context.Game;
                if (game == null)
                {
                    throw LocalCompatibility.Unsupported("Game.FrameCount");
                }
                ulong value = game.FrameCount;
                if (value > uint.MaxValue)
                {
                    throw BadState("Game.FrameCount");
                }
                checked
                {
                    return (uint)value;
                }
            }
        }

        public static float FrameTime
        {
            get
            {
                Sentinel.PluginContext context = LocalCompatibility.RequireContext();
                INativeReadOnlyV1 game = context.Game;
                if (game == null)
                {
                    throw LocalCompatibility.Unsupported("Game.FrameTime");
                }
                double value = game.FrameTime;
                if (double.IsNaN(value) || double.IsInfinity(value)
                    || value < 0.0 || value > (double)float.MaxValue)
                {
                    throw BadState("Game.FrameTime");
                }
                return (float)value;
            }
        }

        /// <summary>
        /// One real Player object backed by a single copied host player
        /// snapshot fetched for this access. Unsupported when no host
        /// player service is supplied; BadState when the host snapshot
        /// is incomplete or invalid (no entity is manufactured from an
        /// invalid snapshot).
        /// </summary>
        public static Player Player
        {
            get
            {
                const string operation = "Game.Player";
                IPlayerServiceV1 service;
                PlayerSnapshotV1 snapshot = FetchPlayerSnapshot(operation,
                    "Game.Player requires an optional host player service; no host player service was supplied.",
                    out service);
                ValidatePlayerSnapshot(snapshot, operation);
                Sentinel.PluginContext context = LocalCompatibility.RequireContext();
                Sentinel.World world = context.World;
                Ped playerPed;
                Vehicle vehicle;
                try
                {
                    playerPed = new Ped(world,
                        new Sentinel.EntityRef(snapshot.PlayerPedGeneration, snapshot.PlayerPedIssuance),
                        new SpawnSnapshot(new Sentinel.ModelKey(snapshot.PlayerPedModelKey),
                            new Sentinel.WorldPosition(snapshot.PlayerPedPosition.X,
                                snapshot.PlayerPedPosition.Y, snapshot.PlayerPedPosition.Z),
                            snapshot.PlayerPedHeadingDegrees));
                    vehicle = snapshot.HasVehicle
                        ? new Vehicle(world,
                            new Sentinel.EntityRef(snapshot.VehicleGeneration, snapshot.VehicleIssuance),
                            new SpawnSnapshot(new Sentinel.ModelKey(snapshot.VehicleModelKey),
                                new Sentinel.WorldPosition(snapshot.VehiclePosition.X,
                                    snapshot.VehiclePosition.Y, snapshot.VehiclePosition.Z),
                                snapshot.VehicleHeadingDegrees))
                        : null;
                }
                catch (ArgumentException)
                {
                    throw LocalCompatibility.Failure(NativeCallStatus.BadState, operation,
                        "The host player snapshot could not be validated into player entities.");
                }
                return new Player(context, service, playerPed, vehicle, snapshot.HasVehicle,
                    snapshot.Money, snapshot.WantedLevel, snapshot.MaxWantedLevel,
                    snapshot.TimeScale, snapshot.IsInvincible);
            }
        }

        /// <summary>
        /// The explicitly observed integer host ped id from the player
        /// snapshot, when the host supplied one. Unsupported when no
        /// host player service is supplied or the snapshot carries no
        /// observed integer id; an id is never derived from the opaque
        /// entity reference words.
        /// </summary>
        public static int PlayerPedId
        {
            get
            {
                PlayerSnapshotV1 snapshot = FetchPlayerSnapshot("Game.PlayerPedId",
                    "Game.PlayerPedId requires an explicitly observed integer host ped id from the host player service; no host player service was supplied.");
                if (!snapshot.HasPlayerPedId)
                {
                    throw LocalCompatibility.Unsupported("Game.PlayerPedId",
                        "Game.PlayerPedId requires an explicitly observed integer host ped id; the host player snapshot supplies none.");
                }
                return snapshot.PlayerPedId;
            }
        }

        /// <summary>The time scale from a freshly fetched host player snapshot.</summary>
        public static float TimeScale
        {
            get
            {
                PlayerSnapshotV1 snapshot = FetchPlayerSnapshot("Game.TimeScale",
                    "Game.TimeScale requires the host player service; no host player service was supplied.");
                if (!Finite(snapshot.TimeScale) || snapshot.TimeScale < 0f)
                {
                    throw LocalCompatibility.Failure(NativeCallStatus.BadState, "Game.TimeScale",
                        "The host player snapshot carries an invalid time scale.");
                }
                return snapshot.TimeScale;
            }
        }

        /// <summary>
        /// Sets the host time scale through the player service. Invalid
        /// values are rejected before the service is contacted and have
        /// no effect.
        /// </summary>
        public static void SetTimeScale(float timeScale)
        {
            const string operation = "Game.SetTimeScale";
            if (!Finite(timeScale) || timeScale < 0f)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Game.SetTimeScale requires a finite, non-negative time scale.");
            }
            IPlayerServiceV1 service = RequirePlayerService(operation,
                "Game.SetTimeScale requires the host player service; no host player service was supplied.");
            string reason;
            NativeCallStatus status = service.SetTimeScale(timeScale, out reason);
            CheckMutationStatus(status, operation, reason,
                "Game.SetTimeScale was refused by the host player service without supplying a reason.");
        }

        /// <summary>The maximum wanted level from a freshly fetched host player snapshot.</summary>
        public static int MaxWantedLevel
        {
            get
            {
                PlayerSnapshotV1 snapshot = FetchPlayerSnapshot("Game.MaxWantedLevel",
                    "Game.MaxWantedLevel requires the host player service; no host player service was supplied.");
                if (snapshot.MaxWantedLevel < PlayerServiceLimits.MinWantedLevel
                    || snapshot.MaxWantedLevel > PlayerServiceLimits.MaxWantedLevel)
                {
                    throw LocalCompatibility.Failure(NativeCallStatus.BadState, "Game.MaxWantedLevel",
                        "The host player snapshot carries an out-of-range maximum wanted level.");
                }
                return snapshot.MaxWantedLevel;
            }
        }

        /// <summary>
        /// Game time in milliseconds, only when the host frame snapshot
        /// supplies an explicitly millisecond-qualified clock.
        /// Unsupported otherwise; no counter is reinterpreted as a clock.
        /// </summary>
        public static uint GameTime
        {
            get
            {
                FrameSnapshotV1 snapshot = FetchFrameSnapshot("Game.GameTime",
                    "Game.GameTime requires an explicit millisecond game clock from the host frame service; no host frame service was supplied.");
                if (!snapshot.HasGameTimeMilliseconds)
                {
                    throw LocalCompatibility.Unsupported("Game.GameTime",
                        "Game.GameTime requires an explicit millisecond clock unit from the host; the host frame snapshot supplies no millisecond game time.");
                }
                return snapshot.GameTimeMilliseconds;
            }
        }

        /// <summary>
        /// The host tick sequence (host ticks, not a duration), only
        /// when the host frame snapshot supplies an explicit tick
        /// sequence. Unsupported otherwise; no frame value is
        /// reinterpreted as a tick count.
        /// </summary>
        public static ulong TickCount
        {
            get
            {
                FrameSnapshotV1 snapshot = FetchFrameSnapshot("Game.TickCount",
                    "Game.TickCount requires an explicit host tick sequence from the host frame service; no host frame service was supplied.");
                if (!snapshot.HasTickCount)
                {
                    throw LocalCompatibility.Unsupported("Game.TickCount",
                        "Game.TickCount requires an explicit host tick sequence; the host frame snapshot supplies no tick count.");
                }
                return snapshot.TickCount;
            }
        }

        /// <summary>The host-observed paused state from the frame snapshot service.</summary>
        public static bool IsPaused
        {
            get
            {
                FrameSnapshotV1 snapshot = FetchFrameSnapshot("Game.IsPaused",
                    "Game.IsPaused requires an explicit host frame snapshot service; no host frame service was supplied.");
                return snapshot.IsPaused;
            }
        }

        /// <summary>The host-observed loading state from the frame snapshot service.</summary>
        public static bool IsLoading
        {
            get
            {
                FrameSnapshotV1 snapshot = FetchFrameSnapshot("Game.IsLoading",
                    "Game.IsLoading requires an explicit host frame snapshot service; no host frame service was supplied.");
                return snapshot.IsLoading;
            }
        }

        /// <summary>
        /// Unsupported: the repository does not prove the exact local
        /// name-hash algorithm, encoding and case rules against known
        /// pairs, so no hash is computed.
        /// </summary>
        public static uint GetHashKey(string text)
        {
            throw LocalCompatibility.Unsupported("Game.GetHashKey",
                "The repository does not prove the exact name-hash algorithm, encoding and case rules against known pairs.");
        }

        internal static IPlayerServiceV1 RequirePlayerService(string operation, string absentReason)
        {
            return LocalCompatibility.RequireService<IPlayerServiceV1>(operation, absentReason);
        }

        // Maps a mutation service status through CheckStatus, except
        // that Fault reports MayHaveStarted=true: the host callback was
        // entered, so the mutation may have taken effect before the
        // fault. Every other status (including unknown values, which
        // CheckStatus maps to BadState) keeps MayHaveStarted=false.
        internal static void CheckMutationStatus(NativeCallStatus status, string operation,
            string reason, string fallbackReason)
        {
            try
            {
                LocalCompatibility.CheckStatus(status, operation,
                    string.IsNullOrEmpty(reason) ? fallbackReason : reason);
            }
            catch (Native.NativeCallException error)
            {
                if (status == NativeCallStatus.Fault)
                {
                    Native.NativeCallException wrapped =
                        new Native.NativeCallException(NativeCallStatus.Fault, operation, true);
                    object stored = error.Data["Reason"];
                    wrapped.Data["Reason"] = stored == null
                        ? (string.IsNullOrEmpty(reason) ? fallbackReason : reason)
                        : stored;
                    throw wrapped;
                }
                throw;
            }
        }

        private static PlayerSnapshotV1 FetchPlayerSnapshot(string operation, string absentReason)
        {
            IPlayerServiceV1 ignored;
            return FetchPlayerSnapshot(operation, absentReason, out ignored);
        }

        private static PlayerSnapshotV1 FetchPlayerSnapshot(string operation, string absentReason,
            out IPlayerServiceV1 service)
        {
            service = RequirePlayerService(operation, absentReason);
            PlayerSnapshotV1 snapshot;
            string reason;
            NativeCallStatus status = service.GetPlayerSnapshot(out snapshot, out reason);
            LocalCompatibility.CheckStatus(status, operation,
                string.IsNullOrEmpty(reason)
                    ? "The host player service refused the operation without supplying a reason."
                    : reason);
            if (snapshot == null)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.BadState, operation,
                    "The host player service returned Ok with a null player snapshot.");
            }
            if (snapshot.IsReadOnlyObservation && operation != "Game.GetPlayerObservation")
                throw LocalCompatibility.Unsupported(operation, PlayerServiceReasons.PartialObservation);
            return snapshot;
        }

        private static FrameSnapshotV1 FetchFrameSnapshot(string operation, string absentReason)
        {
            IFrameServiceV1 service =
                LocalCompatibility.RequireService<IFrameServiceV1>(operation, absentReason);
            FrameSnapshotV1 snapshot;
            string reason;
            NativeCallStatus status = service.GetFrameSnapshot(out snapshot, out reason);
            LocalCompatibility.CheckStatus(status, operation,
                string.IsNullOrEmpty(reason)
                    ? "The host frame service refused the operation without supplying a reason."
                    : reason);
            if (snapshot == null)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.BadState, operation,
                    "The host frame service returned Ok with a null frame snapshot.");
            }
            return snapshot;
        }

        private static void ValidatePlayerSnapshot(PlayerSnapshotV1 snapshot, string operation)
        {
            if (snapshot.PlayerPedGeneration == 0 || snapshot.PlayerPedIssuance == 0)
            {
                throw BadSnapshot(operation,
                    "The host player snapshot does not carry a valid opaque player-ped reference.");
            }
            if (snapshot.PlayerPedModelKey == 0)
            {
                throw BadSnapshot(operation,
                    "The host player snapshot does not carry a valid player-ped model key.");
            }
            if (!Finite(snapshot.PlayerPedPosition.X) || !Finite(snapshot.PlayerPedPosition.Y)
                || !Finite(snapshot.PlayerPedPosition.Z))
            {
                throw BadSnapshot(operation,
                    "The host player snapshot carries a non-finite player-ped position.");
            }
            if (!Finite(snapshot.PlayerPedHeadingDegrees))
            {
                throw BadSnapshot(operation,
                    "The host player snapshot carries a non-finite player-ped heading.");
            }
            if (snapshot.HasVehicle)
            {
                if (snapshot.VehicleGeneration == 0 || snapshot.VehicleIssuance == 0)
                {
                    throw BadSnapshot(operation,
                        "The host player snapshot claims a vehicle without a valid opaque vehicle reference.");
                }
                if (snapshot.VehicleModelKey == 0)
                {
                    throw BadSnapshot(operation,
                        "The host player snapshot claims a vehicle without a valid vehicle model key.");
                }
                if (!Finite(snapshot.VehiclePosition.X) || !Finite(snapshot.VehiclePosition.Y)
                    || !Finite(snapshot.VehiclePosition.Z))
                {
                    throw BadSnapshot(operation,
                        "The host player snapshot carries a non-finite vehicle position.");
                }
                if (!Finite(snapshot.VehicleHeadingDegrees))
                {
                    throw BadSnapshot(operation,
                        "The host player snapshot carries a non-finite vehicle heading.");
                }
            }
            else if (snapshot.VehicleGeneration != 0 || snapshot.VehicleIssuance != 0
                || snapshot.VehicleModelKey != 0 || snapshot.VehiclePosition.X != 0f
                || snapshot.VehiclePosition.Y != 0f || snapshot.VehiclePosition.Z != 0f
                || snapshot.VehicleHeadingDegrees != 0f)
            {
                throw BadSnapshot(operation,
                    "The host player snapshot reports no vehicle but carries stray vehicle fields.");
            }
            if (snapshot.Money < 0)
            {
                throw BadSnapshot(operation,
                    "The host player snapshot carries a negative money amount.");
            }
            if (snapshot.WantedLevel < PlayerServiceLimits.MinWantedLevel
                || snapshot.WantedLevel > PlayerServiceLimits.MaxWantedLevel)
            {
                throw BadSnapshot(operation,
                    "The host player snapshot carries an out-of-range wanted level.");
            }
            if (snapshot.MaxWantedLevel < PlayerServiceLimits.MinWantedLevel
                || snapshot.MaxWantedLevel > PlayerServiceLimits.MaxWantedLevel)
            {
                throw BadSnapshot(operation,
                    "The host player snapshot carries an out-of-range maximum wanted level.");
            }
            if (snapshot.WantedLevel > snapshot.MaxWantedLevel)
            {
                throw BadSnapshot(operation,
                    "The host player snapshot carries a wanted level above its maximum wanted level.");
            }
            if (!Finite(snapshot.TimeScale) || snapshot.TimeScale < 0f)
            {
                throw BadSnapshot(operation,
                    "The host player snapshot carries an invalid time scale.");
            }
        }

        private static Native.NativeCallException BadSnapshot(string operation, string reason)
        {
            return LocalCompatibility.Failure(NativeCallStatus.BadState, operation, reason);
        }

        internal static bool Finite(float value)
        {
            return value >= -float.MaxValue && value <= float.MaxValue;
        }

        private static Rage.Native.NativeCallException BadState(string operation)
        {
            return LocalCompatibility.Failure(NativeCallStatus.BadState, operation,
                operation == "Game.FrameCount"
                    ? "The host frame count exceeds the uint facade range."
                    : "The host frame time must be finite, nonnegative and representable as a float in seconds.");
        }
    }

    /// <summary>
    /// The local player as one copied host snapshot. Property getters
    /// return the snapshot values captured when Game.Player was read
    /// (PlayerPed and Vehicle are built from the snapshot's opaque
    /// host references and spawn metadata; the opaque words are never
    /// converted to engine handles). SetWantedLevel and SetTimeScale
    /// forward only to the exact originating context and player
    /// service captured when this object was produced, and only on
    /// host acceptance update the cached snapshot fields of this
    /// object; under any other binding they refuse as StaleRequest
    /// without contacting a service. No instance can be fabricated
    /// publicly.
    /// </summary>
    public sealed class Player
    {
        private readonly Sentinel.PluginContext _originatingContext;
        private readonly IPlayerServiceV1 _service;
        private readonly Ped _playerPed;
        private readonly Vehicle _vehicle;
        private readonly bool _hasVehicle;
        private readonly int _money;
        private int _wantedLevel;
        private readonly int _maxWantedLevel;
        private float _timeScale;
        private readonly bool _isInvincible;

        internal Player(Sentinel.PluginContext originatingContext, IPlayerServiceV1 service,
            Ped playerPed, Vehicle vehicle, bool hasVehicle, int money,
            int wantedLevel, int maxWantedLevel, float timeScale, bool isInvincible)
        {
            if (originatingContext == null) throw new ArgumentNullException("originatingContext");
            if (service == null) throw new ArgumentNullException("service");
            if (playerPed == null) throw new ArgumentNullException("playerPed");
            _originatingContext = originatingContext;
            _service = service;
            _playerPed = playerPed;
            _vehicle = vehicle;
            _hasVehicle = hasVehicle;
            _money = money;
            _wantedLevel = wantedLevel;
            _maxWantedLevel = maxWantedLevel;
            _timeScale = timeScale;
            _isInvincible = isInvincible;
        }

        /// <summary>The player ped built from the snapshot's opaque host reference.</summary>
        public Ped PlayerPed { get { return _playerPed; } }

        /// <summary>
        /// The current vehicle built from the snapshot's opaque host
        /// reference. Unsupported when the snapshot reports no vehicle.
        /// </summary>
        public Vehicle Vehicle
        {
            get
            {
                if (!_hasVehicle || _vehicle == null)
                {
                    throw LocalCompatibility.Unsupported("Player.Vehicle",
                        "Player.Vehicle requires a host-observed current vehicle; the host player snapshot reports none.");
                }
                return _vehicle;
            }
        }

        /// <summary>Queries the selected world independently of the optional player statistics service.</summary>
        public static Ped GetCharacter(WorldMode mode)
        {
            return World.GetPlayerPed(mode);
        }

        public bool TryGetVehicle(out Vehicle vehicle)
        {
            vehicle = _vehicle;
            return _hasVehicle;
        }

        public int Money { get { return _money; } }
        public int WantedLevel { get { return _wantedLevel; } }
        public int MaxWantedLevel { get { return _maxWantedLevel; } }
        public float TimeScale { get { return _timeScale; } }
        public bool IsInvincible { get { return _isInvincible; } }

        /// <summary>
        /// Sets the host wanted level. Values outside the accepted
        /// range, or above this snapshot's observed maximum wanted
        /// level, are rejected before any service is contacted and
        /// have no effect; the cached snapshot field changes only on
        /// host acceptance under the originating binding.
        /// </summary>
        public void SetWantedLevel(int wantedLevel)
        {
            const string operation = "Player.SetWantedLevel";
            if (wantedLevel < PlayerServiceLimits.MinWantedLevel
                || wantedLevel > PlayerServiceLimits.MaxWantedLevel)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Player.SetWantedLevel requires a wanted level between "
                    + PlayerServiceLimits.MinWantedLevel + " and "
                    + PlayerServiceLimits.MaxWantedLevel + ".");
            }
            if (wantedLevel > _maxWantedLevel)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Player.SetWantedLevel requires a wanted level no greater than the observed maximum wanted level "
                    + _maxWantedLevel + ".");
            }
            IPlayerServiceV1 service = RequireOwnService(operation,
                "Player.SetWantedLevel requires the host player service; no host player service was supplied.");
            string reason;
            NativeCallStatus status = service.SetWantedLevel(wantedLevel, out reason);
            Game.CheckMutationStatus(status, operation, reason,
                "Player.SetWantedLevel was refused by the host player service without supplying a reason.");
            _wantedLevel = wantedLevel;
        }

        /// <summary>
        /// Sets the host time scale. Invalid values are rejected before
        /// the service is contacted and have no effect; the cached
        /// snapshot field changes only on host acceptance.
        /// </summary>
        public void SetTimeScale(float timeScale)
        {
            const string operation = "Player.SetTimeScale";
            if (!Game.Finite(timeScale) || timeScale < 0f)
            {
                throw LocalCompatibility.Failure(NativeCallStatus.InvalidArgument, operation,
                    "Player.SetTimeScale requires a finite, non-negative time scale.");
            }
            IPlayerServiceV1 service = RequireOwnService(operation,
                "Player.SetTimeScale requires the host player service; no host player service was supplied.");
            string reason;
            NativeCallStatus status = service.SetTimeScale(timeScale, out reason);
            Game.CheckMutationStatus(status, operation, reason,
                "Player.SetTimeScale was refused by the host player service without supplying a reason.");
            _timeScale = timeScale;
        }

        // A Player may mutate only through the exact binding that
        // produced it: the same originating context instance and the
        // same player service instance. Outside any binding the
        // refusal stays the absent-service Unsupported for this
        // operation; a different context or service instance is
        // StaleRequest and no service callback is entered, so another
        // binding's host is never mutated through this snapshot (and
        // this snapshot's cache never changes under a foreign host).
        private IPlayerServiceV1 RequireOwnService(string operation, string absentReason)
        {
            Sentinel.PluginContext current;
            try
            {
                current = LocalCompatibility.RequireContext();
            }
            catch (Native.NativeCallException error)
            {
                if (error.Status == NativeCallStatus.Unsupported)
                {
                    throw LocalCompatibility.Unsupported(operation, absentReason);
                }
                throw;
            }
            if (!object.ReferenceEquals(current, _originatingContext))
            {
                throw LocalCompatibility.Failure(NativeCallStatus.StaleRequest, operation,
                    "Player mutations require the originating binding context; the current binding context differs from the context that produced this Player.");
            }
            IPlayerServiceV1 service = Game.RequirePlayerService(operation, absentReason);
            if (!object.ReferenceEquals(service, _service))
            {
                throw LocalCompatibility.Failure(NativeCallStatus.StaleRequest, operation,
                    "Player mutations require the originating host player service; the current binding supplied a different player service instance.");
            }
            return service;
        }
    }
}
