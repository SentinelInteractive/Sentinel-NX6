using System;
using System.Windows.Forms;
using Sentinel.Managed.Contract;

namespace Rage
{
    /// <summary>
    /// Facade-map control identifiers (unsigned) for use with the
    /// Input control queries. These are the conventional identifier
    /// numbers this facade expects its host to map; they are NOT a
    /// verified title numbering claim (nothing here was live-verified
    /// against a title build, and offline notes cannot prove one).
    /// A host integration must explicitly supply a control map using
    /// these identifiers — group 0 (PlayerGroup) and these numbers —
    /// before any of them is meaningful, and must not use a constant
    /// whose map entry it has not supplied that way. VehicleAccelerate
    /// and VehicleBrake are aliases for VehicleForward/VehicleBack.
    /// </summary>
    public static class Control
    {
        public const uint PlayerGroup = 0U;

        // On foot (facade-map identifiers; see class summary).
        public const uint Sprint = 21U;
        public const uint Jump = 22U;
        public const uint Attack = 24U;
        public const uint Aim = 25U;
        public const uint MoveUpOnly = 32U;
        public const uint MoveDownOnly = 33U;
        public const uint MoveLeftOnly = 34U;
        public const uint MoveRightOnly = 35U;
        public const uint Duck = 36U;
        public const uint Pickup = 38U;
        public const uint Cover = 44U;
        public const uint Reload = 45U;

        // In a vehicle (facade-map identifiers; see class summary).
        public const uint VehicleLeft = 63U;
        public const uint VehicleRight = 64U;
        public const uint VehicleForward = 71U;
        public const uint VehicleAccelerate = 71U;
        public const uint VehicleBack = 72U;
        public const uint VehicleBrake = 72U;
        public const uint VehicleExit = 75U;
        public const uint VehicleHandbrake = 76U;
    }

    /// <summary>
    /// Input queries over the optional IInputServiceV1 bound through
    /// LocalCompatibility's facade service provider. Without that
    /// service every call throws NativeCallException Unsupported with
    /// reason "input service unavailable"; no key state is ever
    /// fabricated. The service's own rejections (including the exact
    /// focus-unavailable reason when no host foreground window is
    /// proven) propagate through LocalCompatibility.CheckStatus with
    /// the reason preserved on the exception. When the host window is
    /// merely unfocused the service answers Ok false/zero and no raw
    /// key is read. JustPressed/JustReleased are stable per-tick edges
    /// owned by the service, not consumed by reading them here; when
    /// host ticks were skipped between samples the service refuses
    /// those edge queries with NotReady (TickGap reason) for that tick
    /// rather than comparing against a stale baseline, and level
    /// queries resynchronise so consecutive edges resume next tick.
    /// Edges also require a baseline of two adjacent focused samples:
    /// a first observation, and the first focused sample after any
    /// observed focus loss, establishes the baseline with no edge
    /// claimed instead of assuming a prior pressed state.
    ///
    /// The legacy int overloads are preserved; negative group/control
    /// values are InvalidArgument before any service is contacted.
    /// The uint overloads accept the Rage.Control constants directly.
    /// </summary>
    public static class Input
    {
        public static bool IsKeyDown(Keys key)
        {
            return IsKeyDown((int)key);
        }

