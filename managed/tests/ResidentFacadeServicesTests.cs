// Compilation: this file + Sentinel.Managed.Bootstrap\*.cs sources,
// referencing Sentinel.Managed.Contract.dll (x64 exe, C#5). The hardening
// runner group also copies tests\ResidentFacadeFixturePlugin.cs beside
// the exe; this test compiles that source at runtime (CodeDom, Framework
// csc.exe fallback) into ResidentFacadeFixturePlugin.dll and loads it
// through the real ChildLoader / BootstrapHost.LoadBoundary paths. No
// facade service is faked or injected: the only fake is the pinned
// native HostApiV5 host feed (one generic callback,
// extern "system" int(ctx, op, words16, payload)), and every service
// under test is the actual resident managed service built from it.
//
// Coverage:
//   * HostApiV5 capture: pinned 288-byte table (version@264, size@268,
//     ctx@272, callback@280), prefix gate at 264, bad-version gate,
//     Invoke word-count refusal, ctx pass-through.
//   * Resident services in the default domain: Input over ops
//     1/2/3/4/5 (focus codes, key words, control f32 bits + disabled
//     flag + tick word, disable forwarding, tick-gap/suppression via
//     the real InputServiceProxy edge logic), Graphics over op 10
//     (kind/args/ARGB/font-size words + font\ntext payload) and op 11
//     resolution (incl. resident NotReady reason) and op 12 camera
//     projection, Checkpoint create/get/update/delete registry with
//     op 20/21 host synchronization (owner token in words[15]),
//     Player/Frame installed but pending (NotReady reads, Unsupported
//     mutations, no host callback traffic), transport Close/Fault and
//     op 22/23 owner close/open behaviour.
//   * ChildLoader with SENTINEL_FACADE_SERVICES exactly "1": real
//     plugin loaded + ticked in-domain, services discovered from the
//     installed PluginContextV1, closed admission on cleanup.
//   * Flag values other than exactly "1" (unset, "", "0", "true",
//     " 1", "1 ", "2", "-1"): services absent, zero host callbacks.
//   * BootstrapHost.LoadBoundary real child generation over the pinned
//     V5 host, plus the V4-prefix (facade absent) load.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    public static class ResidentFacadeServicesTests
    {
        private const string FacadeEnvName = "SENTINEL_FACADE_SERVICES";
        private const string FixtureEntryType = "Sentinel.Managed.Tests.ResidentFacadeFixturePlugin";
        private const string FixtureSourceName = "ResidentFacadeFixturePlugin.cs";
        private const string FixtureDllName = "ResidentFacadeFixturePlugin.dll";
        private const int WaitMs = 60000;

        private static int _assertions;
        private static string _pluginDllPath;
        private static string _pluginBuildError;

        public static int Main()
        {
            List<KeyValuePair<string, Action>> tests = new List<KeyValuePair<string, Action>>();
            tests.Add(T("V5CapturePinnedAndPrefixGate", V5CapturePinnedAndPrefixGate));
            tests.Add(T("ResidentDirectServices", ResidentDirectServices));
            tests.Add(T("ResidentTransportCloseAndFault", ResidentTransportCloseAndFault));
            tests.Add(T("ChildLoaderFlagExact1RealPlugin", ChildLoaderFlagExact1RealPlugin));
            tests.Add(T("ChildLoaderFlagOnNullTransport", ChildLoaderFlagOnNullTransport));
            tests.Add(T("ChildLoaderFlagOffAbsence", ChildLoaderFlagOffAbsence));
            tests.Add(T("LoadBoundaryRealChild", LoadBoundaryRealChild));
            tests.Add(T("LoadBoundaryFacadeAbsent", LoadBoundaryFacadeAbsent));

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
                finally
                {
                    Environment.SetEnvironmentVariable(FacadeEnvName, null);
                    Environment.SetEnvironmentVariable("RESFACADE_LOG_PATH", null);
                }
            }
            Console.WriteLine("ResidentFacadeServicesTests tests=" + tests.Count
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

        private static ulong F32Bits(float value)
        {
            return (ulong)BitConverter.ToUInt32(BitConverter.GetBytes(value), 0);
        }

        // ----------------------------------------------------------------
        // Fake pinned native HostApiV5 host
        // ----------------------------------------------------------------

        private sealed class RecordedCall
        {
            internal uint Op;
            internal uint WordCount;
            internal ulong[] Words;
            internal string PayloadText;
            internal int StatusReturned;
            internal bool CtxOk;
        }

        private sealed class FakeNativeHost : IDisposable
        {
            internal const uint PrefixV5 = 288;
            internal const uint PrefixV4 = 264;

            private readonly object _gate = new object();
            private readonly IntPtr _block;
            private readonly IntPtr _ctxBlock;
            private readonly NativeLogDelegate _logDelegate;
            private readonly FacadeCallbackV1Delegate _facadeDelegate;

            internal uint Focus = 2; // 0 unavailable, 1 unfocused, 2 focused
            internal ulong Tick = 100;
            internal readonly Dictionary<int, bool> Keys = new Dictionary<int, bool>();
            internal readonly Dictionary<ulong, float> Controls = new Dictionary<ulong, float>();
            internal readonly Dictionary<ulong, bool> Disabled = new Dictionary<ulong, bool>();
            internal readonly Dictionary<uint, int> ForcedStatus = new Dictionary<uint, int>();
            internal uint ThrowOnOp;
            internal bool ResolutionSet = true;
            internal uint ResolutionW = 1280;
            internal uint ResolutionH = 720;
            internal bool ProjectionSet;
            internal float ProjectionScreenX = 9f;
            internal float ProjectionScreenY = 8f;
            internal readonly List<RecordedCall> Calls = new List<RecordedCall>();
            internal readonly List<string> Logs = new List<string>();
            internal string ExternalLogPath;
            private int _externalIngested;
            internal int CtxMismatches;

            internal IntPtr Ptr { get { return _block; } }
            internal IntPtr LogFunctionPointer { get; private set; }
            internal IntPtr LogContext { get { return _ctxBlock; } }

            internal FakeNativeHost(bool includeFacadeTail, uint advertisedPrefix)
            {
                Keys[0x41] = true;
                Controls[ControlKey(0U, 38U)] = 0.75f;
                _block = Marshal.AllocHGlobal(288);
                _ctxBlock = Marshal.AllocHGlobal(8);
                Marshal.WriteInt64(_ctxBlock, 0, unchecked((long)0xFA5ADE5EED123456UL));
                for (int i = 0; i < 288; i++) Marshal.WriteByte(_block, i, 0);

                _logDelegate = new NativeLogDelegate(OnLog);
                _facadeDelegate = new FacadeCallbackV1Delegate(OnFacade);
                LogFunctionPointer = Marshal.GetFunctionPointerForDelegate(_logDelegate);
                IntPtr facadeFn = Marshal.GetFunctionPointerForDelegate(_facadeDelegate);

                // HostApiV1 header + log + synthetic title hash ('S' * 32).
                Marshal.WriteInt32(_block, 0, 1);
                Marshal.WriteInt32(_block, 4, unchecked((int)advertisedPrefix));
                Marshal.WriteIntPtr(_block, 8, LogFunctionPointer);
                Marshal.WriteIntPtr(_block, 16, _ctxBlock);
                for (int i = 0; i < 32; i++) Marshal.WriteByte(_block, 48 + i, 0x53);

                // Inert V2/V3/V4 tails (valid version/size, null ctx/callbacks),
                // mirroring the Rust facade-only host fixture: the facade
                // tail is captured independently of them.
                Marshal.WriteInt32(_block, 128, 1);
                Marshal.WriteInt32(_block, 132, 168);
                Marshal.WriteInt32(_block, 168, 1);
                Marshal.WriteInt32(_block, 172, 208);
                Marshal.WriteInt32(_block, 208, 1);
                Marshal.WriteInt32(_block, 212, 264);

                if (includeFacadeTail)
                {
                    Marshal.WriteInt32(_block, 264, 1);
                    Marshal.WriteInt32(_block, 268, 288);
                    Marshal.WriteIntPtr(_block, 272, _ctxBlock);
                    Marshal.WriteIntPtr(_block, 280, facadeFn);
                }
            }

            internal void SetFacadeVersion(int version)
            {
                Marshal.WriteInt32(_block, 264, version);
            }

            internal static ulong ControlKey(uint group, uint control)
            {
                return ((ulong)group << 32) | control;
            }

            private void OnLog(IntPtr context, IntPtr data, ulong length)
            {
                string text = string.Empty;
                if (data != IntPtr.Zero && length > 0)
                {
                    byte[] bytes = new byte[(int)length];
                    Marshal.Copy(data, bytes, 0, bytes.Length);
                    text = new UTF8Encoding(false).GetString(bytes);
                }
                lock (_gate) { Logs.Add(text); }
            }

            private int OnFacade(IntPtr context, uint operation, IntPtr words,
                uint wordCount, IntPtr payload, uint payloadLength)
            {
                ulong[] input = new ulong[16];
                for (int i = 0; i < 16; i++)
                {
                    input[i] = wordCount > (uint)i
                        ? unchecked((ulong)Marshal.ReadInt64(words, i * 8))
                        : 0UL;
                }
                string payloadText = null;
                if (payloadLength > 0 && payload != IntPtr.Zero)
                {
                    byte[] bytes = new byte[(int)payloadLength];
                    Marshal.Copy(payload, bytes, 0, bytes.Length);
                    payloadText = new UTF8Encoding(false).GetString(bytes);
                }

                ulong[] output = (ulong[])input.Clone();
                int status;
                lock (_gate)
                {
                    bool ctxOk = context == _ctxBlock;
                    if (!ctxOk) CtxMismatches++;
                    if (ThrowOnOp == operation && operation != 0U)
                    {
                        RecordLocked(operation, wordCount, input, payloadText,
                            (int)NativeCallStatus.Fault, ctxOk);
                        throw new InvalidOperationException("fake facade host fault op=" + operation);
                    }
                    int forced;
                    if (ForcedStatus.TryGetValue(operation, out forced))
                    {
                        status = forced;
                    }
                    else
                    {
                        status = DispatchLocked(operation, input, output);
                    }
                    RecordLocked(operation, wordCount, input, payloadText, status, ctxOk);
                }

                if (status == (int)NativeCallStatus.Ok)
                {
                    for (int i = 0; i < 16; i++)
                    {
                        Marshal.WriteInt64(words, i * 8, unchecked((long)output[i]));
                    }
                }
                return status;
            }

            private int DispatchLocked(uint operation, ulong[] input, ulong[] output)
            {
                switch (operation)
                {
                    case FacadeNativeOps.Focus:
                        output[0] = Focus;
                        return (int)NativeCallStatus.Ok;
                    case FacadeNativeOps.Key:
                        {
                            uint vk = (uint)input[0];
                            if (vk < 1U || vk > 254U) return (int)NativeCallStatus.InvalidArgument;
                            bool down = Focus == 2UL
                                && Keys.ContainsKey((int)vk) && Keys[(int)vk];
                            output[1] = down ? 1UL : 0UL;
                            output[2] = Tick;
                            return (int)NativeCallStatus.Ok;
                        }
                    case FacadeNativeOps.Control:
                        {
                            ulong key = ControlKey((uint)input[0], (uint)input[1]);
                            float value;
                            if (!Controls.TryGetValue(key, out value)) value = 0f;
                            bool disabled;
                            if (!Disabled.TryGetValue(key, out disabled)) disabled = false;
                            output[2] = F32Bits(value);
                            output[3] = disabled ? 1UL : 0UL;
                            output[4] = Tick;
                            return (int)NativeCallStatus.Ok;
                        }
                    case FacadeNativeOps.DisableControl:
                        {
                            ulong key = ControlKey((uint)input[0], (uint)input[1]);
                            Disabled[key] = input[2] != 0UL;
                            return (int)NativeCallStatus.Ok;
                        }
                    case FacadeNativeOps.Tick:
                        output[0] = Tick;
                        return (int)NativeCallStatus.Ok;
                    case FacadeNativeOps.Enqueue:
                    case FacadeNativeOps.CheckpointUpsert:
                    case FacadeNativeOps.CheckpointDelete:
                    case FacadeNativeOps.OwnerClose:
                    case FacadeNativeOps.OwnerOpen:
                        return (int)NativeCallStatus.Ok;
                    case FacadeNativeOps.WorldToScreen:
                        if (!ProjectionSet) return (int)NativeCallStatus.Unsupported;
                        output[3] = F32Bits(ProjectionScreenX);
                        output[4] = F32Bits(ProjectionScreenY);
                        return (int)NativeCallStatus.Ok;
                    case FacadeNativeOps.Resolution:
                        if (!ResolutionSet) return (int)NativeCallStatus.NotReady;
                        output[0] = ResolutionW;
                        output[1] = ResolutionH;
                        return (int)NativeCallStatus.Ok;
                    default:
                        return (int)NativeCallStatus.Unsupported;
                }
            }

            private void RecordLocked(uint operation, uint wordCount, ulong[] input,
                string payloadText, int status, bool ctxOk)
            {
                RecordedCall call = new RecordedCall();
                call.Op = operation;
                call.WordCount = wordCount;
                call.Words = (ulong[])input.Clone();
                call.PayloadText = payloadText;
                call.StatusReturned = status;
                call.CtxOk = ctxOk;
                Calls.Add(call);
            }

            internal int CountOp(uint op)
            {
                lock (_gate)
                {
                    int count = 0;
                    for (int i = 0; i < Calls.Count; i++) if (Calls[i].Op == op) count++;
                    return count;
                }
            }

            internal int TotalCalls()
            {
                lock (_gate) { return Calls.Count; }
            }

            internal RecordedCall[] CallsFor(uint op)
            {
                lock (_gate)
                {
                    List<RecordedCall> result = new List<RecordedCall>();
                    for (int i = 0; i < Calls.Count; i++) if (Calls[i].Op == op) result.Add(Calls[i]);
                    return result.ToArray();
                }
            }

            internal void IngestExternalLogs()
            {
                if (string.IsNullOrEmpty(ExternalLogPath)) return;
                try
                {
                    if (!File.Exists(ExternalLogPath)) return;
                    string[] lines = File.ReadAllLines(ExternalLogPath);
                    lock (_gate)
                    {
                        for (int i = _externalIngested; i < lines.Length; i++) Logs.Add(lines[i]);
                        _externalIngested = lines.Length;
                    }
                }
                catch (Exception)
                {
                    // Best-effort mirror channel; assertions report the
                    // logs that did arrive either way.
                }
            }

            internal bool HasLog(string substring)
            {
                IngestExternalLogs();
                return HasLogCount(substring) > 0;
            }

            internal int HasLogCount(string substring)
            {
                lock (_gate)
                {
                    int count = 0;
                    for (int i = 0; i < Logs.Count; i++)
                    {
                        if (Logs[i] != null && Logs[i].IndexOf(substring, StringComparison.Ordinal) >= 0) count++;
                    }
                    return count;
                }
            }

            internal string DumpLogs()
            {
                IngestExternalLogs();
                lock (_gate)
                {
                    StringBuilder builder = new StringBuilder();
                    for (int i = 0; i < Logs.Count; i++) builder.AppendLine(Logs[i]);
                    return builder.ToString();
                }
            }

            public void Dispose()
            {
                if (_block != IntPtr.Zero) Marshal.FreeHGlobal(_block);
                if (_ctxBlock != IntPtr.Zero) Marshal.FreeHGlobal(_ctxBlock);
                // Delegates are rooted by the fields above for this host's
                // lifetime; freeing the table is the fixture teardown.
                GC.KeepAlive(_logDelegate);
                GC.KeepAlive(_facadeDelegate);
            }
        }

        // ----------------------------------------------------------------
        // Discovery helpers (resident bundle shape is worker-owned)
        // ----------------------------------------------------------------

        private static HostFacadeCallbacks CapturedFacadeCallbacks()
        {
            FieldInfo[] fields = typeof(BootstrapHost).GetFields(
                BindingFlags.Static | BindingFlags.NonPublic | BindingFlags.Public);
            for (int i = 0; i < fields.Length; i++)
            {
                if (fields[i].FieldType == typeof(HostFacadeCallbacks))
                {
                    object value = fields[i].GetValue(null);
                    if (value != null) return (HostFacadeCallbacks)value;
                }
            }
            return null;
        }

        private static void CaptureHost(FakeNativeHost host)
        {
            string error;
            Assert(BootstrapHost.TryCaptureHostApi(host.Ptr, out error),
                "TryCaptureHostApi failed: " + (error ?? "<null>"));
        }

        private const ulong DirectOwnerToken = 777UL;

        private sealed class FakeFrames : MarshalByRefObject, INativeReadOnlyV1
        {
            // The frames source is a required ResidentFacadeServices
            // constructor argument (ChildLoader passes its synthetic
            // NativeReadOnlyProxy in production); it is not a facade
            // service under test.
            public ulong Time { get { return 7UL; } }
            public ulong FrameCount { get { return 8UL; } }
            public double FrameTime { get { return 0.5; } }
            public override object InitializeLifetimeService() { return null; }
        }

        private static object CreateResidentServices(IFacadeNativeCallbackV1 transport,
            HostFacadeCallbacks callbacks)
        {
            // Actual worker ctor: (frames, callbacks, owner, ownerToken).
            // A null owner is the documented single-domain test shape:
            // the Child* wrappers then admit every call.
            return new ResidentFacadeServices(
                new FakeFrames(), transport, null, DirectOwnerToken);
        }

        private static string Deny(Exception ex)
        {
            Exception inner = ex;
            while (inner.InnerException != null) inner = inner.InnerException;
            return inner.GetType().Name + ": " + inner.Message;
        }

        private static object GetResidentService(object bundle, Type iface, string label)
        {
            Assert(bundle != null, label + ": resident bundle is null");
            if (iface.IsInstanceOfType(bundle)) return bundle;

            IFacadeServiceProviderV1 provider = bundle as IFacadeServiceProviderV1;
            if (provider != null)
            {
                object provided = provider.GetService(iface.FullName);
                if (provided != null && iface.IsInstanceOfType(provided)) return provided;
            }

            Type type = bundle.GetType();
            PropertyInfo[] properties = type.GetProperties(
                BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic);
            for (int i = 0; i < properties.Length; i++)
            {
                PropertyInfo property = properties[i];
                if (!property.CanRead || property.GetIndexParameters().Length != 0) continue;
                if (!iface.IsAssignableFrom(property.PropertyType)) continue;
                object value = null;
                try { value = property.GetValue(bundle, null); }
                catch (Exception) { value = null; }
                if (value != null && iface.IsInstanceOfType(value)) return value;
            }

            FieldInfo[] fields = type.GetFields(
                BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic);
            for (int i = 0; i < fields.Length; i++)
            {
                if (!iface.IsAssignableFrom(fields[i].FieldType)) continue;
                object value = null;
                try { value = fields[i].GetValue(bundle); }
                catch (Exception) { value = null; }
                if (value != null && iface.IsInstanceOfType(value)) return value;
            }

            MethodInfo[] methods = type.GetMethods(
                BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic);
            for (int i = 0; i < methods.Length; i++)
            {
                MethodInfo method = methods[i];
                if (method.GetParameters().Length != 0) continue;
                if (!iface.IsAssignableFrom(method.ReturnType)) continue;
                object value = null;
                try { value = method.Invoke(bundle, null); }
                catch (Exception) { value = null; }
                if (value != null && iface.IsInstanceOfType(value)) return value;
            }

            throw new InvalidOperationException(
                "Resident bundle " + bundle.GetType().FullName
                + " exposes no service for " + iface.FullName + " (" + label + ")");
        }

        // ----------------------------------------------------------------
        // 1. Pinned V5 capture, prefix/version gates, transport Invoke
        // ----------------------------------------------------------------

        private static void V5CapturePinnedAndPrefixGate()
        {
            Assert(HostFacadeCallbacks.RequiredPrefixSize == 288, "V5 required prefix must be 288");
            Assert(HostFacadeCallbacks.WordCount == 16, "facade word count must be 16");
            Assert(FacadeNativeOps.Focus == 1 && FacadeNativeOps.Key == 2
                && FacadeNativeOps.Control == 3 && FacadeNativeOps.DisableControl == 4
                && FacadeNativeOps.Tick == 5 && FacadeNativeOps.Enqueue == 10
                && FacadeNativeOps.Resolution == 11 && FacadeNativeOps.WorldToScreen == 12
                && FacadeNativeOps.CheckpointUpsert == 20 && FacadeNativeOps.CheckpointDelete == 21
                && FacadeNativeOps.OwnerClose == 22 && FacadeNativeOps.OwnerOpen == 23,
                "facade op numbers changed");

            using (FakeNativeHost host = new FakeNativeHost(true, FakeNativeHost.PrefixV5))
            {
                CaptureHost(host);
                HostFacadeCallbacks captured = CapturedFacadeCallbacks();
                Assert(captured != null, "BootstrapHost captured no HostFacadeCallbacks for a pinned V5 table");

                HostFacadeCallbacks direct;
                Assert(HostFacadeCallbacks.TryCapture(host.Ptr, FakeNativeHost.PrefixV5, out direct)
                    && direct != null, "direct HostFacadeCallbacks.TryCapture failed on pinned V5");

                ulong[] words = new ulong[16];
                int status = captured.Invoke(FacadeNativeOps.Focus, words, null);
                Assert(status == (int)NativeCallStatus.Ok && words[0] == 2UL,
                    "raw focus invoke: status=" + status + " word0=" + words[0]);
                Assert(host.TotalCalls() == 1 && host.Calls[0].CtxOk && host.CtxMismatches == 0,
                    "facade ctx was not passed through verbatim");
                Assert(host.Calls[0].WordCount == 16, "host did not receive exactly 16 words");

                int before = host.TotalCalls();
                status = captured.Invoke(FacadeNativeOps.Focus, new ulong[15], null);
                Assert(status == (int)NativeCallStatus.InvalidArgument && host.TotalCalls() == before,
                    "15-word invoke must be refused locally without a host call");

                HostFacadeCallbacks rejected;
                Assert(!HostFacadeCallbacks.TryCapture(host.Ptr, FakeNativeHost.PrefixV4, out rejected)
                    && rejected == null, "V4 prefix must be rejected before facade bytes are read");
            }

            // Advertised V4 prefix: overall V1 capture succeeds, facade absent.
            using (FakeNativeHost host4 = new FakeNativeHost(false, FakeNativeHost.PrefixV4))
            {
                CaptureHost(host4);
                Assert(CapturedFacadeCallbacks() == null,
                    "a 264-byte V4 host must leave the facade callbacks absent");
            }

            // Bad facade-tail version: overall capture succeeds, facade absent.
            using (FakeNativeHost hostBad = new FakeNativeHost(true, FakeNativeHost.PrefixV5))
            {
                hostBad.SetFacadeVersion(2);
                CaptureHost(hostBad);
                Assert(CapturedFacadeCallbacks() == null,
                    "facade version 2 must leave the facade callbacks absent");
            }
        }

        // ----------------------------------------------------------------
        // 2+3. Resident services in the default domain
        // ----------------------------------------------------------------

        private static CheckpointRecordV1 ValidCheckpoint(float radius, string name)
        {
            return new CheckpointRecordV1(0UL, 1f, 2f, 3f, radius,
                unchecked((int)0xFFFF0000U), 0f, 1f, 0f, name);
        }

        private static void ResidentDirectServices()
        {
            using (FakeNativeHost host = new FakeNativeHost(true, FakeNativeHost.PrefixV5))
            {
                CaptureHost(host);
                HostFacadeCallbacks callbacks = CapturedFacadeCallbacks();
                Assert(callbacks != null, "no captured facade callbacks");
                ResidentFacadeCallbackProxy transport =
                    new ResidentFacadeCallbackProxy(callbacks, DirectOwnerToken);
                object bundle = CreateResidentServices(transport, callbacks);
                Assert(bundle is MarshalByRefObject,
                    "resident bundle must marshal by reference, got " + bundle.GetType().FullName);

                IInputServiceV1 input = (IInputServiceV1)GetResidentService(bundle, typeof(IInputServiceV1), "input");
                IGraphicsServiceV1 graphics = (IGraphicsServiceV1)GetResidentService(bundle, typeof(IGraphicsServiceV1), "graphics");
                ICheckpointServiceV1 checkpoint = (ICheckpointServiceV1)GetResidentService(bundle, typeof(ICheckpointServiceV1), "checkpoint");
                IPlayerServiceV1 player = (IPlayerServiceV1)GetResidentService(bundle, typeof(IPlayerServiceV1), "player");
                IFrameServiceV1 frame = (IFrameServiceV1)GetResidentService(bundle, typeof(IFrameServiceV1), "frame");

                // --- Input: focus/key/control/disable over ops 1/2/3/4/5 ---
                string reason;
                bool flag;
                Assert(input.IsKeyDown(0x41, out flag, out reason) == NativeCallStatus.Ok
                    && flag && reason == null, "focused key A down");
                Assert(input.IsKeyDown(0x42, out flag, out reason) == NativeCallStatus.Ok
                    && !flag, "focused key B up");
                Assert(host.CountOp(FacadeNativeOps.Key) >= 2, "key queries did not reach op 2");
                RecordedCall keyCall = host.CallsFor(FacadeNativeOps.Key)[0];
                Assert(keyCall.Words[0] == 0x41UL && keyCall.WordCount == 16,
                    "op2 word0 must be the virtual key");

                Assert(input.GetFocusState(out flag, out reason) == NativeCallStatus.Ok && flag,
                    "focused state");

                float value;
                Assert(input.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Ok
                    && value == 0.75f, "control value from op3 f32 bits, got " + value);
                Assert(input.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                    && flag, "control pressed at tick 100");
                RecordedCall controlCall = host.CallsFor(FacadeNativeOps.Control)[0];
                Assert(controlCall.Words[0] == 0U && controlCall.Words[1] == 38UL,
                    "op3 word0/word1 must be group/control");

                // Unfocused: Ok false/zero, no further key/control sampling.
                host.Focus = 1;
                int keysBefore = host.CountOp(FacadeNativeOps.Key);
                int controlsBefore = host.CountOp(FacadeNativeOps.Control);
                Assert(input.IsKeyDown(0x41, out flag, out reason) == NativeCallStatus.Ok && !flag,
                    "unfocused key is Ok false");
                Assert(input.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Ok
                    && value == 0f, "unfocused control is Ok 0");
                Assert(host.CountOp(FacadeNativeOps.Key) == keysBefore
                    && host.CountOp(FacadeNativeOps.Control) == controlsBefore,
                    "unfocused queries sampled the host feed");

                // Focus unavailable: exact contract reason, still no sampling.
                host.Focus = 0;
                Assert(input.IsKeyDown(0x41, out flag, out reason) == NativeCallStatus.Unsupported
                    && reason == InputServiceReasons.FocusUnavailable,
                    "focus-unavailable key reason must be exact, got <" + (reason ?? "<null>") + ">");
                Assert(host.CountOp(FacadeNativeOps.Key) == keysBefore,
                    "focus-unavailable key sampled the host feed");
                host.Focus = 2;

                // Disable forwards op4 (group, control, disabled), then the
                // next tick's sample suppresses value/pressed while the raw
                // disabled-pressed fact stays readable.
                Assert(input.SetControlDisabled(0U, 38U, true, out reason) == NativeCallStatus.Ok,
                    "disable control");
                RecordedCall[] disables = host.CallsFor(FacadeNativeOps.DisableControl);
                Assert(disables.Length == 1 && disables[0].Words[0] == 0UL
                    && disables[0].Words[1] == 38UL && disables[0].Words[2] == 1UL,
                    "op4 words must be group/control/disabled");
                host.Tick = 101;
                Assert(input.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Ok
                    && value == 0f, "disabled control value suppressed next tick");
                Assert(input.IsControlDisabled(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                    && flag, "control reports disabled");
                Assert(input.IsDisabledControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                    && flag, "raw nonzero while disabled is disabled-pressed");
                Assert(input.IsControlPressed(0U, 38U, out flag, out reason) == NativeCallStatus.Ok
                    && !flag, "disabled control pressed suppressed");

                Assert(input.SetControlDisabled(0U, 38U, false, out reason) == NativeCallStatus.Ok,
                    "re-enable control");
                host.Tick = 102;
                Assert(input.GetControlValue(0U, 38U, out value, out reason) == NativeCallStatus.Ok
                    && value == 0.75f, "re-enabled control value returns");

                int callsBeforeInvalid = host.TotalCalls();
                Assert(input.IsKeyDown(0, out flag, out reason) == NativeCallStatus.InvalidArgument,
                    "vk 0 invalid");
                Assert(host.TotalCalls() == callsBeforeInvalid,
                    "invalid key reached the host feed");

                // --- Graphics: op10 draw queue + op11 resolution ---
                Assert(graphics.EnqueueText(new GraphicsTextCommandV1("Hello", "Arial", 12f, 10f, 20f,
                    unchecked((int)0xFFFF0000U)), out reason) == NativeCallStatus.Ok && reason == null,
                    "enqueue text");
                Assert(graphics.EnqueueRectangle(new GraphicsRectangleCommandV1(100f, 100f, 200f, 100f,
                    unchecked((int)0xFF00FF00U)), out reason) == NativeCallStatus.Ok, "enqueue rectangle");
                Assert(graphics.EnqueueLine(new GraphicsLineCommandV1(0f, 900f, 1920f, 900f, 20f,
                    unchecked((int)0xFF0000FFU)), out reason) == NativeCallStatus.Ok, "enqueue line");
                Assert(graphics.EnqueueMarker(new GraphicsMarkerCommandV1(960f, 540f, 100f,
                    unchecked((int)0xFFFF0000U)), out reason) == NativeCallStatus.Ok, "enqueue marker");

                RecordedCall[] draws = host.CallsFor(FacadeNativeOps.Enqueue);
                Assert(draws.Length == 4, "expected 4 host draws, got " + draws.Length);

                // Resident alpha gate: the host copy seam cannot blend, so
                // a non-opaque ARGB is refused locally with the exact
                // reason and never reaches op 10.
                Assert(graphics.EnqueueText(new GraphicsTextCommandV1("Ghost", "Arial", 12f, 10f, 20f,
                    unchecked((int)0x80FF0000U)), out reason) == NativeCallStatus.Unsupported
                    && reason == GraphicsServiceProxy.ResidentAlphaUnsupportedReason,
                    "non-opaque resident text must be exact Unsupported, got <"
                    + (reason ?? "<null>") + ">");
                Assert(host.CallsFor(FacadeNativeOps.Enqueue).Length == 4,
                    "non-opaque draw reached the host queue");

                // Resident font-delimiter gate: fontName travels as
                // fontName + '\n' + text, so LF/CR/NUL in the font name
                // is rejected InvalidArgument with the exact bounded
                // reason before any op10 reaches the host queue.
                string[] badFonts = new string[]
                {
                    "Arial\nInjected", "Arial\rInjected", "Arial\0Injected"
                };
                for (int i = 0; i < badFonts.Length; i++)
                {
                    Assert(graphics.EnqueueText(new GraphicsTextCommandV1("Hello", badFonts[i], 12f, 10f, 20f,
                        unchecked((int)0xFFFF0000U)), out reason) == NativeCallStatus.InvalidArgument
                        && reason == "resident font name contains a transport delimiter or null",
                        "font delimiter case " + i + " must be exact InvalidArgument, got <"
                        + (reason ?? "<null>") + ">");
                    Assert(host.CallsFor(FacadeNativeOps.Enqueue).Length == 4,
                        "font delimiter case " + i + " reached the host queue");
                }
                Assert(draws[0].Words[0] == 1UL && draws[0].Words[1] == F32Bits(10f)
                    && draws[0].Words[2] == F32Bits(20f)
                    && draws[0].Words[9] == 0xFFFF0000UL
                    && draws[0].Words[10] == F32Bits(12f)
                    && draws[0].Words[11] == 0UL
                    && draws[0].Words[15] == DirectOwnerToken
                    && draws[0].PayloadText == "Arial\nHello",
                    "text draw words/payload wrong: kind=" + draws[0].Words[0]
                    + " payload=<" + (draws[0].PayloadText ?? "<null>") + ">");
                Assert(draws[1].Words[0] == 2UL && draws[1].Words[1] == F32Bits(100f)
                    && draws[1].Words[2] == F32Bits(100f) && draws[1].Words[3] == F32Bits(200f)
                    && draws[1].Words[4] == F32Bits(100f) && draws[1].PayloadText == null,
                    "rectangle draw words wrong");
                Assert(draws[2].Words[0] == 3UL && draws[2].Words[3] == F32Bits(1920f)
                    && draws[2].Words[5] == F32Bits(20f), "line draw words wrong");
                Assert(draws[3].Words[0] == 4UL && draws[3].Words[1] == F32Bits(960f)
                    && draws[3].Words[2] == F32Bits(540f) && draws[3].Words[3] == F32Bits(100f),
                    "marker draw words wrong");

                int width;
                int height;
                Assert(graphics.GetResolution(out width, out height, out reason) == NativeCallStatus.Ok
                    && width == 1280 && height == 720 && reason == null,
                    "resident resolution from op11, got " + width + "x" + height);
                host.ResolutionSet = false;
                Assert(graphics.GetResolution(out width, out height, out reason) == NativeCallStatus.NotReady
                    && width == 0 && height == 0
                    && reason == GraphicsServiceProxy.ResidentResolutionNotReadyReason,
                    "unobserved resident resolution must be the resident NotReady reason, got <"
                    + (reason ?? "<null>") + ">");
                host.ResolutionSet = true;

                int measuredW;
                int measuredH;
                Assert(graphics.MeasureText("Hello", "Arial", 12f, out measuredW, out measuredH, out reason)
                    == NativeCallStatus.Ok && measuredW > 0 && measuredH > 0,
                    "resident MeasureText delegates to the real local measurement");

                // Camera projection: op 12 until proven, then host values.
                float screenX;
                float screenY;
                Assert(graphics.WorldToScreen(1f, 2f, 3f, out screenX, out screenY, out reason)
                    == NativeCallStatus.Unsupported
                    && reason == GraphicsServiceProxy.ProjectionUnavailableReason,
                    "unproven camera WorldToScreen must be exact Unsupported, got <"
                    + (reason ?? "<null>") + ">");
                RecordedCall[] projections = host.CallsFor(FacadeNativeOps.WorldToScreen);
                Assert(projections.Length == 1 && projections[0].Words[0] == F32Bits(1f)
                    && projections[0].Words[1] == F32Bits(2f) && projections[0].Words[2] == F32Bits(3f)
                    && projections[0].Words[15] == DirectOwnerToken,
                    "op12 must carry world xyz bits + owner token");
                host.ProjectionSet = true;
                Assert(graphics.WorldToScreen(1f, 2f, 3f, out screenX, out screenY, out reason)
                    == NativeCallStatus.Ok && screenX == 9f && screenY == 8f,
                    "proven camera WorldToScreen returns host values");
                float worldX;
                float worldY;
                float worldZ;
                Assert(graphics.ScreenToWorld(screenX, screenY, out worldX, out worldY, out worldZ, out reason)
                    == NativeCallStatus.Unsupported
                    && reason == GraphicsServiceProxy.ProjectionUnavailableReason,
                    "ScreenToWorld has no resident op and stays exact Unsupported");

                // --- Checkpoint: desired-state registry CRUD ---
                ulong id;
                Assert(checkpoint.CreateCheckpoint(ValidCheckpoint(5f, "cp"), out id, out reason)
                    == NativeCallStatus.Ok && id == 1UL && reason == null,
                    "checkpoint create assigns id 1, got id=" + id + " reason=<" + (reason ?? "<null>") + ">");
                RecordedCall[] upserts = host.CallsFor(FacadeNativeOps.CheckpointUpsert);
                Assert(upserts.Length == 1 && upserts[0].Words[0] == 1UL
                    && upserts[0].Words[1] == F32Bits(1f) && upserts[0].Words[4] == F32Bits(5f)
                    && upserts[0].Words[5] == 0xFFFF0000UL
                    && upserts[0].Words[15] == DirectOwnerToken,
                    "create must sync op20 (id, position, radius, argb, owner)");
                bool exists;
                Assert(checkpoint.Exists(id, out exists, out reason) == NativeCallStatus.Ok && exists,
                    "checkpoint exists after create");
                CheckpointRecordV1 fetched;
                Assert(checkpoint.GetCheckpoint(id, out fetched, out reason) == NativeCallStatus.Ok
                    && fetched.Id == 1UL && fetched.Radius == 5f && fetched.Name == "cp"
                    && fetched.PositionX == 1f, "checkpoint get matches created record");
                CheckpointRecordV1 updated = ValidCheckpoint(7f, "moved");
                updated.Id = id;
                Assert(checkpoint.UpdateCheckpoint(updated, out reason) == NativeCallStatus.Ok,
                    "checkpoint update");
                Assert(checkpoint.GetCheckpoint(id, out fetched, out reason) == NativeCallStatus.Ok
                    && fetched.Radius == 7f && fetched.Name == "moved", "checkpoint update visible");
                upserts = host.CallsFor(FacadeNativeOps.CheckpointUpsert);
                Assert(upserts.Length == 2 && upserts[1].Words[4] == F32Bits(7f),
                    "update must re-sync op20 with the new radius");
                Assert(checkpoint.DeleteCheckpoint(id, out reason) == NativeCallStatus.Ok,
                    "checkpoint delete");
                RecordedCall[] deletes = host.CallsFor(FacadeNativeOps.CheckpointDelete);
                Assert(deletes.Length == 1 && deletes[0].Words[0] == 1UL
                    && deletes[0].Words[15] == DirectOwnerToken,
                    "delete must sync op21 (id, owner)");
                Assert(checkpoint.Exists(id, out exists, out reason) == NativeCallStatus.Ok && !exists,
                    "checkpoint gone after delete");
                Assert(checkpoint.GetCheckpoint(id, out fetched, out reason) == NativeCallStatus.NotFound,
                    "get deleted checkpoint is NotFound");
                Assert(checkpoint.DeleteCheckpoint(id, out reason) == NativeCallStatus.NotFound,
                    "re-delete is NotFound");
                Assert(checkpoint.CreateCheckpoint(ValidCheckpoint(0f, "bad"), out id, out reason)
                    == NativeCallStatus.InvalidArgument && id == 0UL, "zero-radius create refused locally");

                // Resident checkpoint alpha gate: a non-opaque record is
                // rejected Unsupported with the shared resident alpha
                // reason after inner validation, sends no op20, and the
                // local create is rolled back (update restores previous).
                int upsertsBeforeAlpha = host.CountOp(FacadeNativeOps.CheckpointUpsert);
                CheckpointRecordV1 ghost = ValidCheckpoint(5f, "ghost");
                ghost.Argb = unchecked((int)0x80FF0000U);
                Assert(checkpoint.CreateCheckpoint(ghost, out id, out reason)
                    == NativeCallStatus.Unsupported && id == 0UL
                    && reason == GraphicsServiceProxy.ResidentAlphaUnsupportedReason,
                    "ghost-alpha checkpoint create must be exact Unsupported, got <"
                    + (reason ?? "<null>") + ">");
                Assert(host.CountOp(FacadeNativeOps.CheckpointUpsert) == upsertsBeforeAlpha,
                    "ghost-alpha create sent an op20 upsert");
                Assert(checkpoint.CreateCheckpoint(ValidCheckpoint(5f, "alpha-ok"), out id, out reason)
                    == NativeCallStatus.Ok && id != 0UL, "opaque checkpoint after ghost create");
                ulong alphaId = id;
                CheckpointRecordV1 ghostUpdate = ValidCheckpoint(9f, "ghost");
                ghostUpdate.Id = alphaId;
                ghostUpdate.Argb = unchecked((int)0x80FF0000U);
                Assert(checkpoint.UpdateCheckpoint(ghostUpdate, out reason)
                    == NativeCallStatus.Unsupported
                    && reason == GraphicsServiceProxy.ResidentAlphaUnsupportedReason,
                    "ghost-alpha checkpoint update must be exact Unsupported");
                Assert(host.CountOp(FacadeNativeOps.CheckpointUpsert) == upsertsBeforeAlpha + 1,
                    "ghost-alpha update sent an op20 upsert");
                Assert(checkpoint.GetCheckpoint(alphaId, out fetched, out reason) == NativeCallStatus.Ok
                    && fetched.Radius == 5f && fetched.Name == "alpha-ok",
                    "ghost-alpha update must restore the previous record");
                Assert(checkpoint.DeleteCheckpoint(alphaId, out reason) == NativeCallStatus.Ok,
                    "cleanup of alpha-ok checkpoint");

                // --- Player/Frame: installed, pending, zero host traffic ---
                int callsBeforePending = host.TotalCalls();
                PlayerSnapshotV1 playerSnap;
                Assert(player.GetPlayerSnapshot(out playerSnap, out reason) == NativeCallStatus.NotReady
                    && playerSnap == null && reason == PlayerServiceReasons.PendingHost,
                    "player read must be NotReady pending_host, got reason=<" + (reason ?? "<null>") + ">");
                Assert(player.SetWantedLevel(2, out reason) == NativeCallStatus.Unsupported
                    && reason == PlayerServiceReasons.PendingHost, "player wanted mutation pending");
                Assert(player.SetTimeScale(1f, out reason) == NativeCallStatus.Unsupported
                    && reason == PlayerServiceReasons.PendingHost, "player timescale mutation pending");
                Assert(player.SetWantedLevel(99, out reason) == NativeCallStatus.InvalidArgument,
                    "out-of-range wanted level is validated before the pending refusal");
                FrameSnapshotV1 frameSnap;
                Assert(frame.GetFrameSnapshot(out frameSnap, out reason) == NativeCallStatus.NotReady
                    && frameSnap == null && reason == FrameServiceReasons.PendingHost,
                    "frame read must be NotReady pending_host, got reason=<" + (reason ?? "<null>") + ">");
                Assert(host.TotalCalls() == callsBeforePending,
                    "pending player/frame probes reached the native host feed");
            }
        }

        private static void ResidentTransportCloseAndFault()
        {
            using (FakeNativeHost host = new FakeNativeHost(true, FakeNativeHost.PrefixV5))
            {
                CaptureHost(host);
                HostFacadeCallbacks callbacks = CapturedFacadeCallbacks();
                ResidentFacadeCallbackProxy transport =
                    new ResidentFacadeCallbackProxy(callbacks, 999UL);
                Assert(transport.OwnerToken == 999UL, "transport owner token");

                Assert(transport.OpenOwner() == (int)NativeCallStatus.Ok,
                    "OpenOwner (op 23) must succeed against the fake host");
                RecordedCall[] opens = host.CallsFor(FacadeNativeOps.OwnerOpen);
                Assert(opens.Length == 1 && opens[0].Words[0] == 999UL && opens[0].Words[15] == 999UL,
                    "op23 words[0]/words[15] must be the owner token");

                ulong[] result;
                int status = transport.Invoke(FacadeNativeOps.Focus, new ulong[15], null, out result);
                Assert(status == (int)NativeCallStatus.InvalidArgument
                    && host.TotalCalls() == opens.Length,
                    "transport refuses non-16 words locally without a host call");

                ulong[] focusWords = new ulong[16];
                focusWords[15] = 123456UL; // foreign stamp: transport must overwrite with 999
                status = transport.Invoke(FacadeNativeOps.Focus, focusWords, null, out result);
                Assert(status == (int)NativeCallStatus.Ok && result != null
                    && result.Length == 16 && result[0] == 2UL, "transport focus invoke");
                RecordedCall[] focusCalls = host.CallsFor(FacadeNativeOps.Focus);
                Assert(focusCalls.Length == 1 && focusCalls[0].Words[15] == 999UL,
                    "transport must stamp words[15]=owner on every op");

                host.ThrowOnOp = FacadeNativeOps.Focus;
                status = transport.Invoke(FacadeNativeOps.Focus, new ulong[16], null, out result);
                Assert(status == (int)NativeCallStatus.Fault && result != null && result.Length == 16,
                    "throwing host callback must become Fault, got " + status);
                bool allZero = true;
                for (int i = 0; i < result.Length; i++) if (result[i] != 0UL) allZero = false;
                Assert(allZero, "fault result words must be zeroed");
                host.ThrowOnOp = 0;

                host.ForcedStatus[FacadeNativeOps.Resolution] = 999;
                status = transport.Invoke(FacadeNativeOps.Resolution, new ulong[16], null, out result);
                Assert(status == 999, "unknown host status passes through the transport verbatim");
                host.ForcedStatus.Remove(FacadeNativeOps.Resolution);

                object bundle = CreateResidentServices(transport, callbacks);
                IInputServiceV1 input = (IInputServiceV1)GetResidentService(bundle, typeof(IInputServiceV1), "input");
                transport.Close();
                Assert(transport.IsClosed, "transport reports closed");
                transport.CleanupOwnerAfterClose();
                RecordedCall[] closes = host.CallsFor(FacadeNativeOps.OwnerClose);
                Assert(closes.Length == 1 && closes[0].Words[0] == 999UL && closes[0].Words[15] == 999UL,
                    "CleanupOwnerAfterClose must send op22 (owner, owner)");
                transport.Close(); // idempotent

                // Owner open/close are bootstrap-only: both public entry
                // points deny them locally, and the cleanup entry point
                // additionally refuses every op except checkpoint delete.
                int deniedBefore = host.TotalCalls();
                status = transport.Invoke(FacadeNativeOps.OwnerOpen, new ulong[16], null, out result);
                Assert(status == (int)NativeCallStatus.InvalidArgument && host.TotalCalls() == deniedBefore,
                    "public Invoke must deny op23 owner open");
                status = transport.Invoke(FacadeNativeOps.OwnerClose, new ulong[16], null, out result);
                Assert(status == (int)NativeCallStatus.InvalidArgument && host.TotalCalls() == deniedBefore,
                    "public Invoke must deny op22 owner close");
                status = transport.InvokeCleanup(FacadeNativeOps.Enqueue, new ulong[16], null, out result);
                Assert(status == (int)NativeCallStatus.InvalidArgument && host.TotalCalls() == deniedBefore,
                    "InvokeCleanup must deny every op except checkpoint delete (21)");

                // ...but the trusted cleanup path still deletes a record
                // after close (owner stamp enforced by the transport),
                // while the ordinary entry point stays BadState-closed.
                ulong[] deleteWords = new ulong[16];
                deleteWords[0] = 7UL;
                deleteWords[15] = 123456UL; // foreign stamp: transport must overwrite
                status = transport.InvokeCleanup(
                    FacadeNativeOps.CheckpointDelete, deleteWords, null, out result);
                RecordedCall[] cleanupDeletes = host.CallsFor(FacadeNativeOps.CheckpointDelete);
                Assert(status == (int)NativeCallStatus.Ok && cleanupDeletes.Length == 1
                    && cleanupDeletes[0].Words[0] == 7UL && cleanupDeletes[0].Words[15] == 999UL,
                    "InvokeCleanup op21 bypasses closed admission with the owner stamp enforced");

                int before = host.TotalCalls();
                status = transport.Invoke(FacadeNativeOps.Focus, new ulong[16], null, out result);
                Assert(status == (int)NativeCallStatus.BadState && host.TotalCalls() == before,
                    "closed transport refuses BadState without a host call");
                status = transport.Invoke(
                    FacadeNativeOps.CheckpointDelete, deleteWords, null, out result);
                Assert(status == (int)NativeCallStatus.BadState && host.TotalCalls() == before,
                    "ordinary Invoke op21 stays closed; only InvokeCleanup bypasses");

                bool down;
                string reason;
                NativeCallStatus serviceStatus = input.IsKeyDown(0x41, out down, out reason);
                Assert(serviceStatus != NativeCallStatus.Ok && !down,
                    "resident input over a closed transport must refuse, got " + serviceStatus);
                Assert(host.TotalCalls() == before,
                    "closed-admission input probe reached the host feed");
            }
        }

        // ----------------------------------------------------------------
        // Fixture plugin build (runtime CodeDom + Framework csc fallback)
        // ----------------------------------------------------------------

        private static string EnsurePluginBuilt()
        {
            if (_pluginDllPath != null) return _pluginDllPath;
            if (_pluginBuildError != null) throw new InvalidOperationException(_pluginBuildError);

            string exeDir = Path.GetDirectoryName(Assembly.GetExecutingAssembly().Location);
            Assert(!string.IsNullOrEmpty(exeDir), "cannot locate test exe directory");
            string sourcePath = Path.Combine(exeDir, FixtureSourceName);
            Assert(File.Exists(sourcePath),
                "fixture plugin source missing beside the test exe: " + sourcePath
                + " (the hardening script group copies managed\\tests\\"
                + FixtureSourceName + " there; see the group Copy entry)");
            string contractPath = typeof(ContractInfo).Assembly.Location;
            Assert(File.Exists(contractPath), "contract dll missing: " + contractPath);

            string dllPath = Path.Combine(exeDir, FixtureDllName);
            _pluginBuildError = TryCompileWithCodeDom(sourcePath, dllPath, contractPath);
            if (_pluginBuildError != null)
            {
                string cscError = TryCompileWithFrameworkCsc(sourcePath, dllPath, contractPath);
                _pluginBuildError = "CodeDom: " + _pluginBuildError + " | FrameworkCsc: " + cscError;
            }
            Assert(File.Exists(dllPath), "fixture plugin build failed: " + _pluginBuildError);
            _pluginDllPath = dllPath;
            return dllPath;
        }

        private static string FindNetStandardReference()
        {
            // The contract assembly is netstandard2.0; a net48 plugin
            // compile needs the netstandard facade reference or csc
            // fails CS0012 on System.Object/ValueType/IEquatable<T>.
            List<string> candidates = new List<string>();
            string runtimeDir = RuntimeEnvironment.GetRuntimeDirectory();
            candidates.Add(Path.Combine(runtimeDir, "Facades", "netstandard.dll"));
            string programFilesX86 = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86);
            if (!string.IsNullOrEmpty(programFilesX86))
            {
                candidates.Add(Path.Combine(programFilesX86, "Reference Assemblies",
                    "Microsoft", "Framework", ".NETFramework", "v4.8", "Facades", "netstandard.dll"));
            }
            string programFiles = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles);
            if (!string.IsNullOrEmpty(programFiles))
            {
                candidates.Add(Path.Combine(programFiles, "Reference Assemblies",
                    "Microsoft", "Framework", ".NETFramework", "v4.8", "Facades", "netstandard.dll"));
            }
            string nugetRoot = Environment.GetEnvironmentVariable("NUGET_PACKAGES");
            if (string.IsNullOrEmpty(nugetRoot))
            {
                nugetRoot = Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                    ".nuget", "packages");
            }
            string[] patterns = new string[]
            {
                Path.Combine(nugetRoot, "microsoft.netframework.referenceassemblies.net48",
                    "*", "build", ".NETFramework", "v4.8", "Facades", "netstandard.dll"),
                Path.Combine(nugetRoot, "microsoft.netframework.referenceassemblies",
                    "*", "build", ".NETFramework", "v4.8", "Facades", "netstandard.dll"),
                Path.Combine(nugetRoot, "netstandard.library.ref",
                    "*", "ref", "netstandard2.0", "netstandard.dll")
            };
            for (int i = 0; i < candidates.Count; i++)
            {
                if (File.Exists(candidates[i])) return candidates[i];
            }
            for (int i = 0; i < patterns.Length; i++)
            {
                string[] hits = Directory.GetFiles(
                    Path.GetDirectoryName(Path.GetDirectoryName(Path.GetDirectoryName(
                        Path.GetDirectoryName(patterns[i])))), "netstandard.dll",
                    SearchOption.AllDirectories);
                if (hits.Length > 0) return hits[0];
            }
            return null;
        }

        private static string TryCompileWithCodeDom(string sourcePath, string dllPath, string contractPath)
        {
            try
            {
                string netStandard = FindNetStandardReference();
                if (netStandard == null)
                {
                    return "netstandard.dll reference not found (plugin compile needs the "
                        + "netstandard facade beside the netstandard2.0 contract)";
                }
                Microsoft.CSharp.CSharpCodeProvider provider = new Microsoft.CSharp.CSharpCodeProvider();
                System.CodeDom.Compiler.CompilerParameters parameters =
                    new System.CodeDom.Compiler.CompilerParameters();
                parameters.GenerateExecutable = false;
                parameters.GenerateInMemory = false;
                parameters.IncludeDebugInformation = false;
                parameters.CompilerOptions = "/optimize+";
                parameters.OutputAssembly = dllPath;
                parameters.ReferencedAssemblies.Add(contractPath);
                parameters.ReferencedAssemblies.Add(netStandard);
                parameters.ReferencedAssemblies.Add(
                    Path.Combine(RuntimeEnvironment.GetRuntimeDirectory(), "System.dll"));
                System.CodeDom.Compiler.CompilerResults results =
                    provider.CompileAssemblyFromFile(parameters, sourcePath);
                if (results.Errors.HasErrors)
                {
                    StringBuilder builder = new StringBuilder();
                    for (int i = 0; i < results.Errors.Count; i++)
                    {
                        builder.Append(results.Errors[i].ToString());
                        builder.Append("; ");
                    }
                    return builder.ToString();
                }
                return null;
            }
            catch (Exception ex)
            {
                return Deny(ex);
            }
        }

        private static string TryCompileWithFrameworkCsc(string sourcePath, string dllPath, string contractPath)
        {
            try
            {
                string cscPath = Path.Combine(RuntimeEnvironment.GetRuntimeDirectory(), "csc.exe");
                if (!File.Exists(cscPath)) return "csc.exe not found at " + cscPath;
                string systemDll = Path.Combine(RuntimeEnvironment.GetRuntimeDirectory(), "System.dll");
                string netStandard = FindNetStandardReference();
                if (netStandard == null) return "netstandard.dll reference not found";
                ProcessStartInfo start = new ProcessStartInfo();
                start.FileName = cscPath;
                start.UseShellExecute = false;
                start.RedirectStandardOutput = true;
                start.RedirectStandardError = true;
                start.Arguments = "/nologo /target:library /langversion:5 /optimize+ /out:\""
                    + dllPath + "\" /reference:\"" + contractPath + "\" /reference:\""
                    + netStandard + "\" /reference:\""
                    + systemDll + "\" \"" + sourcePath + "\"";
                using (Process process = Process.Start(start))
                {
                    string stdout = process.StandardOutput.ReadToEndAsync().Result;
                    string stderr = process.StandardError.ReadToEndAsync().Result;
                    if (!process.WaitForExit(WaitMs))
                    {
                        try { process.Kill(); } catch (Exception) { }
                        return "csc timed out";
                    }
                    if (process.ExitCode != 0)
                    {
                        return "csc exit " + process.ExitCode + ": " + stdout + stderr;
                    }
                }
                return null;
            }
            catch (Exception ex)
            {
                return Deny(ex);
            }
        }

        private static void AssertLog(FakeNativeHost host, string substring, string label)
        {
            Assert(host.HasLog(substring),
                label + ": missing log <" + substring + ">; logs:\n" + host.DumpLogs());
        }

        // ----------------------------------------------------------------
        // 4/5. Direct ChildLoader through the exact-"1" env flag
        // ----------------------------------------------------------------

        private const ulong DirectLoaderOwnerToken = 4242UL;

        private static int RunDirectLoaderCase(string envValue, bool useTransport,
            FakeNativeHost host, out int secondConfigure)
        {
            // Builds a fresh loader + transport over this host, configures,
            // initializes the real fixture plugin, ticks all probes once,
            // then cleans up (which also drives the OnUnload probes).
            // Returns the first ConfigureFacade status; secondConfigure is
            // a repeat attempt (or -999 when the first was refused).
            Environment.SetEnvironmentVariable(FacadeEnvName, envValue);
            CaptureHost(host);
            HostFacadeCallbacks callbacks = CapturedFacadeCallbacks();
            ResidentFacadeCallbackProxy transport = null;
            if (useTransport && callbacks != null)
            {
                transport = new ResidentFacadeCallbackProxy(callbacks, DirectLoaderOwnerToken);
                if (string.Equals(envValue, "1", StringComparison.Ordinal))
                {
                    // Production BootstrapHost opens the owner before
                    // ConfigureFacade; only do so on the enabled path.
                    Assert(transport.OpenOwner() == (int)NativeCallStatus.Ok,
                        "direct OpenOwner failed");
                }
            }

            ChildLoader loader = new ChildLoader();
            string error;
            int configure = loader.ConfigureFacade(transport, DirectLoaderOwnerToken, out error);
            secondConfigure = -999;
            if (configure == Status.Ok)
            {
                string secondError;
                secondConfigure = loader.ConfigureFacade(
                    transport, DirectLoaderOwnerToken, out secondError);
            }

            string pluginPath = EnsurePluginBuilt();
            int init = loader.Initialize(
                pluginPath, FixtureEntryType,
                typeof(ContractInfo).Assembly.Location,
                typeof(ContractInfo).Assembly.FullName,
                "happy", host.LogFunctionPointer, host.LogContext, out error);
            Assert(init == Status.Ok,
                "direct ChildLoader.Initialize(env=<" + (envValue ?? "<unset>") + ">) failed: "
                + init + "/" + (error ?? "<null>"));

            ulong attempts;
            string tickError;
            StepResultV1 step = loader.Tick(new TickV1(1UL, 0.016, 15U), out attempts, out tickError);
            Assert(step.Size == 16 && step.Status == ManagedStatus.Ok,
                "aggregate tick must yield Ok, got status=" + step.Status
                + " size=" + step.Size + " error=" + (tickError ?? "<null>"));

            ulong cleanupAttempts;
            int cleanup = loader.TryCleanup(5000, out cleanupAttempts, out error);
            Assert(cleanup == Status.Ok || cleanup == Status.CleanupFault,
                "direct loader cleanup expected Ok/CleanupFault, got " + cleanup
                + "/" + (error ?? "<null>"));
            return configure;
        }

        private static void ChildLoaderFlagExact1RealPlugin()
        {
            using (FakeNativeHost host = new FakeNativeHost(true, FakeNativeHost.PrefixV5))
            {
                int secondConfigure;
                int configure = RunDirectLoaderCase("1", true, host, out secondConfigure);
                Assert(configure == Status.Ok, "flag=1 ConfigureFacade must be Ok, got " + configure);
                Assert(secondConfigure == Status.Rejected,
                    "second ConfigureFacade must be Rejected (once-only), got " + secondConfigure);

                AssertLog(host, "RESFACADE load present input=True graphics=True checkpoint=True player=True frame=True",
                    "flag=1 installs all five resident services");
                AssertLog(host, "RESFACADE present input=True", "flag=1 input present");
                AssertLog(host, "RESFACADE present graphics=True", "flag=1 graphics present");
                AssertLog(host, "RESFACADE present checkpoint=True", "flag=1 checkpoint present");
                AssertLog(host, "RESFACADE present player=True", "flag=1 player present");
                AssertLog(host, "RESFACADE present frame=True", "flag=1 frame present");

                AssertLog(host, "RESFACADE input tick key status=0 down=True", "plugin input key");
                AssertLog(host, "RESFACADE input tick focus status=0 focused=True", "plugin input focus");
                AssertLog(host, "RESFACADE input tick control status=0 value=0.75", "plugin input control");
                AssertLog(host, "RESFACADE input tick disable status=0", "plugin input disable");
                AssertLog(host, "RESFACADE graphics tick text status=0", "plugin graphics text");
                AssertLog(host, "RESFACADE graphics tick resolution status=0 w=1280 h=720", "plugin graphics resolution");
                AssertLog(host, "RESFACADE checkpoint create status=0 id=1", "plugin checkpoint create");

                // Player/Frame are installed but pending: exact contract reasons.
                AssertLog(host, "RESFACADE player tick get status=-18 snapNull=True reason="
                    + PlayerServiceReasons.PendingHost, "plugin player pending");
                AssertLog(host, "RESFACADE player tick wanted status=-6 reason="
                    + PlayerServiceReasons.PendingHost, "plugin player wanted pending");
                AssertLog(host, "RESFACADE frame tick get status=-18 snapNull=True reason="
                    + FrameServiceReasons.PendingHost, "plugin frame pending");

                // Draws reached the captured native host queue, stamped
                // with the generation owner token from ConfigureFacade.
                RecordedCall[] draws = host.CallsFor(FacadeNativeOps.Enqueue);
                Assert(draws.Length >= 4, "plugin draws did not reach the host queue, got " + draws.Length);
                Assert(draws[0].PayloadText == "Arial\nHello" && draws[0].Words[15] == DirectLoaderOwnerToken,
                    "plugin text draw payload/owner, got <" + (draws[0].PayloadText ?? "<null>")
                    + "> owner=" + draws[0].Words[15]);
                RecordedCall[] opens = host.CallsFor(FacadeNativeOps.OwnerOpen);
                Assert(opens.Length == 1 && opens[0].Words[0] == DirectLoaderOwnerToken,
                    "direct case must send exactly one op23 owner open");
                // TryCleanup deletes the still-live fixture checkpoint
                // (created on the aggregate tick) through op21.
                RecordedCall[] cleanupDeletes = host.CallsFor(FacadeNativeOps.CheckpointDelete);
                Assert(cleanupDeletes.Length >= 1
                    && cleanupDeletes[cleanupDeletes.Length - 1].Words[0] == 1UL
                    && cleanupDeletes[cleanupDeletes.Length - 1].Words[15] == DirectLoaderOwnerToken,
                    "cleanup must delete the live resident checkpoint via op21");

                // Closed admission: the OnUnload probes ran during cleanup
                // and the child facade gate refused them with BadState.
                AssertLog(host, "RESFACADE input unload key status=-7 down=False reason="
                    + FacadeWrapperReasons.GateClosed, "unload gate-closed refusal");
                Assert(!host.HasLog("RESFACADE input unload key status=0 down=True"),
                    "unload key probe succeeded after admission closed:\n" + host.DumpLogs());
                AssertLog(host, "RESFACADE unload done", "unload completed");
            }
        }

        private static void ChildLoaderFlagOnNullTransport()
        {
            // SENTINEL_FACADE_SERVICES=1 with no validated V5 tail: a null
            // transport is a legitimate binding. Only the transport-free
            // services are installed (checkpoint desired-state registry,
            // pending player/frame); input/graphics stay absent and no
            // host callback traffic occurs.
            using (FakeNativeHost host = new FakeNativeHost(true, FakeNativeHost.PrefixV5))
            {
                int secondConfigure;
                int configure = RunDirectLoaderCase("1", false, host, out secondConfigure);
                Assert(configure == Status.Ok,
                    "null-transport ConfigureFacade with flag=1 must be Ok, got " + configure);
                AssertLog(host, "RESFACADE present input=False", "null transport input absent");
                AssertLog(host, "RESFACADE present graphics=False", "null transport graphics absent");
                AssertLog(host, "RESFACADE present checkpoint=True", "null transport checkpoint present");
                AssertLog(host, "RESFACADE present player=True", "null transport player present");
                AssertLog(host, "RESFACADE present frame=True", "null transport frame present");
                AssertLog(host, "RESFACADE checkpoint create status=0 id=1",
                    "null transport checkpoint is local desired state");
                AssertLog(host, "RESFACADE player tick get status=-18 snapNull=True reason="
                    + PlayerServiceReasons.PendingHost, "null transport player pending");
                Assert(host.TotalCalls() == 0,
                    "null transport must send no host callbacks, calls=" + host.TotalCalls());
            }
        }

        private static void ChildLoaderFlagOffAbsence()
        {
            string[] offValues = new string[] { null, "", "0", "true", "TRUE", " 1", "1 ", "2", "-1" };
            for (int i = 0; i < offValues.Length; i++)
            {
                string value = offValues[i];
                using (FakeNativeHost host = new FakeNativeHost(true, FakeNativeHost.PrefixV5))
                {
                    int secondConfigure;
                    int configure = RunDirectLoaderCase(value, true, host, out secondConfigure);
                    string label = "flag=<" + (value ?? "<unset>") + ">";
                    Assert(configure == Status.Rejected,
                        label + " ConfigureFacade must be Rejected, got " + configure);
                    AssertLog(host, "RESFACADE present input=False", label + " input absent");
                    AssertLog(host, "RESFACADE present graphics=False", label + " graphics absent");
                    AssertLog(host, "RESFACADE present checkpoint=False", label + " checkpoint absent");
                    AssertLog(host, "RESFACADE present player=False", label + " player absent");
                    AssertLog(host, "RESFACADE present frame=False", label + " frame absent");
                    Assert(host.TotalCalls() == 0,
                        label + " reached the native host feed with the flag off, calls="
                        + host.TotalCalls());
                }
            }
        }

        // ----------------------------------------------------------------
        // 6/7. BootstrapHost.LoadBoundary real child generations
        // ----------------------------------------------------------------

        private static void SetupExternalPluginLog(FakeNativeHost host, string fileName)
        {
            string exeDir = Path.GetDirectoryName(Assembly.GetExecutingAssembly().Location);
            string path = Path.Combine(exeDir, fileName);
            try { if (File.Exists(path)) File.Delete(path); } catch (Exception) { }
            host.ExternalLogPath = path;
            Environment.SetEnvironmentVariable("RESFACADE_LOG_PATH", path);
        }

        private static int LoadViaBoundary(FakeNativeHost host, out ulong token)
        {
            string pluginPath = EnsurePluginBuilt();
            string contractPath = typeof(ContractInfo).Assembly.Location;
            string request = string.Join("\n", new string[]
            {
                pluginPath,
                FixtureEntryType,
                FileHash.Sha256Hex(pluginPath),
                FileHash.Sha256Hex(contractPath),
                RequestParser.ExpectedTitleIdentity,
                "happy"
            });
            byte[] bytes = new UTF8Encoding(false).GetBytes(request);
            IntPtr ptr = Marshal.AllocHGlobal(bytes.Length);
            try
            {
                Marshal.Copy(bytes, 0, ptr, bytes.Length);
                return BootstrapHost.LoadBoundary(ptr, (uint)bytes.Length, out token);
            }
            finally
            {
                Marshal.FreeHGlobal(ptr);
            }
        }

        private static int AdvanceViaBoundary(ulong token, ulong index, uint flags)
        {
            NativeTickV1 tick = new NativeTickV1();
            tick.Index = index;
            tick.DeltaSeconds = 0.016;
            tick.Flags = flags;
            IntPtr tickPtr = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(NativeTickV1)));
            IntPtr resultPtr = Marshal.AllocHGlobal(Marshal.SizeOf(typeof(NativeStepResultV1)));
            try
            {
                Marshal.StructureToPtr(tick, tickPtr, false);
                int status = BootstrapHost.AdvanceBoundary(token, tickPtr, resultPtr);
                object boxed = Marshal.PtrToStructure(resultPtr, typeof(NativeStepResultV1));
                NativeStepResultV1 result = (NativeStepResultV1)boxed;
                Assert(result.Size == 16, "step result size must be 16, got " + result.Size);
                Assert(status == Status.Ok || result.Status == Status.Ok,
                    "advance status=" + status + " step=" + result.Status);
                return result.Status;
            }
            finally
            {
                Marshal.FreeHGlobal(tickPtr);
                Marshal.FreeHGlobal(resultPtr);
            }
        }

        private static void LoadBoundaryRealChild()
        {
            Environment.SetEnvironmentVariable(FacadeEnvName, "1");
            using (FakeNativeHost host = new FakeNativeHost(true, FakeNativeHost.PrefixV5))
            {
                SetupExternalPluginLog(host, "resident-facade-boundary-plugin.log");
                CaptureHost(host);
                Assert(CapturedFacadeCallbacks() != null, "boundary host must capture the V5 facade tail");

                ulong token;
                int load = LoadViaBoundary(host, out token);
                Assert(load == Status.Ok && token != 0,
                    "LoadBoundary with pinned V5 host expected Ok/nonzero token, got "
                    + load + "/" + token);

                AssertLog(host, "RESFACADE load present input=True graphics=True checkpoint=True player=True frame=True",
                    "real child received all five resident services");
                RecordedCall[] opens = host.CallsFor(FacadeNativeOps.OwnerOpen);
                Assert(opens.Length >= 1 && opens[0].Words[0] == token && opens[0].Words[15] == token,
                    "LoadBoundary must open the generation owner (op23) with the session token");

                AdvanceViaBoundary(token, 1UL, 1U);
                AssertLog(host, "RESFACADE input tick key status=0 down=True", "boundary input key");
                AssertLog(host, "RESFACADE input tick control status=0 value=0.75", "boundary input control");
                Assert(host.CountOp(FacadeNativeOps.Key) >= 1
                    && host.CountOp(FacadeNativeOps.DisableControl) == 1,
                    "boundary input reached ops 2 and 4");

                host.Tick = 101;
                AdvanceViaBoundary(token, 2UL, 2U);
                AssertLog(host, "RESFACADE graphics tick text status=0", "boundary graphics text");
                AssertLog(host, "RESFACADE graphics tick resolution status=0 w=1280 h=720",
                    "boundary graphics resolution");
                RecordedCall[] draws = host.CallsFor(FacadeNativeOps.Enqueue);
                Assert(draws.Length == 4 && draws[0].PayloadText == "Arial\nHello"
                    && draws[0].Words[15] == token,
                    "boundary draws reached the captured host queue stamped with the session token");

                AdvanceViaBoundary(token, 3UL, 4U);
                AssertLog(host, "RESFACADE checkpoint create status=0 id=1", "boundary checkpoint create");
                AssertLog(host, "RESFACADE checkpoint exists status=0 exists=True", "boundary checkpoint exists");
                RecordedCall[] upserts = host.CallsFor(FacadeNativeOps.CheckpointUpsert);
                Assert(upserts.Length == 1 && upserts[0].Words[15] == token,
                    "boundary checkpoint create must sync op20 with the session token");
                AdvanceViaBoundary(token, 4UL, 4U);
                AssertLog(host, "RESFACADE checkpoint delete status=0 id=1", "boundary checkpoint delete");
                AssertLog(host, "RESFACADE checkpoint existsAfter status=0 exists=False",
                    "boundary checkpoint deleted");

                int callsBeforePending = host.TotalCalls();
                AdvanceViaBoundary(token, 5UL, 8U);
                AssertLog(host, "RESFACADE player tick get status=-18 snapNull=True reason="
                    + PlayerServiceReasons.PendingHost, "boundary player pending");
                AssertLog(host, "RESFACADE frame tick get status=-18 snapNull=True reason="
                    + FrameServiceReasons.PendingHost, "boundary frame pending");
                Assert(host.TotalCalls() == callsBeforePending,
                    "pending probes reached the host feed in the real child");

                int unload = BootstrapHost.UnloadBoundary(token, 5000);
                if (unload != Status.Unloaded)
                {
                    unload = BootstrapHost.UnloadBoundary(token, 5000);
                }
                Assert(unload == Status.Unloaded,
                    "boundary unload expected Unloaded after retry, got " + unload);
                AssertLog(host, "RESFACADE input unload key status=-7 down=False reason="
                    + FacadeWrapperReasons.GateClosed,
                    "boundary unload probes ran under closed admission");
                Assert(!host.HasLog("RESFACADE input unload key status=0 down=True"),
                    "boundary unload succeeded after admission closed:\n" + host.DumpLogs());
                RecordedCall[] closes = host.CallsFor(FacadeNativeOps.OwnerClose);
                Assert(closes.Length >= 1 && closes[0].Words[0] == token && closes[0].Words[15] == token,
                    "unload must purge the owner (op22) with the session token");
                Assert(BootstrapHost.InspectBoundary(token, 0) == 0,
                    "boundary session still active after unload");
            }
        }

        private static void LoadBoundaryFacadeAbsent()
        {
            Environment.SetEnvironmentVariable(FacadeEnvName, "1");
            using (FakeNativeHost host = new FakeNativeHost(false, FakeNativeHost.PrefixV4))
            {
                SetupExternalPluginLog(host, "resident-facade-absent-plugin.log");
                CaptureHost(host);
                Assert(CapturedFacadeCallbacks() == null, "V4 host must capture no facade callbacks");

                ulong token;
                int load = LoadViaBoundary(host, out token);
                if (load != Status.Ok)
                {
                    // A rejection with no facade traffic is also an honest
                    // absence outcome; an Ok load must prove it via logs.
                    Assert(token == 0 || load == Status.Rejected || load == Status.Fault,
                        "absent-facade load returned unexpected status " + load);
                    Assert(host.TotalCalls() == 0, "absent-facade load reached the host feed");
                    return;
                }

                // Flag is "1" but no V5 tail was captured: BootstrapHost
                // binds a null transport, so only the transport-free
                // pending/desired-state services are installed.
                AssertLog(host, "RESFACADE present input=False", "absent V4 input");
                AssertLog(host, "RESFACADE present graphics=False", "absent V4 graphics");
                AssertLog(host, "RESFACADE present checkpoint=True", "absent V4 checkpoint local registry");
                AssertLog(host, "RESFACADE present player=True", "absent V4 player pending present");
                AssertLog(host, "RESFACADE present frame=True", "absent V4 frame pending present");
                AdvanceViaBoundary(token, 1UL, 1U | 2U);
                AdvanceViaBoundary(token, 2UL, 4U);
                AssertLog(host, "RESFACADE checkpoint create status=0 id=1",
                    "absent V4 checkpoint create is local desired state");
                AdvanceViaBoundary(token, 3UL, 8U);
                AssertLog(host, "RESFACADE player tick get status=-18 snapNull=True reason="
                    + PlayerServiceReasons.PendingHost, "absent V4 player pending");
                Assert(host.TotalCalls() == 0,
                    "absent-facade probes reached the host feed, calls=" + host.TotalCalls());
                int unload = BootstrapHost.UnloadBoundary(token, 5000);
                if (unload != Status.Unloaded) unload = BootstrapHost.UnloadBoundary(token, 5000);
                Assert(unload == Status.Unloaded, "absent-facade unload expected Unloaded, got " + unload);
            }
        }
    }
}
