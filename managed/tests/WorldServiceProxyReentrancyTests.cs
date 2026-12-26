// Compilation: this file + WorldServiceProxy.cs, WorldRequestTracker.cs, AsyncSpawnBackend.cs,
// ManagedNativeAsyncSpawnBackend.cs, HostNativeCallbacks.cs, NativeCallValidation.cs, Contract DLL (x64 exe, C#5).
// Asserted post-fix semantics: _gate never held across backend calls; busy Poll/Cancel return retained snapshot; queued stops drain after the outer op (Cancelled, unless outer already committed Ready). Service-reentry fixtures only; no public WorldRequest facade tests yet.
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    public sealed class WorldServiceProxyReentrancyTests
    {
        private const ulong OwnerGeneration = 424243UL;
        private const ulong ModelKey = 0x1111111111111111UL;
        private const ulong LateModelKey = 0x2222222222222222UL;
        private const int WaitMs = 5000;
        private static int _assertions;

        public static int Main()
        {
            List<KeyValuePair<string, Action>> tests = new List<KeyValuePair<string, Action>>();
            tests.Add(T("PollReentryDuringCreatorCall", PollReentryDuringCreatorCall));
            tests.Add(T("PollAndCancelReentryDuringPlacement", PollAndCancelReentryDuringPlacement));
            tests.Add(T("CrossThreadCancelDuringCreatorCall", CrossThreadCancelDuringCreatorCall));
            tests.Add(T("TimeoutAfterReceiptInvokesNativeCancel", TimeoutAfterReceiptInvokesNativeCancel));
            tests.Add(T("InspectOwnerConfirmationRunsOutsideSessionGate", InspectOwnerConfirmationRunsOutsideSessionGate));
            tests.Add(T("TryCloseFromThreadDuringCreatorCall", TryCloseFromThreadDuringCreatorCall));
            tests.Add(T("CrossThreadProbesDuringCloseCallback", CrossThreadProbesDuringCloseCallback));
            tests.Add(T("AdmissionDuringActiveCreator", AdmissionDuringActiveCreator));
            tests.Add(T("AdvanceReentryDuringCreatorCall", AdvanceReentryDuringCreatorCall));
            tests.Add(T("DeletedEntityIssuanceCannotBeReissued", DeletedEntityIssuanceCannotBeReissued));
            tests.Add(T("InvalidAndDuplicateBackendObservationsSurface", InvalidAndDuplicateBackendObservationsSurface));
            tests.Add(T("QueuedCancelSurvivesInvalidOrThrowingPoll", QueuedCancelSurvivesInvalidOrThrowingPoll));
            tests.Add(T("ResidentOptionalEntityOperationsUnsupported", ResidentOptionalEntityOperationsUnsupported));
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
            Console.WriteLine("TESTS=" + tests.Count + " PASSED=" + (tests.Count - failures)
                + " FAILURES=" + failures + " ASSERTIONS=" + _assertions);
            Console.WriteLine(failures == 0 ? "ALL PASS" : "FAILURES=" + failures);
            return failures == 0 ? 0 : 1;
        }

        private static KeyValuePair<string, Action> T(string name, Action test)
        {
            return new KeyValuePair<string, Action>(name, test);
        }

        // (1) Same-thread Poll reentry during creator Call (after RequestModel + HasModelLoaded stages).
        private static void PollReentryDuringCreatorCall()
        {
            NativeTestContext ctx = new NativeTestContext();
            try
            {
                ulong requestId = 0;
                int hookCalls = 0;
                bool innerDone = false;
                WorldRequestV1 innerPoll = new WorldRequestV1();
                ctx.CreatorHook = delegate
                {
                    if (Interlocked.Increment(ref hookCalls) != 1) return;
                    try { innerPoll = ctx.Proxy.Poll(OwnerGeneration, requestId); innerDone = true; }
                    catch (Exception) { innerDone = false; }
                };
                WorldRequestV1 submit = SubmitPed(ctx, ModelKey);
                requestId = submit.RequestId;
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, requestId), RequestStateV1.Pending, NativeCallStatus.Ok, "poll1 acquire");
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, requestId), RequestStateV1.Pending, NativeCallStatus.Ok, "poll2 readiness");
                WorldRequestV1 outer = ctx.Proxy.Poll(OwnerGeneration, requestId);
                Assert(innerDone, "creator reentry Poll did not run");
                Assert(innerPoll.RequestId == requestId, "inner Poll wrong request: " + Describe(innerPoll));
                AssertSnapshot(innerPoll, RequestStateV1.Pending, NativeCallStatus.Ok, "inner Poll during creator");
                AssertSnapshot(outer, RequestStateV1.Pending, NativeCallStatus.Ok, "outer after creator reentry");
                Assert(ctx.CallCount(NativeId.CreatePedFromModelAsync) == 1, "creator count=" + ctx.CallCount(NativeId.CreatePedFromModelAsync));
                WorldRequestV1 ready = PollUntilTerminal(ctx, requestId, "test1 ready");
                AssertReady(ready, "test1 ready");
                WorldRequestV1 second = SubmitPed(ctx, ModelKey);
                Assert(second.RequestId != requestId, "second submission reused request id");
                WorldRequestV1 secondReady = PollUntilTerminal(ctx, second.RequestId, "test1 second ready");
                AssertReady(secondReady, "test1 second ready");
                Assert(secondReady.EntityIssuance != ready.EntityIssuance, "second ready reused entity");
                Assert(ctx.HookError == null, "hook error: " + ErrorText(ctx.HookError));
                Assert(!ctx.NestedCallbackSeen && ctx.MaxCallbackDepth == 1, "native callbacks nested");
            }
            finally { ctx.Dispose(); }
        }

        // (2) Same-thread Poll reentry + busy cross-thread Cancel during SetEntityPosition placement.
        // Cancel returns retained Pending promptly; Ready wins the queued cancel; no backend Cancel before close.
        private static void PollAndCancelReentryDuringPlacement()
        {
            NativeTestContext ctx = new NativeTestContext();
            try
            {
                ulong requestId = 0;
                int hookCalls = 0;
                bool innerDone = false;
                bool cancelWaitOk = false;
                WorldRequestV1 innerPoll = new WorldRequestV1();
                WorldRequestV1 cancelSnap = new WorldRequestV1();
                NativeTestContext.Worker worker = null;
                ctx.PlacementHook = delegate
                {
                    if (Interlocked.Increment(ref hookCalls) != 1) return;
                    try { innerPoll = ctx.Proxy.Poll(OwnerGeneration, requestId); innerDone = true; }
                    catch (Exception) { innerDone = false; }
                    worker = ctx.StartWorker("placement-cancel", delegate { cancelSnap = ctx.Proxy.Cancel(OwnerGeneration, requestId); });
                    cancelWaitOk = worker.Join(WaitMs);
                };
                WorldRequestV1 submit = SubmitPed(ctx, ModelKey);
                requestId = submit.RequestId;
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, requestId), RequestStateV1.Pending, NativeCallStatus.Ok, "poll1");
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, requestId), RequestStateV1.Pending, NativeCallStatus.Ok, "poll2");
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, requestId), RequestStateV1.Pending, NativeCallStatus.Ok, "poll3 creator");
                WorldRequestV1 outer = ctx.Proxy.Poll(OwnerGeneration, requestId);
                Assert(cancelWaitOk, "busy Cancel during placement did not return promptly");
                Assert(worker != null && worker.Join(WaitMs), "placement cancel worker did not finish");
                Assert(worker.Error == null, "placement cancel worker error: " + ErrorText(worker.Error));
                Assert(innerDone, "placement reentry Poll did not run");
                AssertSnapshot(innerPoll, RequestStateV1.Pending, NativeCallStatus.Ok, "inner Poll during placement");
                AssertSnapshot(cancelSnap, RequestStateV1.Pending, NativeCallStatus.Ok, "busy Cancel during placement");
                Assert(cancelSnap.RequestId == requestId, "busy Cancel wrong request: " + Describe(cancelSnap));
                AssertReady(outer, "outer after placement (Ready must win queued cancel)");
                Assert(ctx.CallCount(NativeId.SetEntityPosition) == 1, "placement count=" + ctx.CallCount(NativeId.SetEntityPosition));
                Assert(ctx.CancelCallbackCalls == 0, "backend Cancel entered before close despite Ready winning, calls=" + ctx.CancelCallbackCalls);
                WorldRequestV1 cached = ctx.Proxy.Poll(OwnerGeneration, requestId);
                AssertReady(cached, "cached Poll after Ready");
                Assert(cached.EntityIssuance == outer.EntityIssuance, "cached Ready entity changed");
                Assert(ctx.CallCount(NativeId.SetEntityPosition) == 1, "placement repeated after Ready");
                Assert(ctx.CancelCallbackCalls == 0, "backend Cancel entered after Ready commit");
                Assert(ctx.HookError == null, "hook error: " + ErrorText(ctx.HookError));
                Assert(!ctx.NestedCallbackSeen && ctx.MaxCallbackDepth == 1, "native callbacks nested during placement");
            }
            finally { ctx.Dispose(); }
        }

        // (3) Creator callback waits bounded for cross-thread Cancel; deferred stop drains after receipt registration.
        // Fresh context, exactly one native receipt (5001): exact global + per-receipt cancel counts are asserted.
        private static void CrossThreadCancelDuringCreatorCall()
        {
            NativeTestContext ctx = new NativeTestContext();
            try
            {
                ctx.NextReceiptPendingUntilCancel = true;
                ulong requestId = 0;
                int hookCalls = 0;
                bool waitOk = false;
                WorldRequestV1 cancelSnap = new WorldRequestV1();
                NativeTestContext.Worker worker = null;
                ctx.CreatorHook = delegate
                {
                    if (Interlocked.Increment(ref hookCalls) != 1) return;
                    worker = ctx.StartWorker("cancel", delegate { cancelSnap = ctx.Proxy.Cancel(OwnerGeneration, requestId); });
                    waitOk = worker.Join(WaitMs);
                };
                WorldRequestV1 submit = SubmitPed(ctx, ModelKey);
                requestId = submit.RequestId;
                WorldRequestV1 poll1 = ctx.Proxy.Poll(OwnerGeneration, requestId);
                WorldRequestV1 poll2 = ctx.Proxy.Poll(OwnerGeneration, requestId);
                AssertSnapshot(poll1, RequestStateV1.Pending, NativeCallStatus.Ok, "poll1");
                AssertSnapshot(poll2, RequestStateV1.Pending, NativeCallStatus.Ok, "poll2");
                WorldRequestV1 final = ctx.Proxy.Poll(OwnerGeneration, requestId);
                int extra = 0;
                while (!WorldRequestTracker.Terminal(final.State) && extra < 5)
                {
                    final = ctx.Proxy.Poll(OwnerGeneration, requestId);
                    extra++;
                }
                Assert(waitOk, "cross-thread Cancel did not return promptly during creator (blocked/nested suspected)");
                Assert(worker != null && worker.Join(WaitMs), "cancel worker did not finish");
                Assert(worker.Error == null, "cancel worker error: " + ErrorText(worker.Error));
                Assert(cancelSnap.RequestId == requestId, "cancel result wrong request: " + Describe(cancelSnap));
                AssertSnapshot(cancelSnap, RequestStateV1.Pending, NativeCallStatus.Ok, "cancel during creator");
                AssertSnapshot(final, RequestStateV1.Cancelled, NativeCallStatus.Cancelled, "final after deferred drain");
                Assert(ctx.CancelCallbackCalls == 1, "native Cancel callbacks=" + ctx.CancelCallbackCalls + " expected exactly 1");
                Assert(ctx.ReceiptCancelCalls(NativeTestContext.FirstReceiptId) == 1, "receipt5001 cancel calls=" + ctx.ReceiptCancelCalls(NativeTestContext.FirstReceiptId));
                Assert(ctx.LastCancelWasCancelledFor(NativeTestContext.FirstReceiptId), "native Cancel completion for receipt5001 was not Cancelled");
                if (ctx.PollCallbackCalls > 0)
                {
                    Assert(ctx.LastPollWasPendingFor(NativeTestContext.FirstReceiptId), "native Poll completion for receipt5001 was not Pending");
                }
                AssertFlagsMonotonic(submit, poll1, poll2, cancelSnap, final);
                Assert(!ctx.NestedCallbackSeen && ctx.MaxCallbackDepth == 1, "native callbacks nested");
                Assert(ctx.HookError == null, "hook error: " + ErrorText(ctx.HookError));
            }
            finally { ctx.Dispose(); }
        }

        // Deadline stop must enter the native Cancel delegate after a creator receipt exists.
        private static void TimeoutAfterReceiptInvokesNativeCancel()
        {
            NativeTestContext ctx = new NativeTestContext();
            try
            {
                WorldRequestV1 submit = ctx.Proxy.SpawnPed(ModelKey,
                    new WorldPositionV1(1.5f, 2.5f, 3.5f), 90f, 1000);
                Assert(submit.State == RequestStateV1.Requested && submit.RequestId != 0,
                    "timeout request not accepted: " + Describe(submit));
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, submit.RequestId), RequestStateV1.Pending, NativeCallStatus.Ok, "timeout poll1");
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, submit.RequestId), RequestStateV1.Pending, NativeCallStatus.Ok, "timeout poll2");
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, submit.RequestId), RequestStateV1.Pending, NativeCallStatus.Ok, "timeout receipt issued");
                Assert(ctx.ReceiptCancelCalls(NativeTestContext.FirstReceiptId) == 0, "receipt cancelled before deadline");
                Thread.Sleep(1100);
                WorldRequestV1 timedOut = ctx.Proxy.Poll(OwnerGeneration, submit.RequestId);
                AssertSnapshot(timedOut, RequestStateV1.TimedOut, NativeCallStatus.TimedOut, "managed timeout");
                Assert((timedOut.Flags & WorldRequestV1.MayHaveStartedFlag) != 0, "timeout lost MayHaveStarted");
                Assert(ctx.CancelCallbackCalls == 1, "timeout native Cancel callbacks=" + ctx.CancelCallbackCalls + " expected 1");
                Assert(ctx.ReceiptCancelCalls(NativeTestContext.FirstReceiptId) == 1, "timeout receipt Cancel count=" + ctx.ReceiptCancelCalls(NativeTestContext.FirstReceiptId));
                Assert(ctx.LastCancelWasCancelledFor(NativeTestContext.FirstReceiptId), "timeout native Cancel did not return Cancelled");
                WorldRequestV1 repeated = ctx.Proxy.Poll(OwnerGeneration, submit.RequestId);
                AssertSnapshot(repeated, RequestStateV1.TimedOut, NativeCallStatus.TimedOut, "cached timeout");
                Assert(ctx.CancelCallbackCalls == 1, "cached timeout repeated native Cancel");
                Assert(ctx.Proxy.TryClose() == NativeCallStatus.NotReady, "timeout close should retain unacknowledged owner");
                Assert(ctx.Proxy.ConfirmHostOwnerClosed() == NativeCallStatus.Ok, "timeout cleanup acknowledgement failed");
                Assert(ctx.Proxy.TryClose() == NativeCallStatus.Ok, "timeout close after acknowledgement failed");
            }
            finally { ctx.Dispose(); }
        }

        // Mirrors the actual Inspect-5 lease seam: confirmation may wait for a
        // worker needing the session gate, while the active lease keeps unload
        // from releasing the generation until confirmation returns.
        private static void InspectOwnerConfirmationRunsOutsideSessionGate()
        {
            object sessionGate = new object();
            int activeCount = 0;
            int activeObservedByUnload = 0;
            bool gateAcquiredDuringCallback = false;
            Thread unloadProbe = null;
            int callbackResult;
            bool ran = SessionCallbackLease.TryRun<int>(
                delegate
                {
                    lock (sessionGate) { activeCount++; return true; }
                },
                delegate
                {
                    unloadProbe = new Thread(delegate()
                    {
                        lock (sessionGate)
                        {
                            activeObservedByUnload = activeCount;
                            gateAcquiredDuringCallback = true;
                        }
                    });
                    unloadProbe.IsBackground = true;
                    unloadProbe.Name = "inspect5-session-gate-probe";
                    unloadProbe.Start();
                    Assert(unloadProbe.Join(WaitMs), "unload/session-gate worker blocked behind Inspect callback");
                    return 17;
                },
                delegate
                {
                    lock (sessionGate) { activeCount--; Monitor.PulseAll(sessionGate); }
                }, out callbackResult);
            Assert(ran && callbackResult == 17, "confirmation callback did not run/return its result");
            Assert(gateAcquiredDuringCallback && activeObservedByUnload == 1,
                "session gate was not available while active lease protected unload");
            Assert(activeCount == 0, "Inspect lease was not released: active=" + activeCount);
            Assert(unloadProbe != null && unloadProbe.Join(WaitMs), "session-gate worker did not terminate");
        }

        // (4a) Cross-thread TryClose + late submission during creator; CompleteBackendOperation drains the queued stop before the outer Poll returns.
        // HIGH-2 attribution: the drain must enter the native Cancel delegate exactly once for receipt 5001 (not merely surface a public Cancelled snapshot).
        private static void TryCloseFromThreadDuringCreatorCall()
        {
            NativeTestContext ctx = new NativeTestContext();
            try
            {
                ulong requestId = 0;
                int hookCalls = 0;
                bool waitOk = false;
                NativeCallStatus tryCloseResult = NativeCallStatus.Ok;
                WorldRequestV1 lateSnap = new WorldRequestV1();
                NativeTestContext.Worker worker = null;
                ctx.CreatorHook = delegate
                {
                    if (Interlocked.Increment(ref hookCalls) != 1) return;
                    worker = ctx.StartWorker("tryclose", delegate
                    {
                        tryCloseResult = ctx.Proxy.TryClose();
                        lateSnap = ctx.Proxy.SpawnPed(LateModelKey, new WorldPositionV1(1.5f, 2.5f, 3.5f), 90f, 60000);
                    });
                    waitOk = worker.Join(WaitMs);
                };
                WorldRequestV1 submit = SubmitPed(ctx, ModelKey);
                requestId = submit.RequestId;
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, requestId), RequestStateV1.Pending, NativeCallStatus.Ok, "poll1");
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, requestId), RequestStateV1.Pending, NativeCallStatus.Ok, "poll2");
                WorldRequestV1 outer = ctx.Proxy.Poll(OwnerGeneration, requestId);
                Assert(waitOk, "cross-thread TryClose/late Submit did not return promptly during creator");
                Assert(worker != null && worker.Join(WaitMs), "tryclose worker did not finish");
                Assert(worker.Error == null, "tryclose worker error: " + ErrorText(worker.Error));
                Assert(tryCloseResult == NativeCallStatus.NotReady, "busy TryClose expected NotReady got " + tryCloseResult);
                Assert(lateSnap.State == RequestStateV1.Failed && lateSnap.Status == NativeCallStatus.BadState
                    && lateSnap.RequestId == 0 && lateSnap.ModelKey == LateModelKey,
                    "late submission while closing expected Failed/BadState: " + Describe(lateSnap));
                Assert(ctx.CallCount(NativeId.CreatePedFromModelAsync) == 1, "late submission entered backend");
                AssertSnapshot(outer, RequestStateV1.Cancelled, NativeCallStatus.Cancelled, "outer after queued stop drain");
                AssertSnapshot(PollUntilTerminal(ctx, requestId, "test4a final"), RequestStateV1.Cancelled, NativeCallStatus.Cancelled, "test4a final");
                Assert(ctx.CancelCallbackCalls == 1, "deferred TryClose drain native Cancel callbacks=" + ctx.CancelCallbackCalls + " expected exactly 1");
                Assert(ctx.ReceiptCancelCalls(NativeTestContext.FirstReceiptId) == 1, "deferred TryClose receipt5001 Cancel calls=" + ctx.ReceiptCancelCalls(NativeTestContext.FirstReceiptId));
                Assert(ctx.LastCancelWasCancelledFor(NativeTestContext.FirstReceiptId), "deferred TryClose native Cancel completion for receipt5001 was not Cancelled");
                // Exactly-once is at this drain point; Close MaintainTerminal may replay Cancel(_closing).
                AssertEventualCloseOk(ctx);
                WorldRequestV1 afterClose = ctx.Proxy.SpawnPed(ModelKey, new WorldPositionV1(1.5f, 2.5f, 3.5f), 90f, 60000);
                Assert(afterClose.State == RequestStateV1.Failed && afterClose.Status == NativeCallStatus.BadState,
                    "submission after close not BadState: " + Describe(afterClose));
                Assert(!ctx.NestedCallbackSeen && ctx.MaxCallbackDepth == 1, "native callbacks nested");
                Assert(ctx.HookError == null, "hook error: " + ErrorText(ctx.HookError));
            }
            finally { ctx.Dispose(); }
        }

        // (4b) Backend Close sets _closing then MaintainTerminal -> ReadCompletion(cancel:true), so CancelHook is the close-cleanup callback.
        private static void CrossThreadProbesDuringCloseCallback()
        {
            NativeTestContext ctx = new NativeTestContext();
            try
            {
                WorldRequestV1 submit = SubmitPed(ctx, ModelKey);
                ulong requestId = submit.RequestId;
                WorldRequestV1 ready = PollUntilTerminal(ctx, requestId, "test4b ready");
                AssertReady(ready, "test4b ready");
                int hookCalls = 0;
                bool hookRan = false;
                bool waitOk = false;
                WorldRequestV1 pollSnap = new WorldRequestV1();
                WorldRequestV1 cancelSnap = new WorldRequestV1();
                WorldRequestV1 lateSnap = new WorldRequestV1();
                NativeCallStatus tryCloseResult = NativeCallStatus.Ok;
                NativeCallStatus confirmResult = NativeCallStatus.Ok;
                NativeTestContext.Worker worker = null;
                ctx.CancelHook = delegate
                {
                    if (Interlocked.Increment(ref hookCalls) != 1) return;
                    hookRan = true;
                    worker = ctx.StartWorker("close-probes", delegate
                    {
                        pollSnap = ctx.Proxy.Poll(OwnerGeneration, requestId);
                        cancelSnap = ctx.Proxy.Cancel(OwnerGeneration, requestId);
                        tryCloseResult = ctx.Proxy.TryClose();
                        confirmResult = ctx.Proxy.ConfirmHostOwnerClosed();
                        lateSnap = ctx.Proxy.SpawnPed(LateModelKey, new WorldPositionV1(1.5f, 2.5f, 3.5f), 90f, 60000);
                    });
                    waitOk = worker.Join(WaitMs);
                };
                NativeCallStatus closeStatus = ctx.Proxy.TryClose();
                Assert(hookRan, "close cleanup Cancel callback never ran");
                Assert(ctx.CancelCallbackCalls >= 1, "close cleanup Cancel callback count=" + ctx.CancelCallbackCalls);
                Assert(waitOk, "close probes did not finish promptly during close callback");
                Assert(worker != null && worker.Join(WaitMs), "probe worker did not finish");
                Assert(worker.Error == null, "probe worker error: " + ErrorText(worker.Error));
                AssertSnapshot(pollSnap, RequestStateV1.Ready, NativeCallStatus.Ok, "Poll during close callback");
                Assert(pollSnap.EntityIssuance == ready.EntityIssuance, "Poll during close changed entity");
                AssertSnapshot(cancelSnap, RequestStateV1.Ready, NativeCallStatus.Ok, "Cancel during close callback");
                Assert(tryCloseResult == NativeCallStatus.NotReady, "busy TryClose expected NotReady got " + tryCloseResult);
                Assert(confirmResult == NativeCallStatus.NotReady, "busy Confirm expected NotReady got " + confirmResult);
                Assert(lateSnap.State == RequestStateV1.Failed && lateSnap.Status == NativeCallStatus.BadState && lateSnap.RequestId == 0,
                    "late submission during close not BadState: " + Describe(lateSnap));
                Assert(closeStatus == NativeCallStatus.NotReady, "first TryClose expected NotReady got " + closeStatus);
                Assert(ctx.CallCount(NativeId.DeleteEntity) == 1, "close cleanup DeleteEntity count=" + ctx.CallCount(NativeId.DeleteEntity));
                AssertEventualCloseOk(ctx);
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, requestId), RequestStateV1.Ready, NativeCallStatus.Ok, "Poll after host-close ack");
                Assert(!ctx.NestedCallbackSeen && ctx.MaxCallbackDepth == 1, "native callbacks nested during close");
                Assert(ctx.HookError == null, "hook error: " + ErrorText(ctx.HookError));
            }
            finally { ctx.Dispose(); }
        }

        // Supplemental: busy readiness/Delete/Submit are NotReady with no backend entry; quiescent forms succeed.
        private static void AdmissionDuringActiveCreator()
        {
            NativeTestContext ctx = new NativeTestContext();
            try
            {
                ulong requestId = 0;
                int hookCalls = 0;
                bool waitOk = false;
                int hasBefore = 0;
                int hasAfter = 0;
                int deleteBefore = 0;
                ModelReadinessV1 readiness = new ModelReadinessV1();
                NativeCallStatus deleteStatus = NativeCallStatus.Ok;
                WorldRequestV1 lateSnap = new WorldRequestV1();
                NativeTestContext.Worker worker = null;
                ctx.CreatorHook = delegate
                {
                    if (Interlocked.Increment(ref hookCalls) != 1) return;
                    hasBefore = ctx.CallCount(NativeId.HasModelLoaded);
                    deleteBefore = ctx.CallCount(NativeId.DeleteEntity);
                    worker = ctx.StartWorker("admission", delegate
                    {
                        readiness = ctx.Proxy.GetModelReadiness(ModelKey);
                        deleteStatus = ctx.Proxy.DeleteEntity(OwnerGeneration, 777001UL, 5000);
                        lateSnap = ctx.Proxy.SpawnPed(LateModelKey, new WorldPositionV1(1.5f, 2.5f, 3.5f), 90f, 60000);
                    });
                    waitOk = worker.Join(WaitMs);
                    hasAfter = ctx.CallCount(NativeId.HasModelLoaded);
                };
                WorldRequestV1 submit = SubmitPed(ctx, ModelKey);
                requestId = submit.RequestId;
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, requestId), RequestStateV1.Pending, NativeCallStatus.Ok, "poll1");
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, requestId), RequestStateV1.Pending, NativeCallStatus.Ok, "poll2");
                WorldRequestV1 outer = ctx.Proxy.Poll(OwnerGeneration, requestId);
                Assert(waitOk, "admission probes did not finish promptly during creator");
                Assert(worker != null && worker.Join(WaitMs), "admission worker did not finish");
                Assert(worker.Error == null, "admission worker error: " + ErrorText(worker.Error));
                Assert(readiness.Ready == 0 && readiness.Status == NativeCallStatus.NotReady && readiness.ModelKey == ModelKey,
                    "busy readiness expected NotReady: status=" + readiness.Status + " ready=" + readiness.Ready);
                Assert(deleteStatus == NativeCallStatus.NotReady, "busy DeleteEntity expected NotReady got " + deleteStatus);
                Assert(lateSnap.State == RequestStateV1.Failed && lateSnap.Status == NativeCallStatus.NotReady
                    && lateSnap.RequestId == 0 && lateSnap.ModelKey == LateModelKey,
                    "busy Submit expected Failed/NotReady: " + Describe(lateSnap));
                Assert(hasAfter == hasBefore, "busy readiness entered backend");
                Assert(ctx.CallCount(NativeId.DeleteEntity) == deleteBefore, "busy DeleteEntity entered backend");
                Assert(ctx.CallCount(NativeId.CreatePedFromModelAsync) == 1, "busy Submit entered backend");
                AssertSnapshot(outer, RequestStateV1.Pending, NativeCallStatus.Ok, "outer after admission probes");
                WorldRequestV1 ready = PollUntilTerminal(ctx, requestId, "admission ready");
                AssertReady(ready, "admission ready");
                ModelReadinessV1 now = ctx.Proxy.GetModelReadiness(ModelKey);
                Assert(now.Status == NativeCallStatus.Ok && now.Ready == 1, "quiescent readiness expected Ok/1: " + now.Status + "/" + now.Ready);
                int deleteCalls = ctx.CallCount(NativeId.DeleteEntity);
                Assert(ctx.Proxy.DeleteEntity(OwnerGeneration, ready.EntityIssuance, 5000) == NativeCallStatus.Ok, "quiescent DeleteEntity not Ok");
                Assert(ctx.CallCount(NativeId.DeleteEntity) == deleteCalls + 1, "quiescent DeleteEntity did not reach host exactly once");
                Assert(ctx.Proxy.DeleteEntity(OwnerGeneration, ready.EntityIssuance, 5000) == NativeCallStatus.StaleRequest, "replayed DeleteEntity not StaleRequest");
                Assert(!ctx.NestedCallbackSeen, "native callbacks nested");
                Assert(ctx.HookError == null, "hook error: " + ErrorText(ctx.HookError));
            }
            finally { ctx.Dispose(); }
        }

        // Supplemental: Advance() reentry during creator must not enter backend or nest a callback.
        private static void AdvanceReentryDuringCreatorCall()
        {
            NativeTestContext ctx = new NativeTestContext();
            try
            {
                ulong requestId = 0;
                int hookCalls = 0;
                bool ran = false;
                bool enteredNative = true;
                ctx.CreatorHook = delegate
                {
                    if (Interlocked.Increment(ref hookCalls) != 1) return;
                    int before = ctx.TotalNativeCalls();
                    ctx.Proxy.Advance();
                    enteredNative = ctx.TotalNativeCalls() != before || ctx.NestedCallbackSeen;
                    ran = true;
                };
                WorldRequestV1 submit = SubmitPed(ctx, ModelKey);
                requestId = submit.RequestId;
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, requestId), RequestStateV1.Pending, NativeCallStatus.Ok, "poll1");
                AssertSnapshot(ctx.Proxy.Poll(OwnerGeneration, requestId), RequestStateV1.Pending, NativeCallStatus.Ok, "poll2");
                WorldRequestV1 outer = ctx.Proxy.Poll(OwnerGeneration, requestId);
                Assert(ran, "Advance reentry did not run");
                Assert(!enteredNative, "Advance during creator entered backend/nested a callback");
                AssertSnapshot(outer, RequestStateV1.Pending, NativeCallStatus.Ok, "outer after Advance reentry");
                AssertReady(PollUntilTerminal(ctx, requestId, "advance ready"), "advance ready");
                Assert(ctx.HookError == null, "hook error: " + ErrorText(ctx.HookError));
            }
            finally { ctx.Dispose(); }
        }

        // Core regression: a deleted entity issuance is tombstoned by the real backend and cannot be reissued
        // to a second receipt. The duplicate completion fails before placement; the identity is never live again.
        private static void DeletedEntityIssuanceCannotBeReissued()
        {
            NativeTestContext ctx = new NativeTestContext();
            try
            {
                WorldRequestV1 firstSubmit = SubmitPed(ctx, ModelKey);
                WorldRequestV1 firstReady = PollUntilTerminal(ctx, firstSubmit.RequestId, "first ready");
                AssertReady(firstReady, "first ready");
                ulong entity = firstReady.EntityIssuance;
                Assert(ctx.CallCount(NativeId.SetEntityPosition) == 1, "first placement count=" + ctx.CallCount(NativeId.SetEntityPosition));
                Assert(ctx.Proxy.DeleteEntity(OwnerGeneration, entity, 5000) == NativeCallStatus.Ok, "delete of first entity not Ok");
                Assert(ctx.CallCount(NativeId.DeleteEntity) == 1, "first delete native count=" + ctx.CallCount(NativeId.DeleteEntity));
                Assert(ctx.Proxy.DeleteEntity(OwnerGeneration, entity, 5000) == NativeCallStatus.StaleRequest, "replay delete not StaleRequest");
                Assert(ctx.CallCount(NativeId.DeleteEntity) == 1, "replay delete reached native host");

                ctx.NextEntityIssuanceOverride = entity;
                WorldRequestV1 secondSubmit = SubmitPed(ctx, ModelKey);
                Assert(secondSubmit.RequestId != firstSubmit.RequestId, "second submission reused world request id");
                WorldRequestV1 secondFinal = PollUntilTerminal(ctx, secondSubmit.RequestId, "second duplicate");
                AssertSnapshot(secondFinal, RequestStateV1.Failed, NativeCallStatus.Duplicate, "second completion reissuing deleted entity");
                Assert(secondFinal.EntityGeneration == 0 && secondFinal.EntityIssuance == 0,
                    "duplicate failure carries entity words: " + Describe(secondFinal));
                Assert((secondFinal.Flags & WorldRequestV1.MayHaveStartedFlag) != 0,
                    "duplicate failure lost MayHaveStarted: " + Describe(secondFinal));
                Assert(ctx.CallCount(NativeId.SetEntityPosition) == 1,
                    "duplicate completion reached placement, count=" + ctx.CallCount(NativeId.SetEntityPosition));

                WorldRequestV1 firstCached = ctx.Proxy.Poll(OwnerGeneration, firstSubmit.RequestId);
                AssertReady(firstCached, "first cached snapshot after duplicate");
                Assert(firstCached.EntityIssuance == entity, "first cached entity changed");

                Assert(ctx.Proxy.DeleteEntity(OwnerGeneration, entity, 5000) == NativeCallStatus.StaleRequest,
                    "duplicate issued identity became live again");
                Assert(ctx.CallCount(NativeId.DeleteEntity) == 1, "delete of non-live duplicate reached native host");

                WorldRequestV1 third = ctx.Proxy.SpawnPed(ModelKey, new WorldPositionV1(1.5f, 2.5f, 3.5f), 90f, 60000);
                Assert(third.State == RequestStateV1.Failed && third.Status == NativeCallStatus.Fault && third.RequestId == 0
                    && (third.Flags & WorldRequestV1.MayHaveStartedFlag) != 0,
                    "further submit after duplicate expected Failed/Fault: " + Describe(third));

                Assert(ctx.Proxy.TryClose() == NativeCallStatus.NotReady, "first TryClose after duplicate expected NotReady");
                Assert(ctx.CallCount(NativeId.DeleteEntity) == 1, "close maintenance re-deleted tombstoned entity");
                Assert(ctx.Proxy.ConfirmHostOwnerClosed() == NativeCallStatus.Ok, "host-close acknowledgement not Ok");
                Assert(ctx.Proxy.TryClose() == NativeCallStatus.Ok, "final TryClose after acknowledgement not Ok");
                Assert(ctx.CallCount(NativeId.DeleteEntity) == 1, "delete count changed during close, count=" + ctx.CallCount(NativeId.DeleteEntity));
                Assert(ctx.CallCount(NativeId.SetEntityPosition) == 1, "placement count changed during close");
                Assert(ctx.HookError == null, "hook error: " + ErrorText(ctx.HookError));
                Assert(!ctx.NestedCallbackSeen && ctx.MaxCallbackDepth == 1, "native callbacks nested");
            }
            finally { ctx.Dispose(); }
        }

        // Supplemental (stub backend only): invalid/duplicate observations surface as Failed, never hidden.
        private static void InvalidAndDuplicateBackendObservationsSurface()
        {
            StubBackend invalid = new StubBackend();
            invalid.Mode = "invalid";
            WorldServiceProxy p1 = new WorldServiceProxy(OwnerGeneration, invalid);
            WorldRequestV1 bad = p1.SpawnPed(ModelKey, new WorldPositionV1(1.5f, 2.5f, 3.5f), 90f, 60000);
            Assert(bad.State == RequestStateV1.Failed && bad.Status == NativeCallStatus.BadState
                && (bad.Flags & WorldRequestV1.MayHaveStartedFlag) != 0,
                "invalid snapshot not Failed/BadState: " + Describe(bad));
            invalid.Mode = "valid";
            WorldRequestV1 after = p1.SpawnPed(ModelKey, new WorldPositionV1(1.5f, 2.5f, 3.5f), 90f, 60000);
            Assert(after.State == RequestStateV1.Failed && after.Status == NativeCallStatus.Fault,
                "after invalid observation not Failed/Fault: " + Describe(after));
            StubBackend dup = new StubBackend();
            dup.Mode = "duplicate";
            WorldServiceProxy p2 = new WorldServiceProxy(OwnerGeneration, dup);
            WorldRequestV1 first = p2.SpawnPed(ModelKey, new WorldPositionV1(1.5f, 2.5f, 3.5f), 90f, 60000);
            Assert(first.State == RequestStateV1.Requested && first.RequestId == 77UL, "first dup submit: " + Describe(first));
            WorldRequestV1 second = p2.SpawnPed(ModelKey, new WorldPositionV1(1.5f, 2.5f, 3.5f), 90f, 60000);
            Assert(second.State == RequestStateV1.Failed && second.Status == NativeCallStatus.Duplicate
                && (second.Flags & WorldRequestV1.MayHaveStartedFlag) != 0,
                "duplicate id not Failed/Duplicate: " + Describe(second));
        }

        private static WorldRequestV1 SubmitPed(NativeTestContext ctx, ulong modelKey)
        {
            WorldRequestV1 s = ctx.Proxy.SpawnPed(modelKey, new WorldPositionV1(1.5f, 2.5f, 3.5f), 90f, 60000);
            Assert(s.State == RequestStateV1.Requested && s.Status == NativeCallStatus.Ok && s.RequestId != 0
                && s.OwnerGeneration == OwnerGeneration && s.ModelKey == modelKey,
                "SpawnPed not accepted: " + Describe(s));
            return s;
        }

        private static void QueuedCancelSurvivesInvalidOrThrowingPoll()
        {
            foreach (string mode in new string[] { "invalid-poll", "throwing-poll" })
            {
                StubBackend backend = new StubBackend();
                backend.Mode = mode;
                WorldServiceProxy proxy = new WorldServiceProxy(OwnerGeneration, backend);
                WorldRequestV1 submitted = proxy.RequestModel(ModelKey, 60000);
                WorldRequestV1 busyCancel = new WorldRequestV1();
                backend.PollHook = delegate
                {
                    busyCancel = proxy.Cancel(OwnerGeneration, submitted.RequestId);
                };

                WorldRequestV1 failed = proxy.Poll(OwnerGeneration, submitted.RequestId);
                AssertSnapshot(busyCancel, RequestStateV1.Requested, NativeCallStatus.Ok,
                    mode + " busy cancel");
                AssertSnapshot(failed, RequestStateV1.Failed,
                    mode == "throwing-poll" ? NativeCallStatus.Fault : NativeCallStatus.BadState,
                    mode + " failure remains visible");
                Assert(backend.CancelCalls == 1,
                    mode + " lost queued cleanup attempt, cancel calls=" + backend.CancelCalls);
                Assert(failed.EntityGeneration == 0 && failed.EntityIssuance == 0
                    && (failed.Flags & WorldRequestV1.MayHaveStartedFlag) != 0,
                    mode + " failure lost conservative result: " + Describe(failed));
                WorldRequestV1 retained = proxy.Poll(OwnerGeneration, submitted.RequestId);
                AssertSnapshot(retained, failed.State, failed.Status, mode + " retained terminal");
                Assert(backend.CancelCalls == 1, mode + " terminal poll repeated cleanup");
            }
        }

        // Resident optional companions (snapshot + entity world): the backend has no
        // such surface, so admitted calls are Unsupported. Validation mirrors
        // DeleteEntity precedence: InvalidArgument, then StaleRequest for a foreign
        // nonzero generation, then AdmissionStatus (BadState once closing). Error
        // state/snapshot records echo the exact identity pair and carry no payload,
        // error queries carry a non-null empty array, and no operation ever
        // contacts the backend (mutation refusal included).
        private static void ResidentOptionalEntityOperationsUnsupported()
        {
            const ulong Issuance = 424242UL;
            const ulong ForeignGeneration = OwnerGeneration + 1UL;
            StubBackend backend = new StubBackend();
            WorldServiceProxy proxy = new WorldServiceProxy(OwnerGeneration, backend);

            // Admitted calls: operations absent on the resident proxy.
            AssertErrorSnapshot(proxy.GetEntitySnapshot(OwnerGeneration, Issuance),
                OwnerGeneration, Issuance, NativeCallStatus.Unsupported, "snapshot admitted");
            AssertErrorState(proxy.GetEntityState(OwnerGeneration, Issuance),
                OwnerGeneration, Issuance, NativeCallStatus.Unsupported, "state admitted");
            AssertEmptyQuery(proxy.GetEntities(EntityKindV1.Ped),
                NativeCallStatus.Unsupported, "entities ped admitted");
            AssertEmptyQuery(proxy.GetEntities(EntityKindV1.Vehicle),
                NativeCallStatus.Unsupported, "entities vehicle admitted");
            AssertEmptyQuery(proxy.GetEntities(EntityKindV1.Object),
                NativeCallStatus.Unsupported, "entities object admitted");
            AssertEmptyQuery(proxy.GetPlayerEntities(),
                NativeCallStatus.Unsupported, "entities players admitted");
            Assert(proxy.MutateEntity(ValidMutation(OwnerGeneration, Issuance)) == NativeCallStatus.Unsupported,
                "mutation admitted not Unsupported");

            // Invalid arguments precede generation and admission checks.
            AssertErrorSnapshot(proxy.GetEntitySnapshot(0, Issuance),
                0, Issuance, NativeCallStatus.InvalidArgument, "snapshot zero generation");
            AssertErrorSnapshot(proxy.GetEntitySnapshot(OwnerGeneration, 0),
                OwnerGeneration, 0, NativeCallStatus.InvalidArgument, "snapshot zero issuance");
            AssertErrorState(proxy.GetEntityState(0, Issuance),
                0, Issuance, NativeCallStatus.InvalidArgument, "state zero generation");
            AssertErrorState(proxy.GetEntityState(ForeignGeneration, 0),
                ForeignGeneration, 0, NativeCallStatus.InvalidArgument, "state foreign+zero precedence");
            AssertEmptyQuery(proxy.GetEntities(EntityKindV1.None),
                NativeCallStatus.Unsupported, "entities none kind means all kinds");
            AssertEmptyQuery(proxy.GetEntities((EntityKindV1)999),
                NativeCallStatus.InvalidArgument, "entities unknown kind");
            Assert(proxy.MutateEntity(new EntityMutationV1()) == NativeCallStatus.InvalidArgument,
                "mutation default record not InvalidArgument");
            Assert(proxy.MutateEntity(ValidMutation(0, Issuance)) == NativeCallStatus.InvalidArgument,
                "mutation zero generation not InvalidArgument");
            Assert(proxy.MutateEntity(ValidMutation(OwnerGeneration, 0)) == NativeCallStatus.InvalidArgument,
                "mutation zero issuance not InvalidArgument");
            EntityMutationV1 kindless = ValidMutation(OwnerGeneration, Issuance);
            kindless.Kind = (EntityMutationKindV1)0;
            Assert(proxy.MutateEntity(kindless) == NativeCallStatus.InvalidArgument,
                "mutation zero kind not InvalidArgument");
            Assert(proxy.MutateEntity(new EntityMutationV1(
                    OwnerGeneration, Issuance, (EntityMutationKindV1)999)) == NativeCallStatus.InvalidArgument,
                "mutation unknown kind not InvalidArgument");

            // Wrong nonzero generation.
            AssertErrorSnapshot(proxy.GetEntitySnapshot(ForeignGeneration, Issuance),
                ForeignGeneration, Issuance, NativeCallStatus.StaleRequest, "snapshot foreign");
            AssertErrorState(proxy.GetEntityState(ForeignGeneration, Issuance),
                ForeignGeneration, Issuance, NativeCallStatus.StaleRequest, "state foreign");
            Assert(proxy.MutateEntity(ValidMutation(ForeignGeneration, Issuance)) == NativeCallStatus.StaleRequest,
                "mutation foreign not StaleRequest");

            Assert(backend.TotalCalls == 0,
                "optional operations contacted backend before close, calls=" + backend.TotalCalls);

            // Closed admission: AdmissionStatus BadState; invalid arguments still win.
            proxy.BeginClose();
            AssertErrorSnapshot(proxy.GetEntitySnapshot(OwnerGeneration, Issuance),
                OwnerGeneration, Issuance, NativeCallStatus.BadState, "snapshot closed");
            AssertErrorState(proxy.GetEntityState(OwnerGeneration, Issuance),
                OwnerGeneration, Issuance, NativeCallStatus.BadState, "state closed");
            AssertEmptyQuery(proxy.GetEntities(EntityKindV1.Ped),
                NativeCallStatus.BadState, "entities closed");
            AssertEmptyQuery(proxy.GetPlayerEntities(),
                NativeCallStatus.BadState, "entities players closed");
            Assert(proxy.MutateEntity(ValidMutation(OwnerGeneration, Issuance)) == NativeCallStatus.BadState,
                "mutation closed not BadState");
            AssertErrorSnapshot(proxy.GetEntitySnapshot(0, Issuance),
                0, Issuance, NativeCallStatus.InvalidArgument, "snapshot invalid precedence over closed");
            Assert(backend.TotalCalls == 0,
                "optional operations contacted backend after close, calls=" + backend.TotalCalls);
        }

        private static EntityMutationV1 ValidMutation(ulong entityGeneration, ulong entityIssuance)
        {
            // The 3-arg contract constructor sets Version=1; SetPosition is a
            // defined kind with an all-zero finite Vector payload.
            return new EntityMutationV1(entityGeneration, entityIssuance,
                EntityMutationKindV1.SetPosition);
        }

        private static void AssertErrorSnapshot(EntitySnapshotV1 s, ulong generation, ulong issuance,
            NativeCallStatus status, string label)
        {
            Assert(s.Status == status && s.EntityGeneration == generation && s.EntityIssuance == issuance
                && s.Size == EntitySnapshotV1.ByteSize && s.Version == EntitySnapshotV1.RecordVersion
                && s.Kind == EntityKindV1.None && s.ModelKey == 0,
                label + ": expected error snapshot " + status + " (" + generation + "," + issuance
                + ") got status=" + s.Status + " gen=" + s.EntityGeneration + " issuance=" + s.EntityIssuance
                + " size=" + s.Size + " version=" + s.Version + " kind=" + s.Kind + " model=" + s.ModelKey);
        }

        private static void AssertErrorState(EntityStateV1 state, ulong generation, ulong issuance,
            NativeCallStatus status, string label)
        {
            Assert(state != null, label + ": state null");
            Assert(state.Version == 1, label + ": state version=" + state.Version);
            AssertErrorSnapshot(state.Snapshot, generation, issuance, status, label);
        }

        private static void AssertEmptyQuery(EntityQueryV1 query, NativeCallStatus status, string label)
        {
            Assert(query != null, label + ": query null");
            Assert(query.Version == 1 && query.Status == status
                && query.Entities != null && query.Entities.Length == 0,
                label + ": expected empty " + status + " query got version=" + query.Version
                + " status=" + query.Status + " entities="
                + (query.Entities == null ? "<null>" : query.Entities.Length.ToString()));
        }

        private static WorldRequestV1 PollUntilTerminal(NativeTestContext ctx, ulong requestId, string label)
        {
            WorldRequestV1 snap = ctx.Proxy.Poll(OwnerGeneration, requestId);
            int polls = 1;
            while (!WorldRequestTracker.Terminal(snap.State) && polls < 10)
            {
                snap = ctx.Proxy.Poll(OwnerGeneration, requestId);
                polls++;
            }
            Assert(WorldRequestTracker.Terminal(snap.State), label + " not terminal: " + Describe(snap));
            return snap;
        }

        private static void AssertEventualCloseOk(NativeTestContext ctx)
        {
            NativeCallStatus confirm = ctx.Proxy.ConfirmHostOwnerClosed();
            int attempts = 0;
            while (confirm != NativeCallStatus.Ok && attempts < 3)
            {
                if (ctx.Proxy.TryClose() == NativeCallStatus.Ok) { confirm = ctx.Proxy.ConfirmHostOwnerClosed(); break; }
                confirm = ctx.Proxy.ConfirmHostOwnerClosed();
                attempts++;
            }
            Assert(confirm == NativeCallStatus.Ok, "host-close ack never Ok, last=" + confirm);
            Assert(ctx.Proxy.TryClose() == NativeCallStatus.Ok, "final TryClose after ack not Ok");
        }

        private static void AssertSnapshot(WorldRequestV1 s, RequestStateV1 state, NativeCallStatus status, string label)
        {
            Assert(s.State == state && s.Status == status, label + ": expected " + state + "/" + status + " got " + Describe(s));
        }

        private static void AssertReady(WorldRequestV1 s, string label)
        {
            AssertSnapshot(s, RequestStateV1.Ready, NativeCallStatus.Ok, label);
            Assert(s.EntityGeneration == OwnerGeneration && s.EntityIssuance != 0, label + ": Ready without entity: " + Describe(s));
        }

        private static void AssertFlagsMonotonic(params WorldRequestV1[] chain)
        {
            for (int i = 1; i < chain.Length; i++)
            {
                Assert((chain[i - 1].Flags & ~chain[i].Flags) == 0,
                    "Started flag regressed step " + (i - 1) + "->" + i + ": " + Describe(chain[i - 1]) + " -> " + Describe(chain[i]));
            }
        }

        private static string Describe(WorldRequestV1 s)
        {
            return "state=" + s.State + " status=" + s.Status + " id=" + s.RequestId + " owner=" + s.OwnerGeneration
                + " model=" + s.ModelKey + " entityGen=" + s.EntityGeneration + " entity=" + s.EntityIssuance + " flags=" + s.Flags;
        }

        private static string ErrorText(Exception ex) { return ex == null ? "<null>" : ex.GetType().FullName + ": " + ex.Message; }

        private static void Assert(bool condition, string message)
        {
            Interlocked.Increment(ref _assertions);
            if (!condition) throw new InvalidOperationException(message);
        }

        // Fake native host: unmanaged tail + rooted delegates + real backend/proxy. Dispose retry-joins workers
        // before freeing; a still-alive worker leaks the storage (never freed under an active callback).
        private sealed class NativeTestContext : IDisposable
        {
            internal const ulong FirstReceiptId = 5001UL;
            private const ulong NativeOwnerGeneration = 987651UL;
            private readonly object _sync = new object();
            private readonly Dictionary<NativeId, int> _callCounts = new Dictionary<NativeId, int>();
            private readonly Dictionary<ulong, ReceiptScript> _receipts = new Dictionary<ulong, ReceiptScript>();
            private readonly List<Worker> _workers = new List<Worker>();
            private IntPtr _tail;
            private IntPtr _contextBlock;
            private bool _leaked;
            private bool _freed;
            private ulong _nextReceipt = 5000UL;
            private ulong _nextEntity = 9100UL;
            private int _pollCalls;
            private int _cancelCalls;
            private int _depth;
            private int _maxDepth;
            private bool _nested;
            private Exception _hookError;
            private CallNativeV1Delegate _callDelegate;
            private PollNativeV1Delegate _pollDelegate;
            private CancelNativeV1Delegate _cancelDelegate;

            internal ManagedNativeAsyncSpawnBackend Backend;
            internal WorldServiceProxy Proxy;
            internal Action CreatorHook;
            internal Action PlacementHook;
            internal Action CancelHook;
            internal bool NextReceiptPendingUntilCancel;
            internal ulong NextEntityIssuanceOverride;

            internal sealed class Worker
            {
                internal Thread Thread;
                internal Exception Error;
                internal bool Join(int ms) { return Thread.Join(ms); }
            }

            internal NativeTestContext()
            {
                _tail = Marshal.AllocHGlobal(168);
                _contextBlock = Marshal.AllocHGlobal(8);
                try
                {
                    for (int i = 0; i < 168; i++) Marshal.WriteByte(_tail, i, 0);
                    Marshal.WriteIntPtr(_contextBlock, 0, new IntPtr(12345));
                    _callDelegate = new CallNativeV1Delegate(OnNativeCall);
                    _pollDelegate = new PollNativeV1Delegate(OnNativePoll);
                    _cancelDelegate = new CancelNativeV1Delegate(OnNativeCancel);
                    Marshal.WriteInt32(_tail, 128, 1);
                    Marshal.WriteInt32(_tail, 132, 168);
                    Marshal.WriteIntPtr(_tail, 136, _contextBlock);
                    Marshal.WriteIntPtr(_tail, 144, Marshal.GetFunctionPointerForDelegate(_callDelegate));
                    Marshal.WriteIntPtr(_tail, 152, Marshal.GetFunctionPointerForDelegate(_pollDelegate));
                    Marshal.WriteIntPtr(_tail, 160, Marshal.GetFunctionPointerForDelegate(_cancelDelegate));
                    HostNativeCallbacks captured;
                    if (!HostNativeCallbacks.TryCapture(_tail, 168, out captured))
                        throw new InvalidOperationException("TryCapture rejected fake tail");
                    Backend = new ManagedNativeAsyncSpawnBackend(OwnerGeneration, captured);
                    Proxy = new WorldServiceProxy(OwnerGeneration, Backend);
                }
                catch { FreeUnmanaged(); throw; }
            }

            internal Worker StartWorker(string name, Action action)
            {
                Worker w = new Worker();
                _workers.Add(w);
                w.Thread = new Thread(delegate()
                {
                    try { action(); }
                    catch (Exception ex) { w.Error = ex; }
                });
                w.Thread.IsBackground = true;
                w.Thread.Name = name;
                w.Thread.Start();
                return w;
            }

            public void Dispose()
            {
                foreach (Worker w in _workers)
                {
                    if (!w.Thread.Join(5000)) _leaked = true;
                }
                if (!_leaked && !_freed) { _freed = true; FreeUnmanaged(); }
            }

            private void FreeUnmanaged()
            {
                if (_tail != IntPtr.Zero) { Marshal.FreeHGlobal(_tail); _tail = IntPtr.Zero; }
                if (_contextBlock != IntPtr.Zero) { Marshal.FreeHGlobal(_contextBlock); _contextBlock = IntPtr.Zero; }
            }

            internal int CallCount(NativeId id) { lock (_sync) { int c; return _callCounts.TryGetValue(id, out c) ? c : 0; } }
            internal int TotalNativeCalls() { lock (_sync) { int t = 0; foreach (KeyValuePair<NativeId, int> p in _callCounts) t += p.Value; return t; } }
            internal int PollCallbackCalls { get { lock (_sync) { return _pollCalls; } } }
            internal int CancelCallbackCalls { get { lock (_sync) { return _cancelCalls; } } }
            internal bool NestedCallbackSeen { get { lock (_sync) { return _nested; } } }
            internal int MaxCallbackDepth { get { lock (_sync) { return _maxDepth; } } }
            internal Exception HookError { get { lock (_sync) { return _hookError; } } }
            internal int ReceiptCancelCalls(ulong rid) { lock (_sync) { ReceiptScript s; return _receipts.TryGetValue(rid, out s) ? s.CancelCalls : 0; } }
            internal bool LastPollWasPendingFor(ulong rid) { lock (_sync) { ReceiptScript s; return _receipts.TryGetValue(rid, out s) && s.HasLastPoll && s.LastPollState == (uint)RequestStateV1.Pending; } }
            internal bool LastCancelWasCancelledFor(ulong rid) { lock (_sync) { ReceiptScript s; return _receipts.TryGetValue(rid, out s) && s.HasLastCancel && s.LastCancelState == (uint)RequestStateV1.Cancelled; } }

            private void EnterCallback() { lock (_sync) { _depth++; if (_depth > _maxDepth) _maxDepth = _depth; if (_depth > 1) _nested = true; } }
            private void ExitCallback() { lock (_sync) { _depth--; } }
            private void InvokeHook(Action hook)
            {
                if (hook == null) return;
                try { hook(); }
                catch (Exception ex) { lock (_sync) { if (_hookError == null) _hookError = ex; } }
            }
            private void Bump(NativeId id) { int c; _callCounts.TryGetValue(id, out c); _callCounts[id] = c + 1; }

            private int OnNativeCall(IntPtr context, ref NativeCallV1 call, ref NativeRequestIdNative receipt)
            {
                EnterCallback();
                try
                {
                    NativeId id = (NativeId)call.NativeId;
                    lock (_sync) { Bump(id); }
                    if (id == NativeId.CreatePedFromModelAsync || id == NativeId.CreateVehicleAsync) InvokeHook(CreatorHook);
                    else if (id == NativeId.SetEntityPosition) InvokeHook(PlacementHook);
                    switch (id)
                    {
                        case NativeId.CreatePedFromModelAsync:
                        case NativeId.CreateVehicleAsync:
                        {
                            ulong rid;
                            lock (_sync)
                            {
                                rid = ++_nextReceipt;
                                ReceiptScript s = new ReceiptScript();
                                s.RequestId = rid;
                                s.EntityIssuance = ++_nextEntity;
                                if (NextEntityIssuanceOverride != 0)
                                {
                                    s.EntityIssuance = NextEntityIssuanceOverride;
                                    NextEntityIssuanceOverride = 0;
                                }
                                s.PendingUntilCancel = NextReceiptPendingUntilCancel;
                                _receipts[rid] = s;
                            }
                            receipt.Size = NativeRequestIdNative.ByteSize;
                            receipt.Version = NativeRequestIdNative.RecordVersion;
                            receipt.OwnerGeneration = NativeOwnerGeneration;
                            receipt.RequestId = rid;
                            call.Status = (int)NativeCallStatus.NotReady;
                            call.Flags = 0;
                            return (int)NativeCallStatus.NotReady;
                        }
                        case NativeId.RequestModel:
                        case NativeId.HasModelLoaded:
                        case NativeId.ReleaseModel:
                        case NativeId.SetEntityPosition:
                        case NativeId.DeleteEntity:
                            receipt = NativeRequestIdNative.Initialized();
                            if (id == NativeId.HasModelLoaded) call.Returns.Slot00 = 1UL;
                            call.Status = (int)NativeCallStatus.Ok;
                            call.Flags = NativeCallV1.StartedFlag;
                            return (int)NativeCallStatus.Ok;
                        default:
                            receipt = NativeRequestIdNative.Initialized();
                            call.Status = (int)NativeCallStatus.NotFound;
                            return (int)NativeCallStatus.NotFound;
                    }
                }
                finally { ExitCallback(); }
            }

            private int OnNativePoll(IntPtr context, ref NativeRequestIdNative receipt, ref NativeCompletionNative completion)
            {
                EnterCallback();
                try
                {
                    uint state;
                    int completionStatus;
                    int callbackStatus;
                    ulong entity = 0;
                    lock (_sync)
                    {
                        _pollCalls++;
                        ReceiptScript s;
                        if (!_receipts.TryGetValue(receipt.RequestId, out s))
                        {
                            state = (uint)RequestStateV1.Failed;
                            completionStatus = (int)NativeCallStatus.Fault;
                            callbackStatus = completionStatus;
                        }
                        else
                        {
                            s.PollCalls++;
                            if (s.HasTerminal) { state = s.TerminalState; completionStatus = s.TerminalStatus; entity = s.TerminalEntity; callbackStatus = completionStatus; }
                            else if (s.PendingUntilCancel) { state = (uint)RequestStateV1.Pending; completionStatus = (int)NativeCallStatus.Ok; callbackStatus = (int)NativeCallStatus.NotReady; }
                            else { state = (uint)RequestStateV1.Ready; completionStatus = (int)NativeCallStatus.Ok; callbackStatus = completionStatus; entity = s.EntityIssuance; s.HasTerminal = true; s.TerminalState = state; s.TerminalStatus = completionStatus; s.TerminalEntity = entity; }
                            if (state == (uint)RequestStateV1.Pending) { s.HasLastPoll = true; s.LastPollState = state; }
                        }
                    }
                    completion = BuildCompletion(receipt, state, completionStatus, entity);
                    return callbackStatus;
                }
                finally { ExitCallback(); }
            }

            // Existing terminal completions repeat unchanged; only a nonterminal receipt becomes Cancelled.
            private int OnNativeCancel(IntPtr context, ref NativeRequestIdNative receipt, ref NativeCompletionNative completion)
            {
                EnterCallback();
                try
                {
                    InvokeHook(CancelHook);
                    uint state;
                    int completionStatus;
                    ulong entity = 0;
                    lock (_sync)
                    {
                        _cancelCalls++;
                        ReceiptScript s;
                        if (!_receipts.TryGetValue(receipt.RequestId, out s))
                        {
                            state = (uint)RequestStateV1.Failed;
                            completionStatus = (int)NativeCallStatus.Fault;
                        }
                        else
                        {
                            s.CancelCalls++;
                            if (s.HasTerminal) { state = s.TerminalState; completionStatus = s.TerminalStatus; entity = s.TerminalEntity; }
                            else { state = (uint)RequestStateV1.Cancelled; completionStatus = (int)NativeCallStatus.Cancelled; s.HasTerminal = true; s.TerminalState = state; s.TerminalStatus = completionStatus; }
                            s.HasLastCancel = true;
                            s.LastCancelState = state;
                        }
                    }
                    completion = BuildCompletion(receipt, state, completionStatus, entity);
                    return completionStatus;
                }
                finally { ExitCallback(); }
            }

            private static NativeCompletionNative BuildCompletion(NativeRequestIdNative receipt, uint state, int status, ulong entity)
            {
                NativeCompletionNative c = NativeCompletionNative.Initialized();
                c.OwnerGeneration = receipt.OwnerGeneration;
                c.RequestId = receipt.RequestId;
                c.State = state;
                c.Status = status;
                c.Flags = NativeCallV1.StartedFlag;
                if (state == (uint)RequestStateV1.Ready) { c.ReturnCount = 1; c.Returns.Slot00 = entity; }
                return c;
            }

            private sealed class ReceiptScript
            {
                internal ulong RequestId;
                internal ulong EntityIssuance;
                internal bool PendingUntilCancel;
                internal int PollCalls;
                internal int CancelCalls;
                internal bool HasTerminal;
                internal uint TerminalState;
                internal int TerminalStatus;
                internal ulong TerminalEntity;
                internal bool HasLastPoll;
                internal uint LastPollState;
                internal bool HasLastCancel;
                internal uint LastCancelState;
            }
        }

        private sealed class StubBackend : IAsyncSpawnBackend
        {
            internal string Mode;
            internal Action PollHook;
            internal int CancelCalls;
            internal int TotalCalls;
            private ulong _modelKey;
            public bool IsAvailable { get { TotalCalls++; return true; } }
            public AsyncSpawnObservation Submit(AsyncSpawnSubmission submission)
            {
                TotalCalls++;
                _modelKey = submission.ModelKey;
                if (Mode == "invalid")
                    return new AsyncSpawnObservation(new WorldRequestV1(1, OwnerGeneration, RequestStateV1.Requested, NativeCallStatus.Ok, submission.ModelKey + 1UL, 0, 0), false);
                if (Mode == "duplicate")
                    return new AsyncSpawnObservation(new WorldRequestV1(77UL, OwnerGeneration, RequestStateV1.Requested, NativeCallStatus.Ok, submission.ModelKey, 0, 0), false);
                return new AsyncSpawnObservation(new WorldRequestV1(88UL, OwnerGeneration, RequestStateV1.Requested, NativeCallStatus.Ok, submission.ModelKey, 0, 0), false);
            }
            public ModelReadinessV1 GetModelReadiness(ulong modelKey) { TotalCalls++; return new ModelReadinessV1(modelKey, false, NativeCallStatus.Unsupported); }
            public AsyncSpawnObservation Poll(ulong requestId)
            {
                TotalCalls++;
                if (PollHook != null) PollHook();
                if (Mode == "throwing-poll") throw new InvalidOperationException("controlled poll fault");
                return new AsyncSpawnObservation(WorldServiceProxy.Failure(0, NativeCallStatus.StaleRequest), true);
            }
            public AsyncSpawnObservation Cancel(ulong requestId)
            {
                TotalCalls++;
                CancelCalls++;
                return new AsyncSpawnObservation(new WorldRequestV1(requestId, OwnerGeneration,
                    RequestStateV1.Cancelled, NativeCallStatus.Cancelled, _modelKey, 0, 0, true), true);
            }
            public NativeCallStatus ReleaseModel(ulong modelKey) { TotalCalls++; return NativeCallStatus.Unsupported; }
            public NativeCallStatus PlaceEntity(ulong g, ulong i, WorldPositionV1 p, float h) { TotalCalls++; return NativeCallStatus.Unsupported; }
            public NativeCallStatus DeleteEntity(ulong g, ulong i, uint t) { TotalCalls++; return NativeCallStatus.Unsupported; }
            public NativeCallStatus Close() { TotalCalls++; return NativeCallStatus.Ok; }
        }
    }
}