        public static bool IsKeyDown(int virtualKey)
        {
            const string operation = "Input.IsKeyDown";
            IInputServiceV1 service = RequireService(operation);
            bool isDown;
            string reason;
            NativeCallStatus status = service.IsKeyDown(virtualKey, out isDown, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
            return isDown;
        }

        /// <summary>
        /// Whether the proven host window is currently the foreground
        /// window. Unsupported (exact focus reason) when focus cannot
        /// be proven at all.
        /// </summary>
        public static bool HasFocus
        {
            get
            {
                const string operation = "Input.HasFocus";
                IInputServiceV1 service = RequireService(operation);
                bool focused;
                string reason;
                NativeCallStatus status = service.GetFocusState(out focused, out reason);
                LocalCompatibility.CheckStatus(status, operation, reason);
                return focused;
            }
        }

        public static float GetControlValue(uint inputGroup, uint control)
        {
            const string operation = "Input.GetControlValue";
            IInputServiceV1 service = RequireService(operation);
            float value;
            string reason;
            NativeCallStatus status = service.GetControlValue(inputGroup, control, out value, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
            if (float.IsNaN(value) || float.IsInfinity(value)
                || value < InputServiceLimits.MinControlValue
                || value > InputServiceLimits.MaxControlValue)
            {
                // A host service must not smuggle an out-of-contract
                // analog value past the facade on an Ok status.
                LocalCompatibility.CheckStatus(NativeCallStatus.BadState, operation,
                    InputServiceReasons.InvalidControlValue);
                return 0f;
            }
            return value;
        }

        public static float GetControlValue(int inputGroup, int control)
        {
            const string operation = "Input.GetControlValue";
            ValidateIntGroupControl(inputGroup, control, operation);
            return GetControlValue((uint)inputGroup, (uint)control);
        }

        public static bool IsControlPressed(uint inputGroup, uint control)
        {
            const string operation = "Input.IsControlPressed";
            IInputServiceV1 service = RequireService(operation);
            bool pressed;
            string reason;
            NativeCallStatus status = service.IsControlPressed(inputGroup, control, out pressed, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
            return pressed;
        }

        public static bool IsControlPressed(int inputGroup, int control)
        {
            const string operation = "Input.IsControlPressed";
            ValidateIntGroupControl(inputGroup, control, operation);
            return IsControlPressed((uint)inputGroup, (uint)control);
        }

        public static bool IsControlJustPressed(uint inputGroup, uint control)
        {
            const string operation = "Input.IsControlJustPressed";
            IInputServiceV1 service = RequireService(operation);
            bool justPressed;
            string reason;
            NativeCallStatus status = service.IsControlJustPressed(inputGroup, control, out justPressed, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
            return justPressed;
        }

        public static bool IsControlJustPressed(int inputGroup, int control)
        {
            const string operation = "Input.IsControlJustPressed";
            ValidateIntGroupControl(inputGroup, control, operation);
            return IsControlJustPressed((uint)inputGroup, (uint)control);
        }

        public static bool IsControlJustReleased(uint inputGroup, uint control)
        {
            const string operation = "Input.IsControlJustReleased";
            IInputServiceV1 service = RequireService(operation);
            bool justReleased;
            string reason;
            NativeCallStatus status = service.IsControlJustReleased(inputGroup, control, out justReleased, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
            return justReleased;
        }

        public static bool IsControlJustReleased(int inputGroup, int control)
        {
            const string operation = "Input.IsControlJustReleased";
            ValidateIntGroupControl(inputGroup, control, operation);
            return IsControlJustReleased((uint)inputGroup, (uint)control);
        }

        public static bool IsControlDisabled(uint inputGroup, uint control)
        {
            const string operation = "Input.IsControlDisabled";
            IInputServiceV1 service = RequireService(operation);
            bool disabled;
            string reason;
            NativeCallStatus status = service.IsControlDisabled(inputGroup, control, out disabled, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
            return disabled;
        }

        public static bool IsControlDisabled(int inputGroup, int control)
        {
            const string operation = "Input.IsControlDisabled";
            ValidateIntGroupControl(inputGroup, control, operation);
            return IsControlDisabled((uint)inputGroup, (uint)control);
        }

        /// <summary>
        /// Whether the raw mapped sample was nonzero while this control
        /// is disabled. Deliberately distinct from IsControlDisabled
        /// (the disabled flag alone, true even when released) and from
        /// IsControlPressed (suppressed to false while disabled).
        /// Focus-gated by the service like the other control queries:
        /// unfocused answers false with no sample taken.
        /// </summary>
        public static bool IsDisabledControlPressed(uint inputGroup, uint control)
        {
            const string operation = "Input.IsDisabledControlPressed";
            IInputServiceV1 service = RequireService(operation);
            bool disabledPressed;
            string reason;
            NativeCallStatus status = service.IsDisabledControlPressed(inputGroup, control, out disabledPressed, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
            return disabledPressed;
        }

        public static bool IsDisabledControlPressed(int inputGroup, int control)
        {
            const string operation = "Input.IsDisabledControlPressed";
            ValidateIntGroupControl(inputGroup, control, operation);
            return IsDisabledControlPressed((uint)inputGroup, (uint)control);
        }

        /// <summary>
        /// Asks the host control map to disable one control. The
        /// change is observed by later samples (pressed reads false
        /// and value reads 0 while disabled); it is not a raw key
        /// action and is not focus-gated by the service contract.
        /// </summary>
        public static void DisableControl(uint inputGroup, uint control)
        {
            SetControlDisabled(inputGroup, control, true, "Input.DisableControl");
        }

        public static void DisableControl(int inputGroup, int control)
        {
            ValidateIntGroupControl(inputGroup, control, "Input.DisableControl");
            DisableControl((uint)inputGroup, (uint)control);
        }

        /// <summary>Asks the host control map to re-enable one control.</summary>
        public static void EnableControl(uint inputGroup, uint control)
        {
            SetControlDisabled(inputGroup, control, false, "Input.EnableControl");
        }

        public static void EnableControl(int inputGroup, int control)
        {
            ValidateIntGroupControl(inputGroup, control, "Input.EnableControl");
            EnableControl((uint)inputGroup, (uint)control);
        }

        private static void SetControlDisabled(uint inputGroup, uint control,
            bool disabled, string operation)
        {
            IInputServiceV1 service = RequireService(operation);
            string reason;
            NativeCallStatus status = service.SetControlDisabled(inputGroup, control, disabled, out reason);
            LocalCompatibility.CheckStatus(status, operation, reason);
        }

        private static IInputServiceV1 RequireService(string operation)
        {
            return LocalCompatibility.RequireService<IInputServiceV1>(operation,
                InputServiceReasons.ServiceUnavailable);
        }

        // Negative int group/control cannot convert to the uint wire
        // form; reject as InvalidArgument before any service contact.
        // CheckStatus throws for InvalidArgument, so reaching the end
        // of this helper means both values were non-negative.
        private static void ValidateIntGroupControl(int inputGroup, int control, string operation)
        {
            if (inputGroup < 0)
            {
                LocalCompatibility.CheckStatus(NativeCallStatus.InvalidArgument, operation,
                    InputServiceReasons.InvalidInputGroup);
            }
            else if (control < 0)
            {
                LocalCompatibility.CheckStatus(NativeCallStatus.InvalidArgument, operation,
                    InputServiceReasons.InvalidControl);
            }
        }
    }
}
