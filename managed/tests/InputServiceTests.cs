// Compilation: this file + Sentinel.Rage\*.cs sources +
// Sentinel.Managed.Bootstrap\InputServiceProxy.cs, referencing
// Sentinel.Managed.Contract.dll and Sentinel.PluginApi.dll
// (x64 exe, C#5). The parent supplies LocalCompatibility.Enter(
// context, provider), RequireService<T> and CheckStatus(status,
// operation, reason); the fake provider below implementing
// IFacadeServiceProviderV1.GetService(string fullInterfaceName)
// exposes the fake/proxy input service to the Rage facade.
//
// Coverage: the real InputServiceProxy over a counting fake
// observation source (focused success, unfocused no-raw-read,
// focus-unavailable exact reason, invalid keys/groups/controls,
// per-tick stable edges, disabled suppression, raw disabled-pressed,
// tick gaps refusing NotReady while level queries resynchronise, tick
// backwards and mismatch, missing control map/tick, source faults,
// and the Win32
// source with no proven host window), plus the Rage.Input facade
// over a fake IInputServiceV1 through the provider (success, absent
// service, focus, invalid, malformed host data). No live keyboard or
// title state is read: the Win32 case asserts only the
// no-proven-window gate, never a real key state.
using System;
using System.Collections.Generic;
using System.Windows.Forms;
using Sentinel.Managed.Contract;
using Sentinel.Managed.Bootstrap;

namespace Sentinel.Tests
{
    public static class InputServiceTests
    {
        private static int _assertions;

        private const string FocusUnavailableLiteral =
            "input focus unavailable: no proven host foreground window";
        private const string ServiceUnavailableLiteral = "input service unavailable";
        private const string TickGapLiteral =
            "input observation tick gap: intermediate ticks were not sampled";

        public static int Main()
        {
            List<KeyValuePair<string, Action>> tests = new List<KeyValuePair<string, Action>>();
            tests.Add(T("ProxyKeyFocusedSuccess", ProxyKeyFocusedSuccess));
            tests.Add(T("ProxyKeyUnfocusedNoRawRead", ProxyKeyUnfocusedNoRawRead));
            tests.Add(T("ProxyFocusUnavailableExactReason", ProxyFocusUnavailableExactReason));
            tests.Add(T("ProxyGetFocusStatePaths", ProxyGetFocusStatePaths));
            tests.Add(T("ProxyInvalidArgumentsNeverSample", ProxyInvalidArgumentsNeverSample));
            tests.Add(T("ProxyControlValuePressedSameTickStable", ProxyControlValuePressedSameTickStable));
            tests.Add(T("ProxyEdgesAdvancePerTick", ProxyEdgesAdvancePerTick));
            tests.Add(T("ProxyFirstObservationBaselineNoEdge", ProxyFirstObservationBaselineNoEdge));
            tests.Add(T("ProxyFocusLossReacquireBaseline", ProxyFocusLossReacquireBaseline));
            tests.Add(T("ProxyDisabledSuppressesValueAndEdges", ProxyDisabledSuppressesValueAndEdges));
            tests.Add(T("ProxyDisabledPressedRawWhileDisabled", ProxyDisabledPressedRawWhileDisabled));
            tests.Add(T("ProxyDisabledPressedFocusGating", ProxyDisabledPressedFocusGating));
            tests.Add(T("ProxyUnfocusedControlNoSampleNoEdgeAdvance", ProxyUnfocusedControlNoSampleNoEdgeAdvance));
            tests.Add(T("ProxyInvalidSampledValuesBadState", ProxyInvalidSampledValuesBadState));
            tests.Add(T("ProxyTickBackwardsAndMismatch", ProxyTickBackwardsAndMismatch));
            tests.Add(T("ProxyTickGapEdgeNotReadyLevelResync", ProxyTickGapEdgeNotReadyLevelResync));
            tests.Add(T("ProxyUnfocusedTickGapEdgeNotReady", ProxyUnfocusedTickGapEdgeNotReady));
            tests.Add(T("ProxyControlMapUnavailable", ProxyControlMapUnavailable));
            tests.Add(T("ProxySetControlDisabled", ProxySetControlDisabled));
            tests.Add(T("ProxySourceFaultsAndUnknownFocus", ProxySourceFaultsAndUnknownFocus));
            tests.Add(T("Win32NoProvenWindowUnsupported", Win32NoProvenWindowUnsupported));
            tests.Add(T("FacadeSuccessThroughProvider", FacadeSuccessThroughProvider));
            tests.Add(T("FacadeAbsentServiceUnsupportedExactReason", FacadeAbsentServiceUnsupportedExactReason));
            tests.Add(T("FacadeFocusUnavailableExactReason", FacadeFocusUnavailableExactReason));
            tests.Add(T("FacadeInvalidPaths", FacadeInvalidPaths));
            tests.Add(T("FacadeMalformedAndThrowingService", FacadeMalformedAndThrowingService));
            tests.Add(T("FacadeProxyIntegrationEdgesAndFocus", FacadeProxyIntegrationEdgesAndFocus));
            tests.Add(T("FacadeDisabledPressedAndTickGapIntegration", FacadeDisabledPressedAndTickGapIntegration));
            tests.Add(T("ControlConstantsPinned", ControlConstantsPinned));

            int failures = 0;
            foreach (KeyValuePair<string, Action> test in tests)
            {
                try
                {
                    test.Value();
                    Console.WriteLine("PASS " + test.Key);
                }
                catch (Exception ex)
                {
                    failures++;
                    Console.WriteLine("FAIL " + test.Key + ": " + ex.GetType().FullName + ": " + ex.Message);
                    Console.Error.WriteLine(ex.ToString());
                }
            }
            Console.WriteLine("InputServiceTests tests=" + tests.Count
                + " passed=" + (tests.Count - failures) + " failed=" + failures
                + " assertions=" + _assertions);
            return failures == 0 ? 0 : 1;
        }

        private static KeyValuePair<string, Action> T(string name, Action test)
        {
            return new KeyValuePair<string, Action>(name, test);
        }

        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new InvalidOperationException(message);
        }

        private static Rage.Native.NativeCallException ExpectNative(Action action,
            NativeCallStatus expected, string label)
        {
            return ExpectNativeCore(action, expected, false, label);
        }

        // Parent CheckStatus maps an unknown NativeCallStatus to
        // BadState with MayHaveStarted=true (a malformed host response
        // cannot prove nothing happened); known statuses keep false.
        private static Rage.Native.NativeCallException ExpectNativeMayHaveStarted(Action action,
            NativeCallStatus expected, string label)
        {
            return ExpectNativeCore(action, expected, true, label);
        }

        private static Rage.Native.NativeCallException ExpectNativeCore(Action action,
            NativeCallStatus expected, bool expectedMayHaveStarted, string label)
        {
            try
            {
                action();
            }
            catch (Rage.Native.NativeCallException ex)
            {
                Assert(ex.Status == expected,
                    label + " status expected " + expected + " got " + ex.Status);
                Assert(ex.MayHaveStarted == expectedMayHaveStarted,
                    label + " MayHaveStarted expected " + expectedMayHaveStarted
                    + " got " + ex.MayHaveStarted);
                return ex;
            }
            throw new InvalidOperationException(label + " did not throw");
        }

