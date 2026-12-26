// Compilation: this file + Sentinel.Managed.Bootstrap\*.cs sources, Contract DLL (x64 exe, C#5).
// Actual-logic regression tests for BootstrapHost.InspectBoundary operation 5: the real session
// lease (SessionCallbackLease.TryRun), real WorldServiceProxy.ConfirmHostOwnerClosed claim and
// deferred-stop drain, and real Inspect preflight mapping. Only state setup is fabricated (a
// pending stop with no backend owner, unreachable via public proxy ops) via test-only reflection;
// no production code is modified. Backend Cancel hook is barrier-synchronized (no sleeps).
// Third test: the ActiveCount lease makes a concurrent Unload wait out confirmation.
using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    public sealed class BootstrapHostInspect5Tests
    {
        private const ulong CallbackToken = 0x5EED5001UL;
        private const ulong RejectedToken = 0x5EED5002UL;
        private const ulong LeaseUnloadToken = 0x5EED5003UL;
        private const ulong ModelKey = 0x1111111111111111UL;
        private const ulong RequestId = 88UL;
        private const int JoinMs = 10000;

        public static int Main()
        {
            List<KeyValuePair<string, Action>> tests = new List<KeyValuePair<string, Action>>();
            tests.Add(T("Inspect5ConfirmationRunsOutsideSessionGate", Inspect5ConfirmationRunsOutsideSessionGate));
            tests.Add(T("Inspect5CurrentAttemptRejectsWithoutCancel", Inspect5CurrentAttemptRejectsWithoutCancel));
            tests.Add(T("Inspect5LeaseBlocksUnloadAttemptUntilRelease", Inspect5LeaseBlocksUnloadAttemptUntilRelease));
            tests.Add(T("SyncNativeCallProxyWhitelistAndScalarPath", SyncNativeCallProxyWhitelistAndScalarPath));
            tests.Add(T("SyncNativeCallProxyRejectsAsyncAndFaultsClosed", SyncNativeCallProxyRejectsAsyncAndFaultsClosed));
            tests.Add(T("ChildNativeCallProxyAdmissionAndConfigure", ChildNativeCallProxyAdmissionAndConfigure));
            tests.Add(T("SyncNativeCallProxyCloseRaceAndIdle", SyncNativeCallProxyCloseRaceAndIdle));
            tests.Add(T("FailedLoadRetainsWhileSyncProxyActive", FailedLoadRetainsWhileSyncProxyActive));
            int failures = 0;
            foreach (KeyValuePair<string, Action> test in tests)
            {
                try { test.Value(); Console.WriteLine("PASS " + test.Key); }
                catch (Exception ex)
                {
                    failures++;
                    Console.WriteLine("FAIL " + test.Key + ": " + ex.GetType().FullName + ": " + ex.Message);
                    Console.Error.WriteLine(ex.ToString());
                }
            }
            Console.WriteLine(failures == 0 ? "ALL PASS" : "FAILURES=" + failures);
            return failures == 0 ? 0 : 1;
        }

        private static KeyValuePair<string, Action> T(string name, Action test)
        {
            return new KeyValuePair<string, Action>(name, test);
        }

        // Barrier proof: while the Inspect-5 confirmation drains the queued stop into the
        // backend Cancel hook, a probe thread must be able to take session.Gate and observe
        // the active lease (Inspect 0 == 1). Pre-fix code held Gate across the callback, so
        // the probe times out, CancelSawProbe stays false, and this test fails (bounded ~4s).
        private static void Inspect5ConfirmationRunsOutsideSessionGate()
        {
            SessionFixture fixture = SessionFixture.Create(CallbackToken, false);
            try
            {
                bool probeEntered = false;
                bool probeGotGate = false;
                int probeActiveDuring = -1;
                Exception probeError = null;
                Exception inspectError = null;
                int inspectResult = int.MinValue;

                Thread probe = new Thread(delegate()
                {
                    try
                    {
                        probeEntered = fixture.Stub.CancelEntered.Wait(5000);
                        if (!probeEntered) return;
                        probeGotGate = Monitor.TryEnter(fixture.Session.Gate, 3000);
                        if (!probeGotGate) return;
                        try { probeActiveDuring = BootstrapHost.InspectBoundary(CallbackToken, 0); }
                        finally { Monitor.Exit(fixture.Session.Gate); }
                        fixture.Stub.ProbeDone.Set();
                    }
                    catch (Exception ex) { probeError = ex; }
                });
                probe.IsBackground = true;
                probe.Name = "inspect5-gate-probe";

                Thread inspect = new Thread(delegate()
                {
                    try { inspectResult = BootstrapHost.InspectBoundary(CallbackToken, InspectNativeOwnerClosed); }
                    catch (Exception ex) { inspectError = ex; }
                });
                inspect.IsBackground = true;
                inspect.Name = "inspect5-confirmation";

                probe.Start();
                inspect.Start();
                bool inspectJoined = inspect.Join(JoinMs);
                bool probeJoined = probe.Join(JoinMs);

                Assert(inspectError == null, "Inspect5 thread error: " + ErrorText(inspectError));
                Assert(probeError == null, "probe thread error: " + ErrorText(probeError));
                Assert(inspectJoined, "Inspect5 thread did not finish within " + JoinMs + "ms");
                Assert(probeJoined, "probe thread did not finish within " + JoinMs + "ms");
                Assert(probeEntered, "backend Cancel callback never entered during Inspect5 deferred-stop drain");
                Assert(inspectResult == (int)NativeCallStatus.Ok,
                    "Inspect5 expected Ok (" + (int)NativeCallStatus.Ok + ") got " + inspectResult);
                Assert(fixture.Stub.CancelCalls == 1,
                    "expected exactly one drained backend Cancel, calls=" + fixture.Stub.CancelCalls);
                Assert(fixture.Stub.CancelSawProbe,
                    "session.Gate was held across the Inspect5 confirmation drain: probe could not acquire Gate while Cancel waited");
                Assert(probeGotGate, "probe could not acquire session.Gate during Inspect5 confirmation");
                Assert(probeActiveDuring == 1,
                    "Inspect 0 during confirmation expected active lease 1, got " + probeActiveDuring);
                Assert(BootstrapHost.InspectBoundary(CallbackToken, 0) == 0,
                    "Inspect5 active lease was not released after confirmation");
            }
            finally { fixture.Dispose(); }
        }

        // An in-flight unload attempt must reject Inspect 5 with NotReady before any lease or
        // callback: the pending stop stays queued and the backend Cancel hook never runs.
        private static void Inspect5CurrentAttemptRejectsWithoutCancel()
        {
            SessionFixture fixture = SessionFixture.Create(RejectedToken, true);
            try
            {
                int result = BootstrapHost.InspectBoundary(RejectedToken, InspectNativeOwnerClosed);
                Assert(result == (int)NativeCallStatus.NotReady,
                    "CurrentAttempt!=null expected NotReady (" + (int)NativeCallStatus.NotReady + ") got " + result);
                Assert(fixture.Stub.CancelCalls == 0,
                    "rejected Inspect5 entered backend Cancel, calls=" + fixture.Stub.CancelCalls);
                Assert(!fixture.Stub.CancelEntered.IsSet,
                    "rejected Inspect5 reached the backend Cancel barrier hook");
                Assert(BootstrapHost.InspectBoundary(RejectedToken, 0) == 0,
                    "rejected Inspect5 leaked an active lease");
                Assert(fixture.StopPending && !fixture.StopStarted,
                    "rejected Inspect5 consumed the pending stop (pending=" + fixture.StopPending
                    + ", started=" + fixture.StopStarted + ")");
            }
            finally { fixture.Dispose(); }
        }

        // While Inspect5's drain is blocked, require a published unload attempt,
        // waiting worker and caller, available Gate, lease 1 and no TryCleanup.
        // Cleanup entry is signaled after the lease is released.
        // Fixture Domain is null, so post-release completion is the domain Fault.
        private static void Inspect5LeaseBlocksUnloadAttemptUntilRelease()
        {
            SessionFixture fixture = SessionFixture.CreateLeaseUnload(LeaseUnloadToken);
            Thread inspect = null;
            Thread unload = null;
            try
            {
                int inspectResult = int.MinValue;
                Exception inspectError = null;
                int unloadResult = int.MinValue;
                Exception unloadError = null;

                inspect = new Thread(delegate()
                {
                    try { inspectResult = BootstrapHost.InspectBoundary(LeaseUnloadToken, InspectNativeOwnerClosed); }
                    catch (Exception ex) { inspectError = ex; }
                });
                inspect.IsBackground = true;
                inspect.Name = "inspect5-lease-confirmation";

                unload = new Thread(delegate()
                {
                    try { unloadResult = BootstrapHost.UnloadBoundary(LeaseUnloadToken, 5000); }
                    catch (Exception ex) { unloadError = ex; }
                });
                unload.IsBackground = true;
                unload.Name = "inspect5-lease-unload";

                inspect.Start();
                Assert(fixture.Stub.CancelEntered.Wait(5000),
                    "Inspect5 drain never entered backend Cancel; lease was never established");
                // Reserve already succeeded (CleanupCompleted was 1); now arm the
                // beyond-drain signal under Gate before starting unload.
                lock (fixture.Session.Gate)
                {
                    fixture.Session.Loader = fixture.Loader;
                    fixture.Session.CleanupCompleted = 0;
                }
                unload.Start();
                AssertUnloadWorkerReachedActiveDrainWait(fixture, unload);

                fixture.Stub.ProbeDone.Set();
                Assert(fixture.Loader.CleanupEntered.Wait(5000),
                    "unload worker never entered TryCleanup after lease release");
                bool inspectJoined = inspect.Join(JoinMs);
                bool unloadJoined = unload.Join(JoinMs);
                Assert(inspectError == null, "Inspect5 thread error: " + ErrorText(inspectError));
                Assert(unloadError == null, "unload thread error: " + ErrorText(unloadError));
                Assert(inspectJoined, "Inspect5 thread did not finish within " + JoinMs + "ms after release");
                Assert(unloadJoined, "unload thread did not finish within " + JoinMs + "ms after lease release");
                Assert(inspectResult == (int)NativeCallStatus.Ok,
                    "Inspect5 expected Ok (" + (int)NativeCallStatus.Ok + ") got " + inspectResult);
                Assert(fixture.Stub.CancelCalls == 1,
                    "expected exactly one drained backend Cancel, calls=" + fixture.Stub.CancelCalls);
                Assert(fixture.Stub.CancelSawProbe,
                    "explicit-release Cancel drain timed out before ProbeDone was set");
                Assert(fixture.Loader.CleanupCalls == 1,
                    "expected exactly one post-release TryCleanup, calls=" + fixture.Loader.CleanupCalls);
                Assert(BootstrapHost.InspectBoundary(LeaseUnloadToken, 0) == 0,
                    "Inspect5 active lease was not released after confirmation");
                Assert(unloadResult == Status.Fault,
                    "post-release unload attempt expected fixture null-Domain Fault (" + Status.Fault
                    + ") got " + unloadResult);
            }
            finally
            {
                fixture.Stub.ProbeDone.Set();
                try { if (inspect != null) inspect.Join(JoinMs); } catch (Exception) { }
                try { if (unload != null) unload.Join(JoinMs); } catch (Exception) { }
                fixture.Dispose();
            }
        }

        // Positive barrier, fail-closed: capture the published attempt under Gate,
        // release it, then observe (outside Gate) worker+caller blocked, attempt
        // unfinished, lease still 1, and TryCleanup not yet entered.
        private static void AssertUnloadWorkerReachedActiveDrainWait(SessionFixture fixture, Thread unload)
        {
            const int RequiredSustained = 5;
            const int DeadlineMs = 3000;
            int sustained = 0;
            int lastActive = -1;
            int lastState = -1;
            UnloadAttempt observedAttempt = null;
            SpinWait spin = new SpinWait();
            Stopwatch watch = Stopwatch.StartNew();
            while (watch.ElapsedMilliseconds < DeadlineMs)
            {
                bool stage = false;
                if (Monitor.TryEnter(fixture.Session.Gate, 0))
                {
                    try
                    {
                        UnloadAttempt attempt = fixture.Session.CurrentAttempt;
                        if (attempt != null)
                        {
                            if (observedAttempt == null) observedAttempt = attempt;
                            lastActive = fixture.Session.ActiveCount;
                            lastState = fixture.Session.State;
                            stage = object.ReferenceEquals(attempt, observedAttempt)
                                && lastActive == 1
                                && lastState == GenerationSession.StateClosing;
                        }
                    }
                    finally { Monitor.Exit(fixture.Session.Gate); }
                }
                if (stage && observedAttempt != null)
                {
                    Thread worker = observedAttempt.Worker;
                    stage = worker != null && worker.IsAlive
                        && (worker.ThreadState & System.Threading.ThreadState.WaitSleepJoin) != 0
                        && (unload.ThreadState & System.Threading.ThreadState.WaitSleepJoin) != 0
                        && !observedAttempt.Done.IsSet
                        && !fixture.Loader.CleanupEntered.IsSet;
                }
                if (stage)
                {
                    sustained++;
                    if (sustained >= RequiredSustained) break;
                }
                else sustained = 0;
                spin.SpinOnce();
                Thread.Yield();
            }
            Assert(sustained >= RequiredSustained,
                "unload worker never reached the active-drain wait stage within " + DeadlineMs
                + "ms (sustained=" + sustained + ", active=" + lastActive + ", state=" + lastState
                + ", cleanupEntered=" + fixture.Loader.CleanupEntered.IsSet
                + ", unloadState=" + unload.ThreadState + ")");
        }

        private const uint InspectNativeOwnerClosed = 5;

        private static string ErrorText(Exception ex)
        {
            return ex == null ? "<null>" : ex.GetType().FullName + ": " + ex.Message;
        }

        private static void Assert(bool condition, string message)
        {
            if (!condition) throw new InvalidOperationException(message);
        }

        // One fabricated generation: Retained session (admission closed, cleanup completed,
        // no domain unload) registered in BootstrapHost.Sessions, plus a real
        // WorldServiceProxy owning one fabricated pending stop (StopPending=true,
        // StopStarted=false) with no backend operation active, so ConfirmHostOwnerClosed
        // itself claims the backend and its finally-drain executes backend Cancel.
        private sealed class SessionFixture : IDisposable
        {
            internal GenerationSession Session;
            internal WorldServiceProxy Proxy;
            internal BarrierStubBackend Stub;
            internal SignalingLoader Loader;
            private object _entry;
            private Type _entryType;
            private ulong _token;

            internal bool StopPending
            {
                get { return (bool)GetEntryField("StopPending"); }
            }

            internal bool StopStarted
            {
                get { return (bool)GetEntryField("StopStarted"); }
            }

            internal static SessionFixture Create(ulong token, bool withCurrentAttempt)
            {
                SessionFixture fixture = new SessionFixture();
                fixture._token = token;
                fixture.Stub = new BarrierStubBackend(token, ModelKey);
                fixture.Proxy = new WorldServiceProxy(token, fixture.Stub);

                GenerationSession session = new GenerationSession(token, null, null, new ParsedRequest());
                session.WorldService = fixture.Proxy;
                session.AdmissionClosed = 1;
                session.CleanupCompleted = 1;
                session.State = GenerationSession.StateRetained;
                session.CurrentAttempt = withCurrentAttempt ? new UnloadAttempt() : null;
                fixture.Session = session;

                fixture.QueuePendingStop();
                fixture.Proxy.BeginClose();
                RegisterSession(session);
                return fixture;
            }

            // Lease-unload variant: explicit-release Cancel barrier (bounded, result
            // asserted by the test) plus a signaling loader. CleanupCompleted stays
            // 1 here so Inspect5 can reserve; the test flips it to 0 under Gate
            // after the reserve, arming TryCleanup as the beyond-drain signal.
            internal static SessionFixture CreateLeaseUnload(ulong token)
            {
                SessionFixture fixture = Create(token, false);
                fixture.Stub.ReleaseControlled = true;
                fixture.Loader = new SignalingLoader();
                return fixture;
            }

            private void QueuePendingStop()
            {
                AsyncSpawnSubmission submission = new AsyncSpawnSubmission();
                submission.Operation = AsyncSpawnOperation.Ped;
                submission.ModelKey = ModelKey;
                submission.TimeoutMilliseconds = 60000;
                AsyncSpawnObservation observation = new AsyncSpawnObservation(
                    new WorldRequestV1(RequestId, _token, RequestStateV1.Requested,
                        NativeCallStatus.Ok, ModelKey, 0, 0), false);
                WorldRequestTracker tracker = new WorldRequestTracker(
                    submission, observation, Stopwatch.GetTimestamp());

                _entryType = typeof(WorldServiceProxy).GetNestedType(
                    "RequestEntry", BindingFlags.NonPublic);
                Assert(_entryType != null, "reflection: WorldServiceProxy.RequestEntry nested type missing");
                _entry = Activator.CreateInstance(_entryType,
                    BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic,
                    null, new object[] { tracker }, null);
                Assert(_entry != null, "reflection: RequestEntry construction returned null");
                SetEntryField("StopPending", true);
                SetEntryField("StopState", RequestStateV1.Cancelled);
                SetEntryField("StopStatus", NativeCallStatus.Cancelled);

                FieldInfo requestsField = typeof(WorldServiceProxy).GetField(
                    "_requests", BindingFlags.NonPublic | BindingFlags.Instance);
                Assert(requestsField != null, "reflection: WorldServiceProxy._requests field missing");
                IDictionary requests = requestsField.GetValue(Proxy) as IDictionary;
                Assert(requests != null, "reflection: WorldServiceProxy._requests is not an IDictionary");
                requests[RequestId] = _entry;
            }

            private object GetEntryField(string name)
            {
                FieldInfo field = _entryType.GetField(name,
                    BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic);
                Assert(field != null, "reflection: RequestEntry." + name + " field missing");
                return field.GetValue(_entry);
            }

            private void SetEntryField(string name, object value)
            {
                FieldInfo field = _entryType.GetField(name,
                    BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic);
                Assert(field != null, "reflection: RequestEntry." + name + " field missing");
                field.SetValue(_entry, value);
            }

            private static readonly BindingFlags StaticNonPublic =
                BindingFlags.NonPublic | BindingFlags.Static;

            private static IDictionary SessionsDictionary()
            {
                FieldInfo field = typeof(BootstrapHost).GetField("Sessions", StaticNonPublic);
                Assert(field != null, "reflection: BootstrapHost.Sessions field missing");
                IDictionary sessions = field.GetValue(null) as IDictionary;
                Assert(sessions != null, "reflection: BootstrapHost.Sessions is not an IDictionary");
                return sessions;
            }

            private static object RegistryGateObject()
            {
                FieldInfo field = typeof(BootstrapHost).GetField("RegistryGate", StaticNonPublic);
                Assert(field != null, "reflection: BootstrapHost.RegistryGate field missing");
                object gate = field.GetValue(null);
                Assert(gate != null, "reflection: BootstrapHost.RegistryGate is null");
                return gate;
            }

            private static void RegisterSession(GenerationSession session)
            {
                lock (RegistryGateObject())
                {
                    IDictionary sessions = SessionsDictionary();
                    Assert(!sessions.Contains(session.Token),
                        "reflection: token already registered: " + session.Token);
                    sessions[session.Token] = session;
                }
            }

            public void Dispose()
            {
                try
                {
                    lock (RegistryGateObject()) { SessionsDictionary().Remove(_token); }
                }
                catch (Exception) { }
                if (Loader != null) Loader.Dispose();
                Stub.Dispose();
            }
        }

        // ---- Synchronous native-call proxy (HostApiV2 scalar path) ----

        private const ulong RvaTag = 0x5256410000000000UL;

        private static NativeCallV1 TaggedRequest(uint rva)
        {
            NativeCallV1 request = new NativeCallV1();
            request.Size = NativeCallV1.ByteSize;
            request.Version = NativeCallV1.RecordVersion;
            request.NativeId = RvaTag | (ulong)rva;
            request.ArgumentCount = 0;
            request.ReturnCount = 1;
            request.TimeoutMilliseconds = 5000;
            return request;
        }

        private static void SyncNativeCallProxyWhitelistAndScalarPath()
        {
            using (FakeNativeTail tail = new FakeNativeTail())
            {
                SyncNativeCallProxy proxy = new SyncNativeCallProxy(1, tail.Callbacks);
                uint[] routable = new uint[] { 0x03E85810U, 0x03E857D0U, 0x03E85700U };
                tail.ReturnSlot00 = 0xFFFFFFFFFFFFFFFBUL;
                for (int index = 0; index < routable.Length; index++)
                {
                    int before = tail.CallCount;
                    NativeCallV1 response = proxy.Call(TaggedRequest(routable[index]));
                    Assert(response.Status == (int)NativeCallStatus.Ok,
                        "scalar Ok status index=" + index + " actual=" + response.Status);
                    Assert(response.Returns.Slot00 == 0xFFFFFFFFFFFFFFFBUL,
                        "scalar raw return index=" + index);
                    Assert(response.NativeId == (RvaTag | (ulong)routable[index])
                        && response.ArgumentCount == 0 && response.ReturnCount == 1
                        && response.Reserved == 0
                        && (response.Flags & NativeCallV1.StartedFlag) != 0,
                        "scalar echo/started index=" + index);
                    Assert(tail.CallCount == before + 1, "scalar exactly once index=" + index);
                    Assert(tail.LastRequest.NativeId == (RvaTag | (ulong)routable[index]),
                        "scalar wire NativeId index=" + index);
                }
                Assert(tail.PollCount == 0 && tail.CancelCount == 0,
                    "scalar path polled/cancelled");

                int calls = tail.CallCount;
                for (ulong id = 1; id <= 9; id++)
                {
                    NativeCallV1 request = TaggedRequest(routable[0]);
                    request.NativeId = id;
                    Assert((NativeCallStatus)proxy.Call(request).Status == NativeCallStatus.NotFound,
                        "synthetic NativeId " + id + " must not be exposed");
                }
                ulong[] notWhitelisted = new ulong[]
                {
                    0x03E85810UL, RvaTag | 0x03E85740UL, 0x5256413103E85810UL, RvaTag | 0x03182920UL
                };
                for (int index = 0; index < notWhitelisted.Length; index++)
                {
                    NativeCallV1 request = TaggedRequest(routable[0]);
                    request.NativeId = notWhitelisted[index];
                    Assert((NativeCallStatus)proxy.Call(request).Status == NativeCallStatus.NotFound,
                        "non-whitelisted NativeId index=" + index);
                }
                NativeCallV1 bad = TaggedRequest(routable[0]); bad.ArgumentCount = 1;
                Assert((NativeCallStatus)proxy.Call(bad).Status == NativeCallStatus.BadSignature,
                    "scalar nonzero argument count");
                bad = TaggedRequest(routable[0]); bad.ReturnCount = 0;
                Assert((NativeCallStatus)proxy.Call(bad).Status == NativeCallStatus.BadSignature,
                    "scalar zero return count");
                bad = TaggedRequest(routable[0]); bad.ArgumentCount = 33;
                Assert((NativeCallStatus)proxy.Call(bad).Status == NativeCallStatus.Bounds,
                    "scalar argument bounds");
                bad = TaggedRequest(routable[0]); bad.Flags = 1;
                Assert((NativeCallStatus)proxy.Call(bad).Status == NativeCallStatus.InvalidArgument,
                    "scalar request Flags canary");
                bad = TaggedRequest(routable[0]); bad.Reserved = 1;
                Assert((NativeCallStatus)proxy.Call(bad).Status == NativeCallStatus.InvalidArgument,
                    "scalar request Reserved canary");
                bad = TaggedRequest(routable[0]); bad.TimeoutMilliseconds = 0;
                Assert((NativeCallStatus)proxy.Call(bad).Status == NativeCallStatus.InvalidArgument,
                    "scalar zero timeout");
                bad = TaggedRequest(routable[0]); bad.Version = 2;
                Assert((NativeCallStatus)proxy.Call(bad).Status == NativeCallStatus.BadVersion,
                    "scalar bad version");
                bad = TaggedRequest(routable[0]); bad.Size = 0;
                Assert((NativeCallStatus)proxy.Call(bad).Status == NativeCallStatus.InvalidArgument,
                    "scalar bad size");
                bad = TaggedRequest(routable[0]); bad.Arguments.Slot05 = 1;
                bad.Returns.Slot00 = 0xCAFEUL;
                NativeCallV1 rejected = proxy.Call(bad);
                Assert((NativeCallStatus)rejected.Status == NativeCallStatus.InvalidArgument
                    && rejected.Returns.Slot00 == 0xCAFEUL
                    && (rejected.Flags & NativeCallV1.StartedFlag) == 0,
                    "scalar argument canary rejected, returns preserved, not started");
                Assert(tail.CallCount == calls, "scalar rejections reached callback");
            }
        }

        private static void SyncNativeCallProxyRejectsAsyncAndFaultsClosed()
        {
            using (FakeNativeTail tail = new FakeNativeTail())
            {
                SyncNativeCallProxy proxy = new SyncNativeCallProxy(1, tail.Callbacks);
                tail.ReturnSlot00 = 42UL;

                tail.IssueReceipt = true;
                int before = tail.CallCount;
                NativeCallV1 response = proxy.Call(TaggedRequest(0x03E85810U));
                Assert((NativeCallStatus)response.Status == NativeCallStatus.Fault
                    && (response.Flags & NativeCallV1.StartedFlag) != 0,
                    "async receipt on scalar path must Fault+Started");
                Assert(tail.CallCount == before + 1 && tail.PollCount == 0 && tail.CancelCount == 0,
                    "async receipt exactly once, never polled/cancelled");
                tail.IssueReceipt = false;

                tail.TamperEcho = true;
                before = tail.CallCount;
                response = proxy.Call(TaggedRequest(0x03E85810U));
                Assert((NativeCallStatus)response.Status == NativeCallStatus.Fault
                    && (response.Flags & NativeCallV1.StartedFlag) != 0
                    && tail.CallCount == before + 1, "tampered echo Fault+Started once");
                tail.TamperEcho = false;

                tail.ReturnSlot00 = 0x00000000FFFFFFFBUL;
                before = tail.CallCount;
                response = proxy.Call(TaggedRequest(0x03E85810U));
                Assert((NativeCallStatus)response.Status == NativeCallStatus.Fault
                    && (response.Flags & NativeCallV1.StartedFlag) != 0
                    && tail.CallCount == before + 1,
                    "non-canonical sign-extended return Fault+Started once");
                tail.ReturnSlot00 = 42UL;

                tail.OmitStarted = true;
                response = proxy.Call(TaggedRequest(0x03E85810U));
                Assert((NativeCallStatus)response.Status == NativeCallStatus.Fault
                    && (response.Flags & NativeCallV1.StartedFlag) != 0,
                    "Ok without Started Fault+Started");
                tail.OmitStarted = false;

                tail.StatusToReturn = NativeCallStatus.NotReady;
                tail.OmitStarted = true;
                before = tail.CallCount;
                NativeCallV1 notReadyRequest = TaggedRequest(0x03E85700U);
                notReadyRequest.Returns.Slot00 = 77UL;
                response = proxy.Call(notReadyRequest);
                Assert((NativeCallStatus)response.Status == NativeCallStatus.NotReady
                    && (response.Flags & NativeCallV1.StartedFlag) == 0
                    && response.Returns.Slot00 == 77UL
                    && tail.CallCount == before + 1,
                    "NotReady propagated once, returns preserved, not started");
                tail.StatusToReturn = NativeCallStatus.Ok;

                tail.ThrowOnCall = true;
                before = tail.CallCount;
                response = proxy.Call(TaggedRequest(0x03E857D0U));
                Assert((NativeCallStatus)response.Status == NativeCallStatus.Fault
                    && (response.Flags & NativeCallV1.StartedFlag) != 0
                    && tail.CallCount == before + 1,
                    "callback exception Fault+Started, no retry");
                tail.ThrowOnCall = false;

                proxy.Close();
                before = tail.CallCount;
                response = proxy.Call(TaggedRequest(0x03E85810U));
                Assert((NativeCallStatus)response.Status == NativeCallStatus.BadState
                    && (response.Flags & NativeCallV1.StartedFlag) == 0
                    && tail.CallCount == before,
                    "closed proxy refuses before callback");
                proxy.Close();
            }
        }

        private static void SyncNativeCallProxyCloseRaceAndIdle()
        {
            using (FakeNativeTail tail = new FakeNativeTail())
            {
                try
                {
                    SyncNativeCallProxy proxy = new SyncNativeCallProxy(1, tail.Callbacks);
                    tail.ReturnSlot00 = 42UL;
                    tail.BlockEntered = new ManualResetEventSlim(false);
                    tail.BlockRelease = new ManualResetEventSlim(false);
                    NativeCallV1 threadResponse = new NativeCallV1();
                    Exception threadError = null;
                    Thread caller = new Thread(delegate()
                    {
                        try { threadResponse = proxy.Call(TaggedRequest(0x03E85810U)); }
                        catch (Exception ex) { threadError = ex; }
                    });
                    caller.IsBackground = true;
                    caller.Start();
                    Assert(tail.BlockEntered.Wait(5000), "close-race callback never entered");
                    Assert(!proxy.IsIdle, "close-race proxy must report not idle during callback");
                    proxy.Close();
                    Assert(!proxy.WaitIdle(100), "close-race WaitIdle must time out during callback");
                    tail.BlockRelease.Set();
                    Assert(caller.Join(5000), "close-race caller thread did not finish");
                    Assert(threadError == null, "close-race caller error: " + ErrorText(threadError));
                    Assert((NativeCallStatus)threadResponse.Status == NativeCallStatus.Ok,
                        "close-race in-flight call completes Ok");
                    Assert(proxy.IsIdle && proxy.WaitIdle(0), "close-race idle after callback");
                    int before = tail.CallCount;
                    NativeCallV1 refused = proxy.Call(TaggedRequest(0x03E85810U));
                    Assert((NativeCallStatus)refused.Status == NativeCallStatus.BadState
                        && tail.CallCount == before,
                        "close-race no callback admitted after Close");
                }
                finally { tail.DisposeEvents(); }
            }
        }

        // Failed-load discard must retain (not unload) while a scalar
        // callback admitted before Close is still in flight. Invokes the
        // real private TryDiscardFailedLoad via reflection with a null
        // domain (no domain to unload): pre-fix it returned true here.
        private static void FailedLoadRetainsWhileSyncProxyActive()
        {
            const ulong token = 0x5EED5009UL;
            using (FakeNativeTail tail = new FakeNativeTail())
            {
                try
                {
                    SyncNativeCallProxy proxy = new SyncNativeCallProxy(1, tail.Callbacks);
                    tail.ReturnSlot00 = 42UL;
                    tail.BlockEntered = new ManualResetEventSlim(false);
                    tail.BlockRelease = new ManualResetEventSlim(false);
                    Exception threadError = null;
                    Thread caller = new Thread(delegate()
                    {
                        try { proxy.Call(TaggedRequest(0x03E85810U)); }
                        catch (Exception ex) { threadError = ex; }
                    });
                    caller.IsBackground = true;
                    caller.Start();
                    Assert(tail.BlockEntered.Wait(5000), "failedload callback never entered");

                    ParsedRequest request = new ParsedRequest();
                    request.PluginPath = "failedload-fixture";
                    request.EntryType = "Fixture";
                    request.Mode = "test";
                    MethodInfo discard = typeof(BootstrapHost).GetMethod(
                        "TryDiscardFailedLoad", BindingFlags.NonPublic | BindingFlags.Static);
                    Assert(discard != null, "reflection: TryDiscardFailedLoad missing");
                    object[] args = new object[] { token, request, null, null, null, proxy, null, 0UL };
                    object discarded = discard.Invoke(null, args);
                    Assert(discarded is bool && !(bool)discarded,
                        "failedload with active scalar proxy must retain (discarded=false)");
                    Assert((ulong)args[7] == token, "failedload cleanup token");
                    Assert(proxy.IsClosed && !proxy.IsIdle, "failedload closed but still active");

                    FieldInfo sessionsField = typeof(BootstrapHost).GetField(
                        "Sessions", BindingFlags.NonPublic | BindingFlags.Static);
                    FieldInfo gateField = typeof(BootstrapHost).GetField(
                        "RegistryGate", BindingFlags.NonPublic | BindingFlags.Static);
                    IDictionary sessions = sessionsField.GetValue(null) as IDictionary;
                    object registryGate = gateField.GetValue(null);
                    Assert(sessions != null && registryGate != null, "reflection: session registry");
                    lock (registryGate)
                    {
                        Assert(sessions.Contains(token), "failedload retained session registered");
                    }

                    tail.BlockRelease.Set();
                    Assert(caller.Join(5000), "failedload caller thread did not finish");
                    Assert(threadError == null, "failedload caller error: " + ErrorText(threadError));
                    Assert(proxy.IsIdle, "failedload proxy idle after callback");
                    lock (registryGate) { sessions.Remove(token); }
                }
                finally { tail.DisposeEvents(); }
            }
        }

        private static void ChildNativeCallProxyAdmissionAndConfigure()
        {
            ChildLoader loader = new ChildLoader();
            string error;
            StubNativeCallService stub = new StubNativeCallService();
            Assert(loader.ConfigureNativeCall(stub, out error) == Status.Ok,
                "child ConfigureNativeCall first");
            Assert(loader.ConfigureNativeCall(stub, out error) == Status.Rejected,
                "child ConfigureNativeCall second rejected");

            ChildNativeCallProxy child = new ChildNativeCallProxy(loader, stub);
            NativeCallV1 response = child.Call(TaggedRequest(0x03E85810U));
            Assert((NativeCallStatus)response.Status == NativeCallStatus.Ok && stub.Calls == 1,
                "child proxy forwards to inner service");

            ChildNativeCallProxy noService = new ChildNativeCallProxy(loader, null);
            NativeCallV1 unsupported = noService.Call(TaggedRequest(0x03E85810U));
            Assert((NativeCallStatus)unsupported.Status == NativeCallStatus.Unsupported
                && (unsupported.Flags & NativeCallV1.StartedFlag) == 0,
                "child proxy null service Unsupported");

            ulong attempts;
            Assert(loader.TryCleanup(1000, out attempts, out error) == Status.Ok,
                "child cleanup closes admission: " + (error ?? ""));
            int calls = stub.Calls;
            NativeCallV1 refused = child.Call(TaggedRequest(0x03E85810U));
            Assert((NativeCallStatus)refused.Status == NativeCallStatus.BadState
                && stub.Calls == calls, "child proxy refused after cleanup admission closed");
        }

        private sealed class StubNativeCallService : MarshalByRefObject, INativeCallServiceV1
        {
            internal int Calls;

            public NativeCallV1 Call(NativeCallV1 request)
            {
                Calls++;
                NativeCallV1 response = request;
                response.Status = (int)NativeCallStatus.Ok;
                response.Flags = NativeCallV1.StartedFlag;
                response.Returns.Slot00 = 1234UL;
                return response;
            }

            public override object InitializeLifetimeService() { return null; }
        }

        private sealed class FakeNativeTail : IDisposable
        {
            private IntPtr _tail;
            private IntPtr _contextBlock;
            private CallNativeV1Delegate _callDelegate;
            private PollNativeV1Delegate _pollDelegate;
            private CancelNativeV1Delegate _cancelDelegate;

            internal readonly HostNativeCallbacks Callbacks;
            internal int CallCount;
            internal int PollCount;
            internal int CancelCount;
            internal NativeCallV1 LastRequest;
            internal NativeCallStatus StatusToReturn = NativeCallStatus.Ok;
            internal ulong ReturnSlot00;
            internal bool IssueReceipt;
            internal bool TamperEcho;
            internal bool OmitStarted;
            internal bool ThrowOnCall;
            internal ManualResetEventSlim BlockEntered;
            internal ManualResetEventSlim BlockRelease;

            internal FakeNativeTail()
            {
                _tail = Marshal.AllocHGlobal(168);
                _contextBlock = Marshal.AllocHGlobal(8);
                try
                {
                    for (int i = 0; i < 168; i++) Marshal.WriteByte(_tail, i, 0);
                    Marshal.WriteIntPtr(_contextBlock, 0, new IntPtr(12345));
                    _callDelegate = new CallNativeV1Delegate(OnCall);
                    _pollDelegate = new PollNativeV1Delegate(OnPoll);
                    _cancelDelegate = new CancelNativeV1Delegate(OnCancel);
                    Marshal.WriteInt32(_tail, 128, 1);
                    Marshal.WriteInt32(_tail, 132, 168);
                    Marshal.WriteIntPtr(_tail, 136, _contextBlock);
                    Marshal.WriteIntPtr(_tail, 144, Marshal.GetFunctionPointerForDelegate(_callDelegate));
                    Marshal.WriteIntPtr(_tail, 152, Marshal.GetFunctionPointerForDelegate(_pollDelegate));
                    Marshal.WriteIntPtr(_tail, 160, Marshal.GetFunctionPointerForDelegate(_cancelDelegate));
                    HostNativeCallbacks captured;
                    if (!HostNativeCallbacks.TryCapture(_tail, 168, out captured))
                        throw new InvalidOperationException("TryCapture rejected fake tail");
                    Callbacks = captured;
                }
                catch { Dispose(); throw; }
            }

            private int OnCall(IntPtr context, ref NativeCallV1 call, ref NativeRequestIdNative receipt)
            {
                CallCount++;
                LastRequest = call;
                if (BlockEntered != null)
                {
                    BlockEntered.Set();
                    BlockRelease.Wait(10000);
                }
                if (ThrowOnCall) throw new InvalidOperationException("synthetic native fault");
                if (TamperEcho) call.NativeId++;
                call.Status = (int)StatusToReturn;
                call.Flags = OmitStarted ? 0 : NativeCallV1.StartedFlag;
                if (StatusToReturn == NativeCallStatus.Ok) call.Returns.Slot00 = ReturnSlot00;
                if (IssueReceipt)
                {
                    receipt.OwnerGeneration = 7;
                    receipt.RequestId = 9;
                }
                return (int)StatusToReturn;
            }

            private int OnPoll(IntPtr context, ref NativeRequestIdNative receipt,
                ref NativeCompletionNative completion)
            {
                PollCount++;
                return (int)NativeCallStatus.NotReady;
            }

            private int OnCancel(IntPtr context, ref NativeRequestIdNative receipt,
                ref NativeCompletionNative completion)
            {
                CancelCount++;
                return (int)NativeCallStatus.NotReady;
            }

            public void Dispose()
            {
                if (_tail != IntPtr.Zero) { Marshal.FreeHGlobal(_tail); _tail = IntPtr.Zero; }
                if (_contextBlock != IntPtr.Zero) { Marshal.FreeHGlobal(_contextBlock); _contextBlock = IntPtr.Zero; }
            }

            internal void DisposeEvents()
            {
                if (BlockEntered != null) BlockEntered.Dispose();
                if (BlockRelease != null) BlockRelease.Dispose();
            }
        }

        // Test loader: TryCleanup entry (only reachable past the active drain) signals.
        private sealed class SignalingLoader : IChildLoaderV1, IDisposable
        {
            internal readonly ManualResetEventSlim CleanupEntered = new ManualResetEventSlim(false);
            internal int CleanupCalls;

            public int ConfigureWorld(IWorldServiceV1 worldService, out string error)
            {
                error = null; return Status.Ok;
            }

            public int ConfigureConsole(IConsoleServiceV1 consoleService, out string error)
            {
                error = null; return Status.Ok;
            }

            public int ConfigureNativeCall(INativeCallServiceV1 nativeCallService, out string error)
            {
                error = null; return Status.Ok;
            }

            public int ConfigureFacade(IFacadeNativeCallbackV1 facadeCallbacks, ulong ownerToken, out string error)
            {
                error = null; return Status.Ok;
            }

            public int Initialize(string pluginPath, string entryTypeName, string contractPath,
                string expectedContractIdentity, string mode, IntPtr nativeLogFunction,
                IntPtr nativeLogContext, out string error)
            {
                error = null; return Status.Ok;
            }

            public StepResultV1 Tick(TickV1 tick, out ulong tickAttempts, out string error)
            {
                tickAttempts = 0; error = null; return new StepResultV1();
            }

            public int TryCleanup(int drainTimeoutMs, out ulong cleanupAttempts, out string error)
            {
                Interlocked.Increment(ref CleanupCalls);
                CleanupEntered.Set();
                cleanupAttempts = 0; error = null; return Status.Ok;
            }

            public int ReleaseBlockedFixture(out string error)
            {
                error = null; return Status.Ok;
            }

            public void Dispose() { CleanupEntered.Dispose(); }
        }

        // Stub backend whose Cancel is the barrier hook: it announces entry, then waits
        // (bounded) for the probe thread to prove session.Gate is free during confirmation.
        private sealed class BarrierStubBackend : IAsyncSpawnBackend, IDisposable
        {
            private readonly ulong _ownerGeneration;
            private ulong _modelKey;
            internal readonly ManualResetEventSlim CancelEntered = new ManualResetEventSlim(false);
            internal readonly ManualResetEventSlim ProbeDone = new ManualResetEventSlim(false);
            internal int CancelCalls;
            internal volatile bool CancelSawProbe;
            internal bool ReleaseControlled;

            internal BarrierStubBackend(ulong ownerGeneration, ulong modelKey)
            {
                _ownerGeneration = ownerGeneration;
                _modelKey = modelKey;
            }

            public bool IsAvailable { get { return true; } }

            public AsyncSpawnObservation Submit(AsyncSpawnSubmission submission)
            {
                _modelKey = submission.ModelKey;
                return new AsyncSpawnObservation(new WorldRequestV1(RequestId, _ownerGeneration,
                    RequestStateV1.Requested, NativeCallStatus.Ok, submission.ModelKey, 0, 0), false);
            }

            public ModelReadinessV1 GetModelReadiness(ulong modelKey)
            {
                return new ModelReadinessV1(modelKey, false, NativeCallStatus.Unsupported);
            }

            public AsyncSpawnObservation Poll(ulong requestId)
            {
                return new AsyncSpawnObservation(
                    WorldServiceProxy.Failure(0, NativeCallStatus.StaleRequest), true);
            }

            public AsyncSpawnObservation Cancel(ulong requestId)
            {
                Interlocked.Increment(ref CancelCalls);
                CancelEntered.Set();
                CancelSawProbe = ReleaseControlled ? ProbeDone.Wait(15000) : ProbeDone.Wait(4000);
                return new AsyncSpawnObservation(new WorldRequestV1(requestId, _ownerGeneration,
                    RequestStateV1.Cancelled, NativeCallStatus.Cancelled, _modelKey, 0, 0, true), true);
            }

            public NativeCallStatus ReleaseModel(ulong modelKey)
            {
                return NativeCallStatus.Unsupported;
            }

            public NativeCallStatus PlaceEntity(ulong entityGeneration, ulong entityIssuance,
                WorldPositionV1 position, float headingDegrees)
            {
                return NativeCallStatus.Unsupported;
            }

            public NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance,
                uint timeoutMilliseconds)
            {
                return NativeCallStatus.Unsupported;
            }

            public NativeCallStatus Close()
            {
                return NativeCallStatus.Ok;
            }

            public void Dispose()
            {
                CancelEntered.Dispose();
                ProbeDone.Dispose();
            }
        }
    }
}
