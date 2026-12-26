using System;

namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Exact, bounded rejection reasons for <see cref="IPlayerServiceV1"/>.
    /// Implementations return one of these strings (or null on Ok) in the
    /// out reason parameter; they never propagate arbitrary host text, so
    /// a reason stays bounded and stable across the boundary. The Rage
    /// facade surfaces the reason verbatim on the thrown
    /// NativeCallException (exception Data["Reason"]).
    /// </summary>
    public static class PlayerServiceReasons
    {
        /// <summary>The host supplied no player service tail behind this service.</summary>
        public const string ServiceUnavailable = "player service unavailable";

        /// <summary>
        /// A resident player service is installed but the host player
        /// observation is still pending: GetPlayerSnapshot answers
        /// NotReady with this reason and mutations answer Unsupported
        /// with this reason. No player state is fabricated.
        /// </summary>
        public const string PendingHost = "player snapshot pending host: no host player observation is available yet";
        public const string ObservationNotReady = "player observation not ready or older than 1000 ms";
        public const string NoPlayer = "player observation found no player";
        public const string StaleGeneration = "player observation generation or source is retired";
        public const string PartialObservation = "player observation supports pose and health only";
        public const string MalformedObservation = "player observation is malformed";

        /// <summary>Wanted level outside the accepted 0..6 range.</summary>
        public const string InvalidWantedLevel = "player invalid wanted level";

        /// <summary>Time scale was NaN, infinite or negative.</summary>
        public const string InvalidTimeScale = "player invalid time scale";
    }

    /// <summary>
    /// Validation bounds for player snapshot fields and mutations, shared
    /// by the host service, the bootstrap proxy and the Rage facade.
    /// </summary>
    public static class PlayerServiceLimits
    {
        public const int MinWantedLevel = 0;
        public const int MaxWantedLevel = 6;
    }

    /// <summary>
    /// Copied host observation of the local player. This is a snapshot,
    /// not live title state: the Rage facade fixes one snapshot into the
    /// Player object it returns, and only explicit Set calls change the
    /// host (and then the cached snapshot fields of that object).
    ///
    /// Entity identities are the host's opaque generation/issuance
    /// pairs, exactly as issued for spawned entities. They are never
    /// engine handles and must never be converted into one;
    /// <see cref="HasPlayerPedId"/> is the only integer ped identifier
    /// and is present only when the host explicitly observed an integer
    /// id. It is never derived from the opaque identity words.
    ///
    /// The explicit IsReadOnlyObservation subset carries only the fields in
    /// SupportedFields plus observation metadata. Unsupported fields must be
    /// zero and convey no observation; the full Rage.Player facade refuses
    /// this subset. Read it through Game.GetPlayerObservation instead.
    ///
    /// An original complete snapshot returned with Ok must be valid: a
    /// nonzero generation/issuance/model for the ped, finite ped
    /// position/heading, the same for the vehicle when
    /// <see cref="HasVehicle"/> is true (and every vehicle field zero
    /// when it is false), non-negative money, wanted and maximum wanted
    /// levels in the accepted range with wanted not above the maximum,
    /// and a finite non-negative time scale. Anything else is rejected
    /// by the facade as BadState without constructing any entity.
    /// </summary>
    [Serializable]
    public sealed class PlayerSnapshotV1
    {
        // These fields describe the explicit read-only subset. When false,
        // the original complete V1 player contract applies unchanged.
        public bool IsReadOnlyObservation { get; set; }
        public uint SupportedFields { get; set; }
        public ulong ObservationGeneration { get; set; }
        public ulong ObservationSequence { get; set; }
        public ulong ObservationFrame { get; set; }
        public ulong ObservationAgeMilliseconds { get; set; }
        public int ObservedHealth { get; set; }

        /// <summary>True only when <see cref="PlayerPedId"/> is an explicitly observed integer host id.</summary>
        public bool HasPlayerPedId { get; set; }

        /// <summary>The explicitly observed integer host ped id; meaningful only when <see cref="HasPlayerPedId"/>.</summary>
        public int PlayerPedId { get; set; }

        /// <summary>Opaque host generation word of the player ped reference; never an engine handle.</summary>
        public ulong PlayerPedGeneration { get; set; }

        /// <summary>Opaque host issuance word of the player ped reference; never an engine handle.</summary>
        public ulong PlayerPedIssuance { get; set; }

        public ulong PlayerPedModelKey { get; set; }
        public WorldPositionV1 PlayerPedPosition { get; set; }
        public float PlayerPedHeadingDegrees { get; set; }

        /// <summary>True only when the host observed a current vehicle for the player.</summary>
        public bool HasVehicle { get; set; }

        /// <summary>Opaque host generation word of the vehicle reference; never an engine handle.</summary>
        public ulong VehicleGeneration { get; set; }

        /// <summary>Opaque host issuance word of the vehicle reference; never an engine handle.</summary>
        public ulong VehicleIssuance { get; set; }

        public ulong VehicleModelKey { get; set; }
        public WorldPositionV1 VehiclePosition { get; set; }
        public float VehicleHeadingDegrees { get; set; }

        public int Money { get; set; }
        public int WantedLevel { get; set; }
        public int MaxWantedLevel { get; set; }
        public float TimeScale { get; set; }
        public bool IsInvincible { get; set; }

        /// <summary>
        /// An independent copy of every field (positions are values).
        /// Host adapters must hand out a clone, never the host-owned
        /// instance, so later host mutation cannot rewrite a snapshot
        /// already delivered across the boundary.
        /// </summary>
        public PlayerSnapshotV1 Clone()
        {
            return new PlayerSnapshotV1
            {
                IsReadOnlyObservation = IsReadOnlyObservation,
                SupportedFields = SupportedFields,
                ObservationGeneration = ObservationGeneration,
                ObservationSequence = ObservationSequence,
                ObservationFrame = ObservationFrame,
                ObservationAgeMilliseconds = ObservationAgeMilliseconds,
                ObservedHealth = ObservedHealth,
                HasPlayerPedId = HasPlayerPedId,
                PlayerPedId = PlayerPedId,
                PlayerPedGeneration = PlayerPedGeneration,
                PlayerPedIssuance = PlayerPedIssuance,
                PlayerPedModelKey = PlayerPedModelKey,
                PlayerPedPosition = PlayerPedPosition,
                PlayerPedHeadingDegrees = PlayerPedHeadingDegrees,
                HasVehicle = HasVehicle,
                VehicleGeneration = VehicleGeneration,
                VehicleIssuance = VehicleIssuance,
                VehicleModelKey = VehicleModelKey,
                VehiclePosition = VehiclePosition,
                VehicleHeadingDegrees = VehicleHeadingDegrees,
                Money = Money,
                WantedLevel = WantedLevel,
                MaxWantedLevel = MaxWantedLevel,
                TimeScale = TimeScale,
                IsInvincible = IsInvincible
            };
        }
    }

    public static class PlayerObservationFields
    {
        public const uint Pose = 1;
        public const uint Health = 2;
        public const uint Supported = Pose | Health;
        public const ulong MaximumAgeMilliseconds = 1000;

        public static bool IsValid(PlayerSnapshotV1 value)
        {
            return value != null && value.IsReadOnlyObservation
                && value.SupportedFields == Supported && value.ObservationGeneration != 0
                && value.ObservationSequence != 0 && value.ObservationAgeMilliseconds <= MaximumAgeMilliseconds
                && value.PlayerPedModelKey != 0 && value.ObservedHealth >= 0
                && Finite(value.PlayerPedPosition.X) && Finite(value.PlayerPedPosition.Y)
                && Finite(value.PlayerPedPosition.Z) && Finite(value.PlayerPedHeadingDegrees)
                && !value.HasPlayerPedId && value.PlayerPedId == 0
                && value.PlayerPedGeneration == 0 && value.PlayerPedIssuance == 0
                && !value.HasVehicle && value.VehicleGeneration == 0 && value.VehicleIssuance == 0
                && value.VehicleModelKey == 0 && value.VehiclePosition.X == 0
                && value.VehiclePosition.Y == 0 && value.VehiclePosition.Z == 0
                && value.VehicleHeadingDegrees == 0 && value.Money == 0 && value.WantedLevel == 0
                && value.MaxWantedLevel == 0 && value.TimeScale == 0 && !value.IsInvincible;
        }

        private static bool Finite(float value)
        {
            return !float.IsNaN(value) && !float.IsInfinity(value);
        }
    }

    /// <summary>
    /// Optional player host service supplied to a plugin through the
    /// facade service provider (IFacadeServiceProviderV1). Host
    /// implementations must derive from MarshalByRefObject so they cross
    /// the AppDomain boundary by reference, not by value.
    ///
    /// Every method returns a NativeCallStatus plus out values and an
    /// out reason (null exactly when the status is Ok). Ordinary
    /// rejections return a status instead of throwing; a Fault status
    /// (or a thrown exception, which the bootstrap proxy converts to
    /// Fault) means the host callback was entered, so a mutation may
    /// have taken effect. A null service reference (no host player
    /// tail) means the facade reports Unsupported; implementations must
    /// never fabricate a player snapshot to fill that gap.
    ///
    /// SetWantedLevel and SetTimeScale validate their argument before
    /// any host state is touched and have no effect when rejected.
    /// Acceptance (Ok) means the host applied the mutation; the facade
    /// then updates the cached snapshot fields of the Player object
    /// through which the call was made.
    /// </summary>
    public interface IPlayerServiceV1
    {
        /// <summary>Reads one copied snapshot, either complete V1 state or
        /// the explicitly marked read-only pose/health subset.</summary>
        NativeCallStatus GetPlayerSnapshot(out PlayerSnapshotV1 snapshot, out string reason);

        /// <summary>Sets the wanted level; accepted range is PlayerServiceLimits.MinWantedLevel..MaxWantedLevel.</summary>
        NativeCallStatus SetWantedLevel(int wantedLevel, out string reason);

        /// <summary>Sets the game time scale; must be finite and non-negative.</summary>
        NativeCallStatus SetTimeScale(float timeScale, out string reason);
    }
}
