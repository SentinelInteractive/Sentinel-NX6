namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Exact, bounded rejection reasons for <see cref="IInputServiceV1"/>.
    /// Implementations return one of these strings (or null on Ok) in the
    /// out reason parameter; they never propagate arbitrary host text, so
    /// a reason stays bounded and stable across the boundary. The Rage
    /// facade surfaces the reason verbatim on the thrown
    /// NativeCallException (exception Data["Reason"]).
    /// </summary>
    public static class InputServiceReasons
    {
        /// <summary>The facade had no provider or the provider returned no service.</summary>
        public const string ServiceUnavailable = "input service unavailable";

        /// <summary>Focus cannot be proven: no expected host window/process is configured, or the foreground window cannot be attributed to the host.</summary>
        public const string FocusUnavailable = "input focus unavailable: no proven host foreground window";

        /// <summary>Virtual-key code outside 1..254.</summary>
        public const string InvalidVirtualKey = "input invalid virtual key";

        /// <summary>Input group above the bound.</summary>
        public const string InvalidInputGroup = "input invalid input group";

        /// <summary>Control identifier above the bound.</summary>
        public const string InvalidControl = "input invalid control";

        /// <summary>A sampled control value was non-finite or outside -1..1.</summary>
        public const string InvalidControlValue = "input invalid control value";

        /// <summary>The observation source has no host control map (for example the raw Win32 key source).</summary>
        public const string ControlMapUnavailable = "input control map unavailable: no host control observation source";

        /// <summary>The observation source cannot change a control's disabled state.</summary>
        public const string ControlDisableUnsupported = "input control disable unsupported by observation source";

        /// <summary>The host control sample's tick moved backwards.</summary>
        public const string TickWentBackwards = "input observation tick went backwards";

        /// <summary>
        /// One or more host ticks were skipped between the last sampled
        /// tick for a control and the current tick, so no honest
        /// previous-tick edge exists. Edge queries refuse with NotReady
        /// and this reason; level queries resynchronise the baseline.
        /// </summary>
        public const string TickGap = "input observation tick gap: intermediate ticks were not sampled";

        /// <summary>The host control sample's tick disagrees with the tick it was taken under.</summary>
        public const string TickMismatch = "input observation tick mismatch";

        /// <summary>The per-tick edge cache already tracks the maximum number of controls.</summary>
        public const string EdgeCacheLimit = "input control edge cache limit exceeded";

        /// <summary>The observation source threw.</summary>
        public const string SourceFault = "input observation source fault";

        /// <summary>The observation source returned an unknown focus state.</summary>
        public const string BadFocusState = "input invalid focus state";
    }

    /// <summary>
    /// Validation bounds enforced before any observation source is
    /// sampled. Virtual keys are Win32 VK codes 1..254; groups and
    /// controls are small host-map identifiers; sampled control values
    /// are the usual digital 0/1 or analog -1..1 range.
    /// </summary>
    public static class InputServiceLimits
    {
        public const int MinVirtualKey = 1;
        public const int MaxVirtualKey = 254;
        public const uint MaxInputGroup = 255U;
        public const uint MaxControl = 1023U;
        public const float MinControlValue = -1f;
        public const float MaxControlValue = 1f;
        public const int MaxTrackedControls = 4096;
    }

    /// <summary>
    /// Optional input host service supplied to a plugin through the
    /// facade service provider. Host implementations must derive from
    /// MarshalByRefObject so they cross the AppDomain boundary by
    /// reference, not by value.
    ///
    /// Every method returns a NativeCallStatus plus an out value and an
    /// out reason (null exactly when the status is Ok). Ordinary
    /// rejections return a status instead of throwing. The rules that
    /// keep a missing host from being fabricated:
    ///
    /// - Unfocused (the host window is proven to exist but is not the
    ///   foreground window): Ok with false/zero outs. No raw key or
    ///   control observation is taken in this state.
    /// - Focus unavailable (no proven host foreground window):
    ///   Unsupported with reason InputServiceReasons.FocusUnavailable.
    ///   No raw key or control observation is taken in this state.
    /// - Invalid arguments are rejected before focus is even queried.
    /// - A disabled control reports value 0 and pressed false through
    ///   GetControlValue / IsControlPressed; its effective pressed state
    ///   participates in JustPressed / JustReleased edges like any other
    ///   sampled state. IsDisabledControlPressed is different: it asks
    ///   whether the raw mapped sample was nonzero while disabled. It is
    ///   not an alias for IsControlDisabled, which reports only the
    ///   disabled flag itself.
    /// - JustPressed / JustReleased are per-tick edges: repeated queries
    ///   within one host tick return the same edge, and the edge is
    ///   reported once per tick transition, not consumed by reading.
    ///   An edge is claimed only from two adjacent focused samples:
    ///   a first observation of a control establishes the baseline
    ///   with JustPressed/JustReleased false (it cannot prove a
    ///   transition by assuming previously released), and likewise
    ///   any observed focus loss or unavailable focus invalidates
    ///   edge baselines, so the first focused sample after reacquiring
    ///   focus re-establishes the baseline with no edge claimed even
    ///   if the control was held throughout. After a baseline exists,
    ///   an edge additionally requires the current sampled tick to be
    ///   exactly the previous sampled tick + 1 for that control.
    ///   If ticks were skipped (focused or not — unfocused/unavailable
    ///   periods do not sample, so they can create such a gap), edge
    ///   queries refuse with NotReady and reason
    ///   InputServiceReasons.TickGap for that tick instead of claiming
    ///   an edge against a stale baseline. Level queries
    ///   (GetControlValue, IsControlPressed, IsControlDisabled,
    ///   IsDisabledControlPressed) still answer for the current tick
    ///   and resynchronise the baseline, so consecutive-tick edges
    ///   resume on the next tick.
    /// </summary>
    public interface IInputServiceV1
    {
        /// <summary>Raw key state for one Win32 virtual-key code (1..254).</summary>
        NativeCallStatus IsKeyDown(int virtualKey, out bool isDown, out string reason);

        /// <summary>Whether the proven host window currently is the foreground window.</summary>
        NativeCallStatus GetFocusState(out bool focused, out string reason);

        /// <summary>Analog/digital value of one host-mapped control (0 when unfocused or disabled).</summary>
        NativeCallStatus GetControlValue(uint inputGroup, uint control, out float value, out string reason);

        /// <summary>Whether one host-mapped control is currently pressed.</summary>
        NativeCallStatus IsControlPressed(uint inputGroup, uint control, out bool pressed, out string reason);

        /// <summary>Per-tick edge: pressed now, not pressed at the previous sampled tick.</summary>
        NativeCallStatus IsControlJustPressed(uint inputGroup, uint control, out bool justPressed, out string reason);

        /// <summary>Per-tick edge: not pressed now, pressed at the previous sampled tick.</summary>
        NativeCallStatus IsControlJustReleased(uint inputGroup, uint control, out bool justReleased, out string reason);

        /// <summary>Whether the host control map currently marks this control disabled.</summary>
        NativeCallStatus IsControlDisabled(uint inputGroup, uint control, out bool disabled, out string reason);

        /// <summary>
        /// Whether the raw mapped sample for this control was nonzero
        /// while the control is disabled. True requires both facts;
        /// an enabled pressed control and a disabled released control
        /// both answer false. Focus gating matches the other control
        /// queries: unfocused answers Ok false with no sample taken,
        /// unavailable focus answers Unsupported.
        /// </summary>
        NativeCallStatus IsDisabledControlPressed(uint inputGroup, uint control, out bool disabledPressed, out string reason);

        /// <summary>Asks the host control map to disable or enable one control.</summary>
        NativeCallStatus SetControlDisabled(uint inputGroup, uint control, bool disabled, out string reason);
    }
}
