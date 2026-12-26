using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Default-domain optional input service (IInputServiceV1). It samples
    // through an injected IInputObservationSource: either a host/test
    // source that supplies focus, raw keys, a host control map and a
    // monotonic tick, or the built-in Win32 source below, which can
    // report raw keys only and only while a proven host window is the
    // foreground window.
    //
    // Focus gate (enforced here, before any key/control sample):
    //   Focused     -> sample the source.
    //   Unfocused   -> Ok with false/zero outs; the source is not sampled
    //                  for keys or controls and no edge cache advances.
    //   Unavailable -> Unsupported with the exact contract reason
    //                  InputServiceReasons.FocusUnavailable; the source
    //                  is not sampled. A source-supplied reason string is
    //                  deliberately discarded so the exact reason is
    //                  preserved end to end.
    // Unknown focus enum values from a source are BadState. Source
    // exceptions become Fault with InputServiceReasons.SourceFault.
    // Nothing retries.
    //
    // Control edges are per-tick and stable: the proxy asks the source
    // for its tick first; within one tick every query for a control
    // replays the cached effective value/pressed/disabled/edge results
    // without sampling the control again, and reading an edge never
    // consumes it. A new tick compares the freshly sampled effective
    // pressed state (value != 0, suppressed to false while disabled)
    // against the previous tick's, but only when that previous sample
    // is a valid baseline: a first observation establishes the
    // baseline with no edge claimed (never assumes previously
    // released), and any query that observes focus loss or unavailable
    // focus invalidates every stored baseline and stored edge (the
    // last sampled tick/level is retained for gap detection and
    // same-tick level stability, but the pre-loss pressed state is
    // never used as a previous tick again). The first focused sample
    // after reacquiring focus therefore re-baselines with no edge,
    // even for a control held throughout, and honest edges resume on
    // the next consecutive tick. The cached raw (pre-suppression)
    // sampled value also
    // backs IsDisabledControlPressed (raw nonzero while disabled),
    // which stays distinct from IsControlDisabled (the flag alone) and
    // from IsControlPressed (suppressed while disabled).
    //
    // Tick gaps are never papered over with a stale baseline: after the
    // first observation, an edge query is honest only when the current
    // sampled tick is exactly the previous sampled tick + 1. When
    // ticks were skipped — including ticks that passed unfocused or
    // focus-unavailable, which by design sample nothing — edge queries
    // refuse with NotReady and InputServiceReasons.TickGap for that
    // tick (stable on repeats within it), while level queries
    // (value/pressed/disabled/disabled-pressed) resynchronise the
    // cached baseline to the current tick so consecutive edges resume
    // on the next tick. A backwards tick is BadState and leaves the
    // cache untouched, as do focus-unavailable and unfocused queries.
    // The cache is bounded by InputServiceLimits.MaxTrackedControls.
    //
    // Context7 note: a Context7 lookup for Win32 GetAsyncKeyState /
    // GetForegroundWindow P/Invoke guidance was attempted on 2026-12-13
    // and the service returned a quota-exceeded error, so no Context7
    // documentation was available to cite. The declarations below use
    // the long-stable user32.dll signatures (the same foreground-window
    // query this repository's title-tick tooling already P/Invokes).
    // GetAsyncKeyState's high bit is the current down state; its low
    // "pressed since last call" bit is intentionally ignored, which
    // also keeps repeated calls from consuming anything.
    internal enum InputFocusState
    {
        Unavailable = 0,
        Unfocused = 1,
        Focused = 2
    }

    // Observation surface behind InputServiceProxy. Implementations are
    // host/test code in the default domain. The proxy calls
    // GetFocusState first and calls TrySampleKey / TryGetTick /
    // TrySampleControl only while focused; TrySetControlDisabled is not
    // focus-gated because it reads no keys. Returning false from a Try*
    // method means "this source cannot supply that observation" (no
    // control map, no tick, or no disable support); the proxy maps that
    // to the matching exact Unsupported reason.
    internal interface IInputObservationSource
    {
        InputFocusState GetFocusState(out string reason);

        bool TrySampleKey(int virtualKey, out bool isDown);

        bool TryGetTick(out ulong tickIndex);

        bool TrySampleControl(uint inputGroup, uint control,
            out float value, out bool disabled, out ulong tickIndex);

        bool TrySetControlDisabled(uint inputGroup, uint control, bool disabled);
    }

    // Raw-key observation through user32 only. It takes no key reading
    // unless the foreground window is proven to belong to the expected
    // host: an explicit expected window handle must match exactly,
    // otherwise the foreground window's process id must match the
    // expected host process id. With neither identifier configured the
    // focus state is Unavailable and GetAsyncKeyState is never called;
    // TrySampleKey re-checks focus defensively so even a direct caller
    // cannot raw-read while unfocused or unavailable. This source has
    // no host control map and no tick, so control queries through it
    // are Unsupported (ControlMapUnavailable) rather than fabricated.
    internal sealed class Win32InputObservationSource : IInputObservationSource
    {
        private readonly int _hostProcessId;
        private readonly IntPtr _hostWindowHandle;

        internal Win32InputObservationSource(int hostProcessId, IntPtr hostWindowHandle)
        {
            _hostProcessId = hostProcessId;
            _hostWindowHandle = hostWindowHandle;
        }

        public InputFocusState GetFocusState(out string reason)
        {
            reason = null;
            if (_hostProcessId <= 0 && _hostWindowHandle == IntPtr.Zero)
            {
                reason = InputServiceReasons.FocusUnavailable;
                return InputFocusState.Unavailable;
            }
            IntPtr foreground = GetForegroundWindow();
            if (foreground == IntPtr.Zero)
            {
                return InputFocusState.Unfocused;
            }
            if (_hostWindowHandle != IntPtr.Zero)
            {
                return foreground == _hostWindowHandle
                    ? InputFocusState.Focused
                    : InputFocusState.Unfocused;
            }
            uint processId;
            uint queried = GetWindowThreadProcessId(foreground, out processId);
            if (queried == 0 || processId == 0)
            {
                // The foreground window cannot be attributed to any
                // process, so focus is unproven rather than unfocused.
                reason = InputServiceReasons.FocusUnavailable;
                return InputFocusState.Unavailable;
            }
            return (int)processId == _hostProcessId
                ? InputFocusState.Focused
                : InputFocusState.Unfocused;
        }

        public bool TrySampleKey(int virtualKey, out bool isDown)
        {
            isDown = false;
            string reason;
            if (GetFocusState(out reason) != InputFocusState.Focused)
            {
                return false;
            }
            isDown = (GetAsyncKeyState(virtualKey) & 0x8000) != 0;
            return true;
        }

        public bool TryGetTick(out ulong tickIndex)
        {
            tickIndex = 0;
            return false;
        }

        public bool TrySampleControl(uint inputGroup, uint control,
            out float value, out bool disabled, out ulong tickIndex)
        {
            value = 0f;
            disabled = false;
            tickIndex = 0;
            return false;
        }

        public bool TrySetControlDisabled(uint inputGroup, uint control, bool disabled)
        {
            return false;
        }

        [DllImport("user32.dll")]
        private static extern IntPtr GetForegroundWindow();

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(
            IntPtr windowHandle, out uint processId);

        [DllImport("user32.dll")]
        private static extern short GetAsyncKeyState(int virtualKey);
    }

    internal sealed class InputServiceProxy : MarshalByRefObject, IInputServiceV1
    {
        private readonly IInputObservationSource _source;
        private readonly object _gate = new object();
        private readonly Dictionary<ulong, EdgeState> _controls =
            new Dictionary<ulong, EdgeState>();

        internal InputServiceProxy(IInputObservationSource source)
        {
            if (source == null)
            {
                throw new ArgumentNullException("source");
            }
            _source = source;
        }

        // Win32 raw-key source bound to a proven host process/window.
        // Pass a hostProcessId <= 0 together with IntPtr.Zero to get the
        // permanently unavailable-focus source (every query Unsupported).
        internal InputServiceProxy(int hostProcessId, IntPtr hostWindowHandle)
            : this(new Win32InputObservationSource(hostProcessId, hostWindowHandle))
        {
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        public NativeCallStatus IsKeyDown(int virtualKey, out bool isDown, out string reason)
        {
            isDown = false;
            reason = null;
            if (!IsValidVirtualKey(virtualKey))
            {
                reason = InputServiceReasons.InvalidVirtualKey;
                return NativeCallStatus.InvalidArgument;
            }
            lock (_gate)
            {
                try
                {
                    bool focused;
                    NativeCallStatus gate = GateFocus(out focused, out reason);
                    if (gate != NativeCallStatus.Ok)
                    {
                        return gate;
                    }
                    if (!focused)
                    {
                        return NativeCallStatus.Ok;
                    }
                    bool sampledDown;
                    if (!_source.TrySampleKey(virtualKey, out sampledDown))
                    {
                        // The source produced no sample under a proven
                        // focus (for example focus flipped between the
                        // gate and the raw read): never fabricate a key
                        // state, report the exact focus reason.
                        reason = InputServiceReasons.FocusUnavailable;
                        return NativeCallStatus.Unsupported;
                    }
                    isDown = sampledDown;
                    return NativeCallStatus.Ok;
                }
                catch (Exception)
                {
                    isDown = false;
                    reason = InputServiceReasons.SourceFault;
                    return NativeCallStatus.Fault;
                }
            }
        }

        public NativeCallStatus GetFocusState(out bool focused, out string reason)
        {
            focused = false;
            reason = null;
            lock (_gate)
            {
                try
                {
                    bool gateFocused;
                    NativeCallStatus gate = GateFocus(out gateFocused, out reason);
                    if (gate != NativeCallStatus.Ok)
                    {
                        return gate;
                    }
                    focused = gateFocused;
                    return NativeCallStatus.Ok;
                }
                catch (Exception)
                {
                    focused = false;
                    reason = InputServiceReasons.SourceFault;
                    return NativeCallStatus.Fault;
                }
            }
        }

        public NativeCallStatus GetControlValue(uint inputGroup, uint control,
            out float value, out string reason)
        {
            value = 0f;
            reason = null;
            bool ignoredPressed;
            bool ignoredJustPressed;
            bool ignoredJustReleased;
            bool ignoredDisabled;
            bool ignoredDisabledPressed;
            NativeCallStatus status = SampleControl(inputGroup, control, false, out value,
                out ignoredPressed, out ignoredJustPressed,
                out ignoredJustReleased, out ignoredDisabled,
                out ignoredDisabledPressed, out reason);
            return status;
        }

        public NativeCallStatus IsControlPressed(uint inputGroup, uint control,
            out bool pressed, out string reason)
        {
            pressed = false;
            reason = null;
            float value;
            bool justPressed;
            bool justReleased;
            bool disabled;
            bool ignoredDisabledPressed;
            NativeCallStatus status = SampleControl(inputGroup, control, false, out value,
                out pressed, out justPressed, out justReleased, out disabled,
                out ignoredDisabledPressed, out reason);
            return status;
        }

        public NativeCallStatus IsControlJustPressed(uint inputGroup, uint control,
            out bool justPressed, out string reason)
        {
            justPressed = false;
            reason = null;
            float value;
            bool pressed;
            bool justReleased;
            bool disabled;
            bool ignoredDisabledPressed;
            NativeCallStatus status = SampleControl(inputGroup, control, true, out value,
                out pressed, out justPressed, out justReleased, out disabled,
                out ignoredDisabledPressed, out reason);
            return status;
        }

        public NativeCallStatus IsControlJustReleased(uint inputGroup, uint control,
            out bool justReleased, out string reason)
        {
            justReleased = false;
            reason = null;
            float value;
            bool pressed;
            bool justPressed;
            bool disabled;
            bool ignoredDisabledPressed;
            NativeCallStatus status = SampleControl(inputGroup, control, true, out value,
                out pressed, out justPressed, out justReleased, out disabled,
                out ignoredDisabledPressed, out reason);
            return status;
        }

        public NativeCallStatus IsControlDisabled(uint inputGroup, uint control,
            out bool disabled, out string reason)
        {
            disabled = false;
            reason = null;
            float value;
            bool pressed;
            bool justPressed;
            bool justReleased;
            bool ignoredDisabledPressed;
            NativeCallStatus status = SampleControl(inputGroup, control, false, out value,
                out pressed, out justPressed, out justReleased, out disabled,
                out ignoredDisabledPressed, out reason);
            return status;
        }

        public NativeCallStatus IsDisabledControlPressed(uint inputGroup, uint control,
            out bool disabledPressed, out string reason)
        {
            disabledPressed = false;
            reason = null;
            float value;
            bool pressed;
            bool justPressed;
            bool justReleased;
            bool disabled;
            // A level query over the cached raw sample (focus-gated by
            // SampleControl like every other control query): true only
            // when that sample was nonzero while disabled. This is not
            // IsControlDisabled (the flag alone), nor IsControlPressed
            // (suppressed while disabled).
            NativeCallStatus status = SampleControl(inputGroup, control, false, out value,
                out pressed, out justPressed, out justReleased, out disabled,
                out disabledPressed, out reason);
            return status;
        }

        public NativeCallStatus SetControlDisabled(uint inputGroup, uint control,
            bool disabled, out string reason)
        {
            reason = null;
            NativeCallStatus status = ValidateControl(inputGroup, control, out reason);
            if (status != NativeCallStatus.Ok)
            {
                return status;
            }
            lock (_gate)
            {
                try
                {
                    // No keys are read here, so this is not focus-gated.
                    // The change is observed by the next tick's sample;
                    // the current tick's cached edges stay stable.
                    if (!_source.TrySetControlDisabled(inputGroup, control, disabled))
                    {
                        reason = InputServiceReasons.ControlDisableUnsupported;
                        return NativeCallStatus.Unsupported;
                    }
                    return NativeCallStatus.Ok;
                }
                catch (Exception)
                {
                    reason = InputServiceReasons.SourceFault;
                    return NativeCallStatus.Fault;
                }
            }
        }

        // One locked control observation. On Ok-false/zero (unfocused)
        // every out is false/zero and neither the source nor the edge
        // cache is touched beyond the focus query. edgesRequested
        // callers (JustPressed/JustReleased) refuse with NotReady when
        // the sampled tick is not exactly the previously sampled tick
        // + 1 for this control; level callers resynchronise instead.
        private NativeCallStatus SampleControl(uint inputGroup, uint control,
            bool edgesRequested,
            out float value, out bool pressed, out bool justPressed,
            out bool justReleased, out bool disabled, out bool disabledPressed,
            out string reason)
        {
            value = 0f;
            pressed = false;
            justPressed = false;
            justReleased = false;
            disabled = false;
            disabledPressed = false;
            reason = null;
            NativeCallStatus status = ValidateControl(inputGroup, control, out reason);
            if (status != NativeCallStatus.Ok)
            {
                return status;
            }
            lock (_gate)
            {
                try
                {
                    bool focused;
                    NativeCallStatus gate = GateFocus(out focused, out reason);
                    if (gate != NativeCallStatus.Ok)
                    {
                        return gate;
                    }
                    if (!focused)
                    {
                        return NativeCallStatus.Ok;
                    }

                    ulong tick;
                    if (!_source.TryGetTick(out tick))
                    {
                        reason = InputServiceReasons.ControlMapUnavailable;
                        return NativeCallStatus.Unsupported;
                    }

                    ulong key = ((ulong)inputGroup << 32) | control;
                    EdgeState state;
                    bool tracked = _controls.TryGetValue(key, out state);
                    if (tracked)
                    {
                        if (tick < state.Tick)
                        {
                            reason = InputServiceReasons.TickWentBackwards;
                            return NativeCallStatus.BadState;
                        }
                        if (tick == state.Tick)
                        {
                            if (edgesRequested && state.TickGap)
                            {
                                // This tick was reached across a gap; its
                                // refusal is stable for the whole tick.
                                reason = InputServiceReasons.TickGap;
                                return NativeCallStatus.NotReady;
                            }
                            value = state.Value;
                            pressed = state.CurrentPressed;
                            justPressed = state.JustPressed;
                            justReleased = state.JustReleased;
                            disabled = state.Disabled;
                            disabledPressed = state.Disabled && state.RawValue != 0f;
                            return NativeCallStatus.Ok;
                        }
                    }
                    else if (_controls.Count >= InputServiceLimits.MaxTrackedControls)
                    {
                        reason = InputServiceReasons.EdgeCacheLimit;
                        return NativeCallStatus.LimitExceeded;
                    }

                    float sampledValue;
                    bool sampledDisabled;
                    ulong sampledTick;
                    if (!_source.TrySampleControl(inputGroup, control,
                        out sampledValue, out sampledDisabled, out sampledTick))
                    {
                        reason = InputServiceReasons.ControlMapUnavailable;
                        return NativeCallStatus.Unsupported;
                    }
                    if (sampledTick != tick)
                    {
                        // The map sample belongs to a different tick than
                        // the tick it was taken under; trust neither.
                        reason = InputServiceReasons.TickMismatch;
                        return NativeCallStatus.BadState;
                    }
                    if (float.IsNaN(sampledValue) || float.IsInfinity(sampledValue)
                        || sampledValue < InputServiceLimits.MinControlValue
                        || sampledValue > InputServiceLimits.MaxControlValue)
                    {
                        reason = InputServiceReasons.InvalidControlValue;
                        return NativeCallStatus.BadState;
                    }

                    // tracked && tick > state.Tick here (backwards and
                    // same-tick returned above). Consecutive means tick
                    // is exactly the previous sampled tick + 1; written
                    // overflow-safely rather than as state.Tick + 1.
                    // An honest edge additionally needs a valid
                    // baseline: false on a first observation and after
                    // focus loss/unavailable invalidated baselines, so
                    // those samples only (re)establish the baseline
                    // (stored below) with no edge claimed. A tick gap
                    // takes precedence for edge queries (NotReady).
                    bool consecutiveTick = tracked && tick > state.Tick
                        && tick - state.Tick == 1UL;
                    bool tickGap = tracked && !consecutiveTick;
                    bool edgeHonest = tracked && consecutiveTick && state.HasBaseline;
                    bool previousPressed = edgeHonest && state.CurrentPressed;
                    float effectiveValue = sampledDisabled ? 0f : sampledValue;
                    bool effectivePressed = !sampledDisabled && sampledValue != 0f;
                    if (!tracked)
                    {
                        state = new EdgeState();
                        _controls.Add(key, state);
                    }
                    state.Tick = tick;
                    state.Value = effectiveValue;
                    state.RawValue = sampledValue;
                    state.CurrentPressed = effectivePressed;
                    state.Disabled = sampledDisabled;
                    state.TickGap = tickGap;
                    // This sample is the baseline for the next tick
                    // even when no edge is claimed for it (first
                    // observation, post-focus-loss reacquire, or gap
                    // resync).
                    state.HasBaseline = true;
                    // Across a gap, or from an invalid/absent baseline,
                    // no edge is claimed at all: the stale or unknown
                    // pre-sample pressed state is not a previous tick.
                    state.JustPressed = edgeHonest && effectivePressed && !previousPressed;
                    state.JustReleased = edgeHonest && !effectivePressed && previousPressed;

                    value = state.Value;
                    pressed = state.CurrentPressed;
                    justPressed = state.JustPressed;
                    justReleased = state.JustReleased;
                    disabled = state.Disabled;
                    disabledPressed = state.Disabled && state.RawValue != 0f;
                    if (edgesRequested && tickGap)
                    {
                        // The cache above resynchronises the baseline to
                        // this tick for level queries; the edge answer
                        // itself refuses, with zero outs, for this tick.
                        value = 0f;
                        pressed = false;
                        justPressed = false;
                        justReleased = false;
                        disabled = false;
                        disabledPressed = false;
                        reason = InputServiceReasons.TickGap;
                        return NativeCallStatus.NotReady;
                    }
                    return NativeCallStatus.Ok;
                }
                catch (Exception)
                {
                    value = 0f;
                    pressed = false;
                    justPressed = false;
                    justReleased = false;
                    disabled = false;
                    disabledPressed = false;
                    reason = InputServiceReasons.SourceFault;
                    return NativeCallStatus.Fault;
                }
            }
        }

        // Ok means focus is proven one way or the other (focused tells
        // which). Unsupported/BadState carry the exact proxy reason.
        // Any non-focused observation (unfocused, unavailable, or an
        // unknown focus value) invalidates all edge baselines: the
        // pre-loss pressed state must never be reused as a previous
        // tick after focus is reacquired. Last sampled tick/level
        // values are retained for gap detection and same-tick level
        // stability; stored edges for the current tick are cleared.
        // Callers hold _gate, so the cache cannot change under us.
        private NativeCallStatus GateFocus(out bool focused, out string reason)
        {
            focused = false;
            reason = null;
            string sourceReason;
            InputFocusState state = _source.GetFocusState(out sourceReason);
            switch (state)
            {
                case InputFocusState.Focused:
                    focused = true;
                    return NativeCallStatus.Ok;
                case InputFocusState.Unfocused:
                    InvalidateEdgeBaselines();
                    return NativeCallStatus.Ok;
                case InputFocusState.Unavailable:
                    InvalidateEdgeBaselines();
                    reason = InputServiceReasons.FocusUnavailable;
                    return NativeCallStatus.Unsupported;
                default:
                    InvalidateEdgeBaselines();
                    reason = InputServiceReasons.BadFocusState;
                    return NativeCallStatus.BadState;
            }
        }

        private void InvalidateEdgeBaselines()
        {
            foreach (EdgeState state in _controls.Values)
            {
                state.HasBaseline = false;
                state.JustPressed = false;
                state.JustReleased = false;
            }
        }

        private static bool IsValidVirtualKey(int virtualKey)
        {
            return virtualKey >= InputServiceLimits.MinVirtualKey
                && virtualKey <= InputServiceLimits.MaxVirtualKey;
        }

        private static NativeCallStatus ValidateControl(uint inputGroup, uint control,
            out string reason)
        {
            reason = null;
            if (inputGroup > InputServiceLimits.MaxInputGroup)
            {
                reason = InputServiceReasons.InvalidInputGroup;
                return NativeCallStatus.InvalidArgument;
            }
            if (control > InputServiceLimits.MaxControl)
            {
                reason = InputServiceReasons.InvalidControl;
                return NativeCallStatus.InvalidArgument;
            }
            return NativeCallStatus.Ok;
        }

        private sealed class EdgeState
        {
            internal ulong Tick;
            // Effective (disabled-suppressed) value reported to callers.
            internal float Value;
            // Raw mapped sample before suppression; backs
            // IsDisabledControlPressed (Disabled && RawValue != 0)
            // for the whole tick.
            internal float RawValue;
            internal bool CurrentPressed;
            internal bool Disabled;
            // CurrentPressed may serve as the previous-tick baseline
            // for an edge on the immediately following tick. False
            // before the first sample's baseline is established in
            // effect (new states) and after any observed focus
            // loss/unavailable invalidates baselines.
            internal bool HasBaseline;
            internal bool JustPressed;
            internal bool JustReleased;
            // This tick was reached across skipped host ticks, so its
            // edge queries refuse NotReady/TickGap.
            internal bool TickGap;
        }
    }
}