        private static void AssertReason(Rage.Native.NativeCallException ex, string expected, string label)
        {
            object raw = ex.Data["Reason"];
            string reason = raw as string;
            Assert(reason == expected,
                label + " reason expected <" + expected + "> got <" + (reason ?? "(null)") + ">");
        }

        private static Sentinel.PluginContext NewContext()
        {
            return new Sentinel.PluginContext(null, null);
        }

        // ----------------------------------------------------------------
        // InputServiceProxy over a counting fake observation source
        // ----------------------------------------------------------------

        private static void ProxyKeyFocusedSuccess()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.KeysDown[0x41] = true;
            source.KeysDown[0x42] = false;
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool isDown;
            string reason;
            Assert(proxy.IsKeyDown(0x41, out isDown, out reason) == NativeCallStatus.Ok
                && isDown && reason == null, "focused key down");
            Assert(proxy.IsKeyDown(0x42, out isDown, out reason) == NativeCallStatus.Ok
                && !isDown && reason == null, "focused key up");
            Assert(source.KeySampleCalls == 2 && source.FocusCalls == 2,
                "focused queries sampled exactly the asked keys");
        }

        private static void ProxyKeyUnfocusedNoRawRead()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Focus = InputFocusState.Unfocused;
            source.KeysDown[0x41] = true;
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool isDown;
            string reason;
            Assert(proxy.IsKeyDown(0x41, out isDown, out reason) == NativeCallStatus.Ok
                && !isDown && reason == null, "unfocused key reads Ok false");
            Assert(source.KeySampleCalls == 0, "unfocused key query raw-read a key");
            Assert(source.FocusCalls == 1, "unfocused key query must still ask focus");
        }

        private static void ProxyFocusUnavailableExactReason()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Focus = InputFocusState.Unavailable;
            source.FocusReason = "source junk that must not leak";
            source.KeysDown[0x41] = true;
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool isDown;
            string reason;
            Assert(proxy.IsKeyDown(0x41, out isDown, out reason) == NativeCallStatus.Unsupported
                && !isDown, "focus unavailable key status");
            Assert(reason == FocusUnavailableLiteral,
                "focus unavailable reason must be exact, got <" + (reason ?? "(null)") + ">");
            Assert(reason == InputServiceReasons.FocusUnavailable,
                "focus unavailable reason must be the contract constant");
            Assert(source.KeySampleCalls == 0, "focus-unavailable key query raw-read a key");

            float value;
            Assert(proxy.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Unsupported
                && value == 0f && reason == FocusUnavailableLiteral,
                "focus unavailable control status/reason/value");
            Assert(source.ControlSampleCalls == 0 && source.TickCalls == 0,
                "focus-unavailable control query sampled the map");
        }

        private static void ProxyGetFocusStatePaths()
        {
            FakeObservationSource source = new FakeObservationSource();
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool focused;
            string reason;
            Assert(proxy.GetFocusState(out focused, out reason) == NativeCallStatus.Ok
                && focused && reason == null, "focused state");
            source.Focus = InputFocusState.Unfocused;
            Assert(proxy.GetFocusState(out focused, out reason) == NativeCallStatus.Ok
                && !focused && reason == null, "unfocused state");
            source.Focus = InputFocusState.Unavailable;
            Assert(proxy.GetFocusState(out focused, out reason) == NativeCallStatus.Unsupported
                && !focused && reason == FocusUnavailableLiteral, "unavailable state exact reason");
            Assert(source.KeySampleCalls == 0 && source.ControlSampleCalls == 0,
                "focus queries never sample keys/controls");
        }

        private static void ProxyInvalidArgumentsNeverSample()
        {
            FakeObservationSource source = new FakeObservationSource();
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool flag;
            float value;
            string reason;
            Assert(proxy.IsKeyDown(0, out flag, out reason) == NativeCallStatus.InvalidArgument
                && !flag && reason == InputServiceReasons.InvalidVirtualKey, "vk 0 invalid");
            Assert(proxy.IsKeyDown(255, out flag, out reason) == NativeCallStatus.InvalidArgument
                && reason == "input invalid virtual key", "vk 255 invalid exact reason");
            Assert(proxy.IsKeyDown(-1, out flag, out reason) == NativeCallStatus.InvalidArgument
                && !flag, "vk -1 invalid");
            Assert(proxy.GetControlValue(256U, 1U, out value, out reason) == NativeCallStatus.InvalidArgument
                && value == 0f && reason == InputServiceReasons.InvalidInputGroup, "group 256 invalid");
            Assert(proxy.GetControlValue(0U, 1024U, out value, out reason) == NativeCallStatus.InvalidArgument
                && reason == "input invalid control", "control 1024 invalid exact reason");
            Assert(proxy.SetControlDisabled(0U, 1024U, true, out reason) == NativeCallStatus.InvalidArgument
                && reason == InputServiceReasons.InvalidControl, "set control 1024 invalid");
            Assert(source.FocusCalls == 0 && source.KeySampleCalls == 0
                && source.TickCalls == 0 && source.ControlSampleCalls == 0 && source.SetCalls == 0,
                "invalid arguments touched the observation source");
        }

        private static void ProxyControlValuePressedSameTickStable()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            source.ControlValue = 0.75f;
            InputServiceProxy proxy = new InputServiceProxy(source);
            float value;
            bool pressed;
            string reason;
            Assert(proxy.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Ok
                && value == 0.75f && reason == null, "control value focused");
            Assert(proxy.IsControlPressed(0U, 38U, out pressed, out reason) == NativeCallStatus.Ok
                && pressed, "control pressed from nonzero value");
            Assert(source.ControlSampleCalls == 1,
                "same-tick queries must replay the cached sample, not resample");
            // Even if the host map flickers mid-tick, the tick's reported
            // value stays the sampled one.
            source.ControlValue = 0.1f;
            Assert(proxy.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Ok
                && value == 0.75f, "same-tick value must be stable");
            Assert(source.ControlSampleCalls == 1, "same-tick stability resampled the map");
        }

        private static void ProxyEdgesAdvancePerTick()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            source.ControlValue = 1f;
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool flag;
            string reason;
            // First observation only establishes the baseline: a held
            // control on its first sampled tick proves no transition.
            Assert(proxy.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "first observation claims no just-pressed edge");
            Assert(proxy.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "first-tick no-edge repeats within the tick");
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "no just-released on the first tick");
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "first tick level still reads pressed");
            source.Tick = 2;
            Assert(proxy.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "held control is not just-pressed next tick");
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "held control stays pressed");
            source.Tick = 3;
            source.ControlValue = 0f;
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "release tick is a just-released edge");
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "just-released repeats within the tick");
            Assert(proxy.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "no just-pressed on the release tick");
            source.Tick = 4;
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "release edge lasts exactly one tick");
        }

        private static void ProxyFirstObservationBaselineNoEdge()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            source.ControlValue = 1f;
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool flag;
            string reason;
            Assert(proxy.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "held on first observation is not a fabricated just-pressed");
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "held on first observation is not a just-released");
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "first observation level reads pressed");
            source.Tick = 2;
            Assert(proxy.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "still held on the next consecutive tick: no edge");
            source.Tick = 3;
            source.ControlValue = 0f;
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "release after the baseline tick is a proven just-released");
        }

        private static void ProxyFocusLossReacquireBaseline()
        {
            // Same-tick reacquire: stored edge cleared, level stable.
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            source.ControlValue = 0f;
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool flag;
            float value;
            string reason;
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "prime baseline released at tick 1");
            source.Tick = 2;
            source.ControlValue = 1f;
            Assert(proxy.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "honest consecutive just-pressed at tick 2");
            int samplesBeforeLoss = source.ControlSampleCalls;
            source.Focus = InputFocusState.Unfocused;
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "observed focus loss answers Ok false");
            source.Focus = InputFocusState.Focused;
            Assert(proxy.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "same-tick reacquire does not resurrect the pre-loss edge");
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "same-tick level value remains stable after reacquire");
            Assert(proxy.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Ok
                && value == 1f, "same-tick sampled value remains stable");
            Assert(source.ControlSampleCalls == samplesBeforeLoss,
                "same-tick reacquire must not resample the control");
            source.Tick = 3;
            Assert(proxy.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "held at tick 3 against the re-established baseline: no edge");
            source.Tick = 4;
            source.ControlValue = 0f;
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "release at tick 4 is proven against the tick-3 baseline");

            // Press during loss, reacquire on the next (consecutive) tick.
            FakeObservationSource source2 = new FakeObservationSource();
            source2.Tick = 1;
            source2.ControlValue = 0f;
            InputServiceProxy proxy2 = new InputServiceProxy(source2);
            Assert(proxy2.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "prime released before loss");
            source2.Focus = InputFocusState.Unfocused;
            Assert(proxy2.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "focus loss observed");
            source2.Focus = InputFocusState.Focused;
            source2.Tick = 2;
            source2.ControlValue = 1f;
            Assert(proxy2.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "press across focus loss is not a fabricated just-pressed");
            Assert(proxy2.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "reacquired sample level reads pressed");
            source2.Tick = 3;
            source2.ControlValue = 0f;
            Assert(proxy2.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "release after reacquire baseline is proven");

            // Unavailable focus invalidates exactly like unfocused.
            FakeObservationSource source3 = new FakeObservationSource();
            source3.Tick = 1;
            source3.ControlValue = 1f;
            InputServiceProxy proxy3 = new InputServiceProxy(source3);
            Assert(proxy3.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "prime pressed before unavailable");
            source3.Focus = InputFocusState.Unavailable;
            Assert(proxy3.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Unsupported
                && reason == FocusUnavailableLiteral, "unavailable observed exactly");
            source3.Focus = InputFocusState.Focused;
            source3.Tick = 2;
            source3.ControlValue = 0f;
            Assert(proxy3.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "release across unavailable focus is not fabricated");
            source3.Tick = 3;
            source3.ControlValue = 1f;
            Assert(proxy3.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "press after the reacquire baseline is proven");
        }

        private static void ProxyDisabledSuppressesValueAndEdges()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            source.ControlValue = 1f;
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool flag;
            float value;
            string reason;
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "enabled pressed control");
            source.Tick = 2;
            source.ControlDisabled = true;
            Assert(proxy.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Ok
                && value == 0f, "disabled control value is suppressed to 0");
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "disabled control pressed is suppressed");
            Assert(proxy.IsControlDisabled(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "disabled control reports disabled");
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "disabling a pressed control is a release edge");
            source.Tick = 3;
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "disabled release edge lasts one tick");
            Assert(proxy.IsControlDisabled(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "control stays disabled");
        }

        private static void ProxyDisabledPressedRawWhileDisabled()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            source.ControlValue = 1f;
            source.ControlDisabled = true;
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool flag;
            float value;
            string reason;
            Assert(proxy.IsDisabledControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag && reason == null, "raw nonzero while disabled is disabled-pressed");
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "normal pressed stays suppressed while disabled");
            Assert(proxy.IsControlDisabled(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "disabled flag reads true (distinct from disabled-pressed)");
            Assert(proxy.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Ok
                && value == 0f, "value stays suppressed while disabled");
            // Same-tick stability comes from the cached raw sample.
            source.ControlValue = 0f;
            Assert(proxy.IsDisabledControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "disabled-pressed is stable within the tick");
            Assert(source.ControlSampleCalls == 1, "same-tick disabled-pressed resampled");
            source.Tick = 2;
            Assert(proxy.IsDisabledControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "disabled but raw zero is not disabled-pressed");
            Assert(proxy.IsControlDisabled(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "still disabled while released (flag alone)");
            source.Tick = 3;
            source.ControlValue = 1f;
            source.ControlDisabled = false;
            Assert(proxy.IsDisabledControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "enabled pressed is not disabled-pressed");
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "enabled pressed reads pressed normally");
        }

        private static void ProxyDisabledPressedFocusGating()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            source.ControlValue = 1f;
            source.ControlDisabled = true;
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool flag;
            string reason;
            source.Focus = InputFocusState.Unfocused;
            Assert(proxy.IsDisabledControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag && reason == null, "unfocused disabled-pressed is Ok false");
            Assert(source.KeySampleCalls == 0 && source.TickCalls == 0
                && source.ControlSampleCalls == 0,
                "unfocused disabled-pressed sampled nothing");
            source.Focus = InputFocusState.Unavailable;
            Assert(proxy.IsDisabledControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Unsupported
                && !flag && reason == FocusUnavailableLiteral,
                "unavailable disabled-pressed is exact Unsupported");
            Assert(source.ControlSampleCalls == 0, "unavailable disabled-pressed sampled the map");

            FakeObservationSource fresh = new FakeObservationSource();
            InputServiceProxy proxy2 = new InputServiceProxy(fresh);
            Assert(proxy2.IsDisabledControlPressed(256U, 38U, out flag, out reason) == NativeCallStatus.InvalidArgument
                && reason == InputServiceReasons.InvalidInputGroup,
                "disabled-pressed invalid group");
            Assert(proxy2.IsDisabledControlPressed(0U, 1024U, out flag, out reason) == NativeCallStatus.InvalidArgument
                && reason == InputServiceReasons.InvalidControl,
                "disabled-pressed invalid control");
            Assert(fresh.FocusCalls == 0 && fresh.ControlSampleCalls == 0,
                "invalid disabled-pressed touched the source");
        }

        private static void ProxyUnfocusedControlNoSampleNoEdgeAdvance()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            source.ControlValue = 1f;
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool flag;
            float value;
            string reason;
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "prime the edge cache pressed");
            source.Focus = InputFocusState.Unfocused;
            source.Tick = 2;
            int tickCalls = source.TickCalls;
            int controlCalls = source.ControlSampleCalls;
            Assert(proxy.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Ok
                && value == 0f && reason == null, "unfocused value is Ok 0");
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "unfocused pressed is Ok false");
            Assert(proxy.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "unfocused just-pressed is Ok false");
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "unfocused just-released is Ok false (cache not advanced)");
            Assert(proxy.IsControlDisabled(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "unfocused disabled is Ok false");
            Assert(source.TickCalls == tickCalls && source.ControlSampleCalls == controlCalls,
                "unfocused control queries sampled tick/map");
            source.Focus = InputFocusState.Focused;
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "refocused control sample resumes from the cached tick");
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "the unfocused gap did not fabricate a release edge");
        }

        private static void ProxyInvalidSampledValuesBadState()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            InputServiceProxy proxy = new InputServiceProxy(source);
            float[] invalid = new float[] { float.NaN, float.PositiveInfinity, float.NegativeInfinity, 1.5f, -1.5f };
            foreach (float sampled in invalid)
            {
                source.ControlValue = sampled;
                float value;
                string reason;
                Assert(proxy.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.BadState
                    && value == 0f && reason == InputServiceReasons.InvalidControlValue,
                    "invalid sampled value " + sampled + " must be BadState");
            }
            source.ControlValue = -1f;
            float okValue;
            string okReason;
            bool pressed;
            Assert(proxy.GetControlValue(0U, 38U, out okValue, out okReason) == NativeCallStatus.Ok
                && okValue == -1f, "analog -1 boundary is in range");
            Assert(proxy.IsControlPressed(0U, 38U, out pressed, out okReason) == NativeCallStatus.Ok
                && pressed, "nonzero analog value counts as pressed");
        }

        private static void ProxyTickBackwardsAndMismatch()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 5;
            source.ControlValue = 1f;
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool flag;
            string reason;
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "prime tick 5 pressed");
            int samples = source.ControlSampleCalls;
            source.Tick = 4;
            source.ControlValue = 0f;
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.BadState
                && !flag && reason == InputServiceReasons.TickWentBackwards,
                "backwards tick must be BadState with exact reason");
            Assert(source.ControlSampleCalls == samples,
                "backwards tick must not sample the control");
            source.Tick = 5;
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "returning to the cached tick replays the cache");
            Assert(source.ControlSampleCalls == samples,
                "cached tick replay must not resample");

            FakeObservationSource mismatched = new FakeObservationSource();
            mismatched.Tick = 7;
            mismatched.SampleTickOverride = true;
            mismatched.SampleTick = 8;
            mismatched.ControlValue = 1f;
            InputServiceProxy proxy2 = new InputServiceProxy(mismatched);
            float value;
            Assert(proxy2.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.BadState
                && value == 0f && reason == InputServiceReasons.TickMismatch,
                "sample tick mismatch must be BadState with exact reason");
        }

        private static void ProxyTickGapEdgeNotReadyLevelResync()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            source.ControlValue = 1f;
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool flag;
            float value;
            string reason;
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "prime baseline pressed at tick 1");
            // Tick 2 was never sampled for this control.
            source.Tick = 3;
            Assert(proxy.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.NotReady
                && !flag && reason == TickGapLiteral,
                "focused tick gap edge refuses NotReady with exact reason");
            Assert(reason == InputServiceReasons.TickGap, "tick gap reason is the contract constant");
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.NotReady
                && !flag && reason == TickGapLiteral,
                "tick gap just-released also refuses");
            Assert(proxy.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.NotReady,
                "tick gap refusal is stable within the gap tick");
            // Level queries still answer and resynchronise the baseline.
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "level pressed resyncs at the gap tick");
            Assert(proxy.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Ok
                && value == 1f, "level value resyncs at the gap tick");
            source.Tick = 4;
            source.ControlValue = 0f;
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "consecutive edge resumes after resync");
        }

        private static void ProxyUnfocusedTickGapEdgeNotReady()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            source.ControlValue = 1f;
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool flag;
            string reason;
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "prime baseline pressed at tick 1");
            source.Focus = InputFocusState.Unfocused;
            source.Tick = 4;
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "unfocused while ticks pass answers Ok false");
            source.Focus = InputFocusState.Focused;
            source.ControlValue = 0f;
            Assert(proxy.IsControlJustReleased(0U, 38U, out flag, out reason) == NativeCallStatus.NotReady
                && !flag && reason == TickGapLiteral,
                "release across an unfocused tick gap refuses NotReady, no fabricated edge");
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "level query resyncs after the unfocused gap");
            source.Tick = 5;
            source.ControlValue = 1f;
            Assert(proxy.IsControlJustPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "consecutive press after resync baseline is proven");
        }

        private static void ProxyControlMapUnavailable()
        {
            FakeObservationSource noTick = new FakeObservationSource();
            noTick.TickAvailable = false;
            InputServiceProxy proxy = new InputServiceProxy(noTick);
            float value;
            string reason;
            Assert(proxy.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Unsupported
                && value == 0f && reason == InputServiceReasons.ControlMapUnavailable,
                "missing tick is ControlMapUnavailable");
            Assert(noTick.ControlSampleCalls == 0, "missing tick must not sample the map");

            FakeObservationSource noMap = new FakeObservationSource();
            noMap.ControlAvailable = false;
            InputServiceProxy proxy2 = new InputServiceProxy(noMap);
            Assert(proxy2.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Unsupported
                && reason == "input control map unavailable: no host control observation source",
                "missing map is ControlMapUnavailable exact reason");
        }

        private static void ProxySetControlDisabled()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            source.ControlValue = 1f;
            InputServiceProxy proxy = new InputServiceProxy(source);
            string reason;
            Assert(proxy.SetControlDisabled(0U, 38U, true, out reason) == NativeCallStatus.Ok
                && reason == null, "set disabled Ok");
            Assert(source.SetCalls == 1 && source.LastSetGroup == 0U
                && source.LastSetControl == 38U && source.LastSetDisabled,
                "set disabled forwarded exactly once");
            source.Tick = 2;
            bool flag;
            Assert(proxy.IsControlDisabled(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && flag, "next tick observes the disabled state");
            Assert(proxy.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                && !flag, "disabled control does not press");

            FakeObservationSource readOnly = new FakeObservationSource();
            readOnly.SetAvailable = false;
            InputServiceProxy proxy2 = new InputServiceProxy(readOnly);
            Assert(proxy2.SetControlDisabled(0U, 38U, true, out reason) == NativeCallStatus.Unsupported
                && reason == InputServiceReasons.ControlDisableUnsupported,
                "unsupported set is exact Unsupported reason");
        }

        private static void ProxySourceFaultsAndUnknownFocus()
        {
            FakeObservationSource source = new FakeObservationSource();
            InputServiceProxy proxy = new InputServiceProxy(source);
            bool flag;
            string reason;
            source.ThrowOnKey = true;
            Assert(proxy.IsKeyDown(0x41, out flag, out reason) == NativeCallStatus.Fault
                && !flag && reason == InputServiceReasons.SourceFault, "throwing key source is Fault");
            source.ThrowOnKey = false;
            source.ThrowOnFocus = true;
            Assert(proxy.IsKeyDown(0x41, out flag, out reason) == NativeCallStatus.Fault
                && reason == "input observation source fault", "throwing focus source is Fault exact reason");
            Assert(proxy.GetFocusState(out flag, out reason) == NativeCallStatus.Fault
                && !flag, "throwing focus query is Fault");
            source.ThrowOnFocus = false;
            source.Focus = (InputFocusState)999;
            int keyCalls = source.KeySampleCalls;
            Assert(proxy.IsKeyDown(0x41, out flag, out reason) == NativeCallStatus.BadState
                && !flag && reason == InputServiceReasons.BadFocusState,
                "unknown focus enum is BadState");
            Assert(source.KeySampleCalls == keyCalls, "unknown focus must not sample keys");
            source.Focus = InputFocusState.Focused;
            source.ThrowOnTick = true;
            float value;
            Assert(proxy.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Fault
                && value == 0f && reason == InputServiceReasons.SourceFault,
                "throwing tick source is Fault");
            source.ThrowOnTick = false;
            source.ThrowOnControl = true;
            Assert(proxy.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Fault
                && reason == InputServiceReasons.SourceFault, "throwing control source is Fault");
            source.ThrowOnSet = true;
            Assert(proxy.SetControlDisabled(0U, 38U, true, out reason) == NativeCallStatus.Fault
                && reason == InputServiceReasons.SourceFault && source.SetCalls == 1,
                "throwing disable callback reports Fault without retry");
        }

        private static void Win32NoProvenWindowUnsupported()
        {
            // No host process id and no window handle: focus can never
            // be proven, so no Win32 key read may happen.
            InputServiceProxy proxy = new InputServiceProxy(0, IntPtr.Zero);
            bool flag;
            float value;
            string reason;
            Assert(proxy.IsKeyDown(0x41, out flag, out reason) == NativeCallStatus.Unsupported
                && !flag && reason == FocusUnavailableLiteral, "win32 unproven key gate");
            Assert(proxy.GetFocusState(out flag, out reason) == NativeCallStatus.Unsupported
                && !flag && reason == FocusUnavailableLiteral, "win32 unproven focus gate");
            Assert(proxy.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Unsupported
                && value == 0f && reason == FocusUnavailableLiteral,
                "win32 unproven control gate precedes the missing map");
            Assert(proxy.GetControlValue(256U, 38U, out value, out reason) == NativeCallStatus.InvalidArgument
                && reason == InputServiceReasons.InvalidInputGroup,
                "argument validation precedes the win32 focus gate");
            Assert(proxy.SetControlDisabled(0U, 38U, true, out reason) == NativeCallStatus.Unsupported
                && reason == InputServiceReasons.ControlDisableUnsupported,
                "win32 source cannot disable title controls");
        }

        // ----------------------------------------------------------------
        // Rage.Input facade through a fake provider / fake service
        // ----------------------------------------------------------------

        private static void FacadeSuccessThroughProvider()
        {
            FakeInputService fake = new FakeInputService();
            FakeProvider provider = new FakeProvider();
            provider.Service = fake;
            using (Rage.LocalCompatibility.Enter(NewContext(), provider))
            {
                fake.KeyDownValue = true;
                Assert(Rage.Input.IsKeyDown(Keys.A), "facade IsKeyDown(Keys.A)");
                Assert(provider.LastInterfaceName == "Sentinel.Managed.Contract.IInputServiceV1",
                    "provider must be asked for the exact IInputServiceV1 full name");
                Assert(fake.LastVirtualKey == (int)Keys.A, "facade forwarded the VK code");
                fake.KeyDownValue = false;
                Assert(!Rage.Input.IsKeyDown(0x42), "facade IsKeyDown(int) up");

                fake.FocusValue = true;
                Assert(Rage.Input.HasFocus, "facade HasFocus true");
                fake.FocusValue = false;
                Assert(!Rage.Input.HasFocus, "facade HasFocus false when unfocused");

                fake.ControlValue = 0.5f;
                Assert(Rage.Input.GetControlValue(0U, Rage.Control.Pickup) == 0.5f,
                    "facade GetControlValue uint with Control constant");
                Assert(Rage.Input.GetControlValue(0, 38) == 0.5f,
                    "facade GetControlValue legacy int overload");

                fake.PressedValue = true;
                Assert(Rage.Input.IsControlPressed(0, 1), "facade IsControlPressed legacy int");
                Assert(Rage.Input.IsControlPressed(0U, Rage.Control.Attack),
                    "facade IsControlPressed uint constant");
                Assert(fake.LastGroup == 0U && fake.LastControl == Rage.Control.Attack,
                    "facade forwarded group/control exactly");

                fake.JustPressedValue = true;
                Assert(Rage.Input.IsControlJustPressed(0U, Rage.Control.Jump),
                    "facade IsControlJustPressed uint");
                Assert(Rage.Input.IsControlJustPressed(0, 22),
                    "facade IsControlJustPressed int");

                fake.JustReleasedValue = true;
                Assert(Rage.Input.IsControlJustReleased(0U, Rage.Control.Reload),
                    "facade IsControlJustReleased uint");
                Assert(Rage.Input.IsControlJustReleased(0, 45),
                    "facade IsControlJustReleased int");

                fake.DisabledValue = true;
                Assert(Rage.Input.IsControlDisabled(0U, Rage.Control.Cover),
                    "facade IsControlDisabled uint");
                Assert(Rage.Input.IsControlDisabled(0, 44),
                    "facade IsControlDisabled int");

                fake.DisabledPressedValue = true;
                Assert(Rage.Input.IsDisabledControlPressed(0U, Rage.Control.Cover),
                    "facade IsDisabledControlPressed uint");
                Assert(Rage.Input.IsDisabledControlPressed(0, 44),
                    "facade IsDisabledControlPressed int");
                Assert(fake.LastGroup == 0U && fake.LastControl == Rage.Control.Cover,
                    "facade disabled-pressed forwarded group/control");
                fake.DisabledPressedValue = false;
                Assert(!Rage.Input.IsDisabledControlPressed(0U, Rage.Control.Cover),
                    "facade IsDisabledControlPressed false when raw released");

                Rage.Input.DisableControl(0U, Rage.Control.Pickup);
                Assert(fake.SetCalls == 1 && fake.LastSetDisabled
                    && fake.LastSetControl == Rage.Control.Pickup, "facade DisableControl");
                Rage.Input.EnableControl(0, 38);
                Assert(fake.SetCalls == 2 && !fake.LastSetDisabled
                    && fake.LastSetGroup == 0U && fake.LastSetControl == 38U,
                    "facade EnableControl int");
            }
        }

        private static void FacadeAbsentServiceUnsupportedExactReason()
        {
            FakeProvider provider = new FakeProvider();
            provider.Service = null;
            using (Rage.LocalCompatibility.Enter(NewContext(), provider))
            {
                Rage.Native.NativeCallException ex = ExpectNative(
                    delegate { Rage.Input.IsKeyDown(Keys.F5); },
                    NativeCallStatus.Unsupported, "absent service IsKeyDown");
                Assert(ex.Operation == "Input.IsKeyDown", "absent service operation");
                AssertReason(ex, ServiceUnavailableLiteral, "absent service");
                Assert(provider.Calls == 1
                    && provider.LastInterfaceName == "Sentinel.Managed.Contract.IInputServiceV1",
                    "absent service provider queried exactly once with the full name");
            }
            using (Rage.LocalCompatibility.Enter(NewContext()))
            {
                Rage.Native.NativeCallException ex = ExpectNative(
                    delegate { Rage.Input.IsControlPressed(0, 1); },
                    NativeCallStatus.Unsupported, "no provider IsControlPressed");
                AssertReason(ex, ServiceUnavailableLiteral, "no provider");
            }
            Rage.Native.NativeCallException outside = ExpectNative(
                delegate { Rage.Input.IsKeyDown(Keys.A); },
                NativeCallStatus.Unsupported, "outside binding IsKeyDown");
            AssertReason(outside, ServiceUnavailableLiteral, "outside binding");
        }

        private static void FacadeFocusUnavailableExactReason()
        {
            FakeInputService fake = new FakeInputService();
            fake.KeyStatus = NativeCallStatus.Unsupported;
            fake.ErrorReason = InputServiceReasons.FocusUnavailable;
            FakeProvider provider = new FakeProvider();
            provider.Service = fake;
            using (Rage.LocalCompatibility.Enter(NewContext(), provider))
            {
                Rage.Native.NativeCallException ex = ExpectNative(
                    delegate { Rage.Input.IsKeyDown(Keys.A); },
                    NativeCallStatus.Unsupported, "facade focus unavailable key");
                Assert(ex.Operation == "Input.IsKeyDown", "focus key operation");
                AssertReason(ex, FocusUnavailableLiteral, "facade focus key");

                fake.FocusStatus = NativeCallStatus.Unsupported;
                ex = ExpectNative(
                    delegate { GC.KeepAlive(Rage.Input.HasFocus); },
                    NativeCallStatus.Unsupported, "facade focus unavailable HasFocus");
                Assert(ex.Operation == "Input.HasFocus", "focus HasFocus operation");
                AssertReason(ex, FocusUnavailableLiteral, "facade focus HasFocus");
            }
        }

        private static void FacadeInvalidPaths()
        {
            FakeInputService fake = new FakeInputService();
            FakeProvider provider = new FakeProvider();
            provider.Service = fake;
            using (Rage.LocalCompatibility.Enter(NewContext(), provider))
            {
                Rage.Native.NativeCallException ex = ExpectNative(
                    delegate { Rage.Input.IsControlPressed(-1, 38); },
                    NativeCallStatus.InvalidArgument, "negative int group");
                Assert(ex.Operation == "Input.IsControlPressed", "negative group operation");
                AssertReason(ex, "input invalid input group", "negative group");

                ex = ExpectNative(
                    delegate { Rage.Input.IsControlJustPressed(0, -1); },
                    NativeCallStatus.InvalidArgument, "negative int control");
                AssertReason(ex, "input invalid control", "negative control");

                ex = ExpectNative(
                    delegate { Rage.Input.GetControlValue(-1, 0); },
                    NativeCallStatus.InvalidArgument, "negative int group value");
                AssertReason(ex, InputServiceReasons.InvalidInputGroup, "negative group value");

                ex = ExpectNative(
                    delegate { Rage.Input.DisableControl(0, -1); },
                    NativeCallStatus.InvalidArgument, "negative int disable control");
                Assert(ex.Operation == "Input.DisableControl", "negative disable operation");

                ex = ExpectNative(
                    delegate { Rage.Input.IsDisabledControlPressed(-1, 38); },
                    NativeCallStatus.InvalidArgument, "negative int disabled-pressed group");
                Assert(ex.Operation == "Input.IsDisabledControlPressed",
                    "negative disabled-pressed operation");
                AssertReason(ex, InputServiceReasons.InvalidInputGroup,
                    "negative disabled-pressed group");

                ex = ExpectNative(
                    delegate { Rage.Input.IsDisabledControlPressed(0, -1); },
                    NativeCallStatus.InvalidArgument, "negative int disabled-pressed control");
                AssertReason(ex, "input invalid control", "negative disabled-pressed control");

                Assert(fake.PressedCalls == 0 && fake.JustPressedCalls == 0
                    && fake.ValueCalls == 0 && fake.SetCalls == 0
                    && fake.DisabledPressedCalls == 0 && provider.Calls == 0,
                    "negative int arguments must not contact provider or service");

                fake.PressedStatus = NativeCallStatus.InvalidArgument;
                fake.ErrorReason = InputServiceReasons.InvalidInputGroup;
                ex = ExpectNative(
                    delegate { Rage.Input.IsControlPressed(256U, 1U); },
                    NativeCallStatus.InvalidArgument, "uint group above bound via service");
                AssertReason(ex, "input invalid input group", "uint group bound");
                Assert(fake.PressedCalls == 1, "uint invalid must reach the service exactly once");
            }
        }

        private static void FacadeMalformedAndThrowingService()
        {
            FakeInputService fake = new FakeInputService();
            FakeProvider provider = new FakeProvider();
            provider.Service = fake;
            using (Rage.LocalCompatibility.Enter(NewContext(), provider))
            {
                fake.ControlValue = float.NaN;
                Rage.Native.NativeCallException ex = ExpectNative(
                    delegate { GC.KeepAlive(Rage.Input.GetControlValue(0U, 38U)); },
                    NativeCallStatus.BadState, "Ok NaN value");
                AssertReason(ex, InputServiceReasons.InvalidControlValue, "Ok NaN value");

                fake.KeyStatus = (NativeCallStatus)999;
                fake.ErrorReason = "whatever the host said";
                // Unknown status: CheckStatus maps to BadState with
                // MayHaveStarted=true and its own exact reason.
                ex = ExpectNativeMayHaveStarted(
                    delegate { Rage.Input.IsKeyDown(Keys.A); },
                    NativeCallStatus.BadState, "unknown service status");
                Assert(ex.Operation == "Input.IsKeyDown", "unknown status operation");
                AssertReason(ex, "The host returned an unknown NativeCallStatus.",
                    "unknown service status");

                fake.KeyStatus = NativeCallStatus.Fault;
                fake.ErrorReason = InputServiceReasons.SourceFault;
                ex = ExpectNative(
                    delegate { Rage.Input.IsKeyDown(Keys.A); },
                    NativeCallStatus.Fault, "service Fault status");
                AssertReason(ex, "input observation source fault", "service Fault");

                fake.ThrowOnKey = true;
                int callsBefore = fake.KeyCalls;
                bool threwRaw = false;
                try { Rage.Input.IsKeyDown(Keys.A); }
                catch (Rage.Native.NativeCallException) { threwRaw = false; }
                catch (InvalidOperationException thrown)
                {
                    threwRaw = thrown.Message == "synthetic input fault";
                }
                Assert(threwRaw && fake.KeyCalls == callsBefore + 1,
                    "throwing service must propagate raw exactly once");
            }
        }

        private static void FacadeProxyIntegrationEdgesAndFocus()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            source.ControlValue = 1f;
            source.KeysDown[0x41] = true;
            InputServiceProxy proxy = new InputServiceProxy(source);
            FakeProvider provider = new FakeProvider();
            provider.Service = proxy;
            using (Rage.LocalCompatibility.Enter(NewContext(), provider))
            {
                Assert(Rage.Input.IsKeyDown(Keys.A), "integration key down focused");
                Assert(Rage.Input.HasFocus, "integration HasFocus focused");
                Assert(!Rage.Input.IsControlJustPressed(0U, Rage.Control.Pickup),
                    "integration first observation establishes baseline, no edge");
                Assert(!Rage.Input.IsControlJustPressed(0U, Rage.Control.Pickup),
                    "integration first-tick no-edge stable same tick");
                source.Tick = 2;
                Assert(!Rage.Input.IsControlJustPressed(0U, Rage.Control.Pickup),
                    "integration held next tick");
                source.ControlValue = 0f;
                source.Tick = 3;
                Assert(Rage.Input.IsControlJustReleased(0U, Rage.Control.Pickup),
                    "integration just-released on release tick");

                source.Focus = InputFocusState.Unfocused;
                Assert(!Rage.Input.IsKeyDown(Keys.A),
                    "integration unfocused key is false, not an exception");
                Assert(!Rage.Input.HasFocus, "integration unfocused HasFocus false");
                Assert(Rage.Input.GetControlValue(0U, Rage.Control.Pickup) == 0f,
                    "integration unfocused value 0");

                source.Focus = InputFocusState.Unavailable;
                Rage.Native.NativeCallException ex = ExpectNative(
                    delegate { Rage.Input.IsKeyDown(Keys.A); },
                    NativeCallStatus.Unsupported, "integration focus unavailable");
                AssertReason(ex, FocusUnavailableLiteral, "integration focus unavailable");
            }
        }

        private static void FacadeDisabledPressedAndTickGapIntegration()
        {
            FakeObservationSource source = new FakeObservationSource();
            source.Tick = 1;
            source.ControlValue = 1f;
            source.ControlDisabled = false;
            InputServiceProxy proxy = new InputServiceProxy(source);
            FakeProvider provider = new FakeProvider();
            provider.Service = proxy;
            using (Rage.LocalCompatibility.Enter(NewContext(), provider))
            {
                Assert(Rage.Input.IsControlPressed(0U, Rage.Control.Pickup),
                    "prime enabled pressed baseline at tick 1");
                source.Tick = 2;
                source.ControlDisabled = true;
                Assert(Rage.Input.IsDisabledControlPressed(0U, Rage.Control.Pickup),
                    "facade disabled-pressed raw nonzero while disabled");
                Assert(!Rage.Input.IsControlPressed(0U, Rage.Control.Pickup),
                    "facade normal pressed suppressed while disabled");
                Assert(Rage.Input.IsControlDisabled(0U, Rage.Control.Pickup),
                    "facade disabled flag true");

                // Ticks 3..5 skipped for this control: edge refuses.
                source.Tick = 6;
                source.ControlValue = 0f;
                source.ControlDisabled = false;
                Rage.Native.NativeCallException ex = ExpectNative(
                    delegate { Rage.Input.IsControlJustPressed(0U, Rage.Control.Pickup); },
                    NativeCallStatus.NotReady, "facade tick gap edge");
                Assert(ex.Operation == "Input.IsControlJustPressed", "tick gap operation");
                AssertReason(ex, TickGapLiteral, "facade tick gap");
                Assert(!Rage.Input.IsControlPressed(0U, Rage.Control.Pickup),
                    "facade level query resyncs at the gap tick");
                source.Tick = 7;
                source.ControlValue = 1f;
                Assert(Rage.Input.IsControlJustPressed(0U, Rage.Control.Pickup),
                    "facade consecutive press after resync is proven");
                source.Tick = 8;
                Assert(!Rage.Input.IsControlJustPressed(0U, Rage.Control.Pickup),
                    "facade held tick 8 no edge");

                // Observed focus loss invalidates the baseline: the
                // release sampled after reacquiring focus claims no edge.
                source.Focus = InputFocusState.Unfocused;
                Assert(!Rage.Input.IsDisabledControlPressed(0U, Rage.Control.Pickup),
                    "facade unfocused disabled-pressed is false, no sample");
                source.Focus = InputFocusState.Focused;
                source.Tick = 9;
                source.ControlValue = 0f;
                Assert(!Rage.Input.IsControlJustReleased(0U, Rage.Control.Pickup),
                    "facade release across focus loss is not fabricated");
                source.Tick = 10;
                source.ControlValue = 1f;
                Assert(Rage.Input.IsControlJustPressed(0U, Rage.Control.Pickup),
                    "facade press after reacquire baseline is proven");
            }
        }

        private static void ControlConstantsPinned()
        {
            Assert(Rage.Control.PlayerGroup == 0U, "PlayerGroup");
            Assert(Rage.Control.Sprint == 21U && Rage.Control.Jump == 22U, "sprint/jump");
            Assert(Rage.Control.Attack == 24U && Rage.Control.Aim == 25U, "attack/aim");
            Assert(Rage.Control.MoveLeftOnly == 34U && Rage.Control.MoveRightOnly == 35U
                && Rage.Control.MoveUpOnly == 32U && Rage.Control.MoveDownOnly == 33U, "move only");
            Assert(Rage.Control.Duck == 36U && Rage.Control.Pickup == 38U
                && Rage.Control.Cover == 44U && Rage.Control.Reload == 45U, "on-foot actions");
            Assert(Rage.Control.VehicleLeft == 63U && Rage.Control.VehicleRight == 64U
                && Rage.Control.VehicleForward == 71U && Rage.Control.VehicleBack == 72U
                && Rage.Control.VehicleExit == 75U && Rage.Control.VehicleHandbrake == 76U,
                "vehicle controls");
            Assert(Rage.Control.VehicleAccelerate == Rage.Control.VehicleForward
                && Rage.Control.VehicleAccelerate == 71U, "VehicleAccelerate alias");
            Assert(Rage.Control.VehicleBrake == Rage.Control.VehicleBack
                && Rage.Control.VehicleBrake == 72U, "VehicleBrake alias");
        }

        // ----------------------------------------------------------------
        // Fakes
        // ----------------------------------------------------------------

        private sealed class FakeObservationSource : IInputObservationSource
        {
            internal InputFocusState Focus = InputFocusState.Focused;
            internal string FocusReason;
            internal bool ThrowOnFocus;
            internal bool ThrowOnKey;
            internal bool ThrowOnTick;
            internal bool ThrowOnControl;
            internal bool ThrowOnSet;
            internal bool KeyAvailable = true;
            internal bool TickAvailable = true;
            internal bool ControlAvailable = true;
            internal bool SetAvailable = true;
            internal readonly Dictionary<int, bool> KeysDown = new Dictionary<int, bool>();
            internal ulong Tick = 1;
            internal float ControlValue;
            internal bool ControlDisabled;
            internal bool SampleTickOverride;
            internal ulong SampleTick;
            internal int FocusCalls;
            internal int KeySampleCalls;
            internal int TickCalls;
            internal int ControlSampleCalls;
            internal int SetCalls;
            internal uint LastSetGroup;
            internal uint LastSetControl;
            internal bool LastSetDisabled;

            public InputFocusState GetFocusState(out string reason)
            {
                FocusCalls++;
                if (ThrowOnFocus) throw new InvalidOperationException("synthetic focus fault");
                reason = FocusReason;
                return Focus;
            }

            public bool TrySampleKey(int virtualKey, out bool isDown)
            {
                KeySampleCalls++;
                if (ThrowOnKey) throw new InvalidOperationException("synthetic key fault");
                bool found;
                isDown = KeysDown.TryGetValue(virtualKey, out found) && found;
                return KeyAvailable;
            }

            public bool TryGetTick(out ulong tickIndex)
            {
                TickCalls++;
                if (ThrowOnTick) throw new InvalidOperationException("synthetic tick fault");
                tickIndex = Tick;
                return TickAvailable;
            }

            public bool TrySampleControl(uint inputGroup, uint control,
                out float value, out bool disabled, out ulong tickIndex)
            {
                ControlSampleCalls++;
                if (ThrowOnControl) throw new InvalidOperationException("synthetic control fault");
                value = ControlValue;
                disabled = ControlDisabled;
                tickIndex = SampleTickOverride ? SampleTick : Tick;
                return ControlAvailable;
            }

            public bool TrySetControlDisabled(uint inputGroup, uint control, bool disabled)
            {
                SetCalls++;
                if (ThrowOnSet) throw new InvalidOperationException("synthetic set fault");
                LastSetGroup = inputGroup;
                LastSetControl = control;
                LastSetDisabled = disabled;
                if (SetAvailable)
                {
                    ControlDisabled = disabled;
                }
                return SetAvailable;
            }
        }

        private sealed class FakeInputService : MarshalByRefObject, IInputServiceV1
        {
            internal bool KeyDownValue;
            internal bool FocusValue;
            internal float ControlValue;
            internal bool PressedValue;
            internal bool JustPressedValue;
            internal bool JustReleasedValue;
            internal bool DisabledValue;
            internal bool DisabledPressedValue;
            internal NativeCallStatus KeyStatus = NativeCallStatus.Ok;
            internal NativeCallStatus FocusStatus = NativeCallStatus.Ok;
            internal NativeCallStatus ValueStatus = NativeCallStatus.Ok;
            internal NativeCallStatus PressedStatus = NativeCallStatus.Ok;
            internal NativeCallStatus JustPressedStatus = NativeCallStatus.Ok;
            internal NativeCallStatus JustReleasedStatus = NativeCallStatus.Ok;
            internal NativeCallStatus DisabledStatus = NativeCallStatus.Ok;
            internal NativeCallStatus DisabledPressedStatus = NativeCallStatus.Ok;
            internal NativeCallStatus SetStatus = NativeCallStatus.Ok;
            internal string ErrorReason;
            internal bool ThrowOnKey;
            internal int KeyCalls;
            internal int FocusCalls;
            internal int ValueCalls;
            internal int PressedCalls;
            internal int JustPressedCalls;
            internal int JustReleasedCalls;
            internal int DisabledCalls;
            internal int DisabledPressedCalls;
            internal int SetCalls;
            internal int LastVirtualKey;
            internal uint LastGroup;
            internal uint LastControl;
            internal uint LastSetGroup;
            internal uint LastSetControl;
            internal bool LastSetDisabled;

            private string ReasonFor(NativeCallStatus status)
            {
                return status == NativeCallStatus.Ok ? null : ErrorReason;
            }

            public NativeCallStatus IsKeyDown(int virtualKey, out bool isDown, out string reason)
            {
                KeyCalls++;
                LastVirtualKey = virtualKey;
                isDown = KeyDownValue;
                if (ThrowOnKey) throw new InvalidOperationException("synthetic input fault");
                reason = ReasonFor(KeyStatus);
                return KeyStatus;
            }

            public NativeCallStatus GetFocusState(out bool focused, out string reason)
            {
                FocusCalls++;
                focused = FocusValue;
                reason = ReasonFor(FocusStatus);
                return FocusStatus;
            }

            public NativeCallStatus GetControlValue(uint inputGroup, uint control,
                out float value, out string reason)
            {
                ValueCalls++;
                LastGroup = inputGroup;
                LastControl = control;
                value = ControlValue;
                reason = ReasonFor(ValueStatus);
                return ValueStatus;
            }

            public NativeCallStatus IsControlPressed(uint inputGroup, uint control,
                out bool pressed, out string reason)
            {
                PressedCalls++;
                LastGroup = inputGroup;
                LastControl = control;
                pressed = PressedValue;
                reason = ReasonFor(PressedStatus);
                return PressedStatus;
            }

            public NativeCallStatus IsControlJustPressed(uint inputGroup, uint control,
                out bool justPressed, out string reason)
            {
                JustPressedCalls++;
                LastGroup = inputGroup;
                LastControl = control;
                justPressed = JustPressedValue;
                reason = ReasonFor(JustPressedStatus);
                return JustPressedStatus;
            }

            public NativeCallStatus IsControlJustReleased(uint inputGroup, uint control,
                out bool justReleased, out string reason)
            {
                JustReleasedCalls++;
                LastGroup = inputGroup;
                LastControl = control;
                justReleased = JustReleasedValue;
                reason = ReasonFor(JustReleasedStatus);
                return JustReleasedStatus;
            }

            public NativeCallStatus IsControlDisabled(uint inputGroup, uint control,
                out bool disabled, out string reason)
            {
                DisabledCalls++;
                LastGroup = inputGroup;
                LastControl = control;
                disabled = DisabledValue;
                reason = ReasonFor(DisabledStatus);
                return DisabledStatus;
            }

            public NativeCallStatus IsDisabledControlPressed(uint inputGroup, uint control,
                out bool disabledPressed, out string reason)
            {
                DisabledPressedCalls++;
                LastGroup = inputGroup;
                LastControl = control;
                disabledPressed = DisabledPressedValue;
                reason = ReasonFor(DisabledPressedStatus);
                return DisabledPressedStatus;
            }

            public NativeCallStatus SetControlDisabled(uint inputGroup, uint control,
                bool disabled, out string reason)
            {
                SetCalls++;
                LastGroup = inputGroup;
                LastControl = control;
                LastSetGroup = inputGroup;
                LastSetControl = control;
                LastSetDisabled = disabled;
                reason = ReasonFor(SetStatus);
                return SetStatus;
            }

            public override object InitializeLifetimeService()
            {
                return null;
            }
        }

        private sealed class FakeProvider : MarshalByRefObject, IFacadeServiceProviderV1
        {
            internal object Service;
            internal int Calls;
            internal string LastInterfaceName;

            public object GetService(string interfaceName)
            {
                Calls++;
                LastInterfaceName = interfaceName;
                return Service;
            }

            public override object InitializeLifetimeService()
            {
                return null;
            }
        }
    }
}
