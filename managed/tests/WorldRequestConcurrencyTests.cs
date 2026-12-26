// Compilation: this file + Sentinel.PluginApi/*.cs sources compiled together,
// referencing Sentinel.Managed.Contract.dll (x64 exe, C#5). Tests use only the
// public PluginContext/World/SpawnRequest surface, so no InternalsVisibleTo.
// Asserted post-fix semantics: the WorldRequest publication lock is never held
// across service entry. A busy/reentrant Poll returns the cached snapshot with
// no service call; a busy/reentrant Cancel queues intent, returns cached, and
// the permit owner drains it with exactly one Cancel entry before returning --
// unless the owner's own response already published a terminal snapshot, which
// always wins. Terminal Poll/Cancel afterwards make zero service calls.
using System;
using System.Collections.Generic;
using System.Threading;
using Sentinel;
using Sentinel.Managed.Contract;

namespace Sentinel.Tests
{
    public sealed class WorldRequestConcurrencyTests
    {
        private const int WaitMs = 5000;

        public static int Main()
        {
            List<KeyValuePair<string, Action>> tests = new List<KeyValuePair<string, Action>>();
            tests.Add(T("CrossThreadCancelDuringPollReturnsCachedAndDrains", CrossThreadCancelDuringPollReturnsCachedAndDrains));
            tests.Add(T("ReentrantPollDuringPollReturnsCached", ReentrantPollDuringPollReturnsCached));
            tests.Add(T("ReentrantCancelDuringPollDrainsAfterOuterCall", ReentrantCancelDuringPollDrainsAfterOuterCall));
            tests.Add(T("TerminalReadyWinsOverQueuedCancel", TerminalReadyWinsOverQueuedCancel));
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

        // (1) The regression this guards: the service Poll (native callback
        // stand-in) blocks in flight while another thread calls Cancel. With
        // the publication lock held across service entry the Cancel thread
        // deadlocks behind it; post-fix it returns the cached snapshot
        // promptly, queues intent, and the outer Poll drains exactly one
        // service Cancel before returning Cancelled.
        private static void CrossThreadCancelDuringPollReturnsCachedAndDrains()
        {
            FakeWorldService fake = new FakeWorldService();
            SpawnRequest request = NewSpawn(fake);
            Assert(request.State == RequestState.Requested, "submit not Requested: " + request.State);

            ManualResetEventSlim pollEntered = new ManualResetEventSlim(false);
            ManualResetEventSlim releasePoll = new ManualResetEventSlim(false);
            int hookCalls = 0;
            fake.PollHook = delegate
            {
                if (Interlocked.Increment(ref hookCalls) != 1) return;
                pollEntered.Set();
                releasePoll.Wait(WaitMs);
            };

            RequestState pollResult = RequestState.Ready;
            Worker pollWorker = StartWorker("poll", delegate { pollResult = request.Poll(); });
            Assert(pollEntered.Wait(WaitMs), "service Poll never entered");

            RequestState cancelResult = RequestState.Ready;
            Worker cancelWorker = StartWorker("cancel", delegate { cancelResult = request.Cancel(); });
            Assert(cancelWorker.Join(WaitMs), "cross-thread Cancel blocked behind in-flight Poll (deadlock regression)");
            Assert(cancelWorker.Error == null, "cancel worker error: " + ErrorText(cancelWorker.Error));
            Assert(cancelResult == RequestState.Requested,
                "busy Cancel must return the cached snapshot, got " + cancelResult);
            Assert(fake.CancelCalls == 0, "busy Cancel entered the service, calls=" + fake.CancelCalls);

            releasePoll.Set();
            Assert(pollWorker.Join(WaitMs), "outer Poll did not finish");
            Assert(pollWorker.Error == null, "poll worker error: " + ErrorText(pollWorker.Error));
            Assert(pollResult == RequestState.Cancelled,
                "permit owner must drain the queued cancel, got " + pollResult);
            Assert(fake.CancelCalls == 1, "queued cancel drain calls=" + fake.CancelCalls + " expected exactly 1");
            Assert(request.IsTerminal && request.State == RequestState.Cancelled
                && request.Status == NativeCallStatus.Cancelled,
                "final state not Cancelled: " + request.State);

            int polls = fake.PollCalls;
            int cancels = fake.CancelCalls;
            Assert(request.Poll() == RequestState.Cancelled, "terminal Poll changed state");
            Assert(request.Cancel() == RequestState.Cancelled, "terminal Cancel changed state");
            Assert(fake.PollCalls == polls && fake.CancelCalls == cancels,
                "terminal Poll/Cancel made further service calls");
        }

        // (2) Same-thread reentrant Poll from inside the service call returns
        // the cached snapshot and makes no nested service entry.
        private static void ReentrantPollDuringPollReturnsCached()
        {
            FakeWorldService fake = new FakeWorldService();
            SpawnRequest request = NewSpawn(fake);

            int hookCalls = 0;
            bool innerDone = false;
            RequestState innerResult = RequestState.Pending;
            int innerPollCalls = -1;
            fake.PollHook = delegate
            {
                if (Interlocked.Increment(ref hookCalls) != 1) return;
                innerResult = request.Poll();
                innerPollCalls = fake.PollCalls;
                innerDone = true;
            };

            RequestState outer = request.Poll();
            Assert(innerDone, "reentrant Poll hook did not run");
            Assert(innerResult == RequestState.Requested,
                "reentrant Poll must return the cached snapshot, got " + innerResult);
            Assert(innerPollCalls == 1, "reentrant Poll entered the service again, calls=" + innerPollCalls);
            Assert(outer == RequestState.Pending && fake.PollCalls == 1,
                "outer Poll not Pending/single-entry: " + outer + " calls=" + fake.PollCalls);

            fake.PollHook = null;
            fake.PollReturns = RequestStateV1.Ready;
            Assert(request.Poll() == RequestState.Ready, "second Poll not Ready");
            EntityRef entity;
            Assert(request.TryGetEntity(out entity) && entity.IsValid && request.MayHaveStarted,
                "Ready spawn entity not published");
        }

        // (3) Same-thread reentrant Cancel from inside the service Poll queues
        // intent (no service Cancel entry yet); the outer Poll drains it with
        // exactly one Cancel entry and returns Cancelled.
        private static void ReentrantCancelDuringPollDrainsAfterOuterCall()
        {
            FakeWorldService fake = new FakeWorldService();
            SpawnRequest request = NewSpawn(fake);

            int hookCalls = 0;
            bool innerDone = false;
            RequestState innerResult = RequestState.Ready;
            int innerCancelCalls = -1;
            fake.PollHook = delegate
            {
                if (Interlocked.Increment(ref hookCalls) != 1) return;
                innerResult = request.Cancel();
                innerCancelCalls = fake.CancelCalls;
                innerDone = true;
            };

            RequestState outer = request.Poll();
            Assert(innerDone, "reentrant Cancel hook did not run");
            Assert(innerResult == RequestState.Requested,
                "reentrant Cancel must return the cached snapshot, got " + innerResult);
            Assert(innerCancelCalls == 0, "reentrant Cancel entered the service, calls=" + innerCancelCalls);
            Assert(outer == RequestState.Cancelled,
                "outer Poll must drain the queued cancel and return Cancelled, got " + outer);
            Assert(fake.CancelCalls == 1, "drain Cancel calls=" + fake.CancelCalls + " expected exactly 1");
            Assert(request.IsTerminal && request.State == RequestState.Cancelled,
                "final state not Cancelled: " + request.State);

            int polls = fake.PollCalls;
            int cancels = fake.CancelCalls;
            Assert(request.Poll() == RequestState.Cancelled, "terminal Poll changed state");
            Assert(request.Cancel() == RequestState.Cancelled, "terminal Cancel changed state");
            Assert(fake.PollCalls == polls && fake.CancelCalls == cancels,
                "terminal Poll/Cancel made further service calls");
        }

        // (4) A terminal response from the permit owner wins over a cancel
        // queued during its service call: no Cancel entry is made and the
        // Ready entity stays published.
        private static void TerminalReadyWinsOverQueuedCancel()
        {
            FakeWorldService fake = new FakeWorldService();
            fake.PollReturns = RequestStateV1.Ready;
            SpawnRequest request = NewSpawn(fake);

            int hookCalls = 0;
            bool innerDone = false;
            RequestState innerResult = RequestState.Pending;
            fake.PollHook = delegate
            {
                if (Interlocked.Increment(ref hookCalls) != 1) return;
                innerResult = request.Cancel();
                innerDone = true;
            };

            RequestState outer = request.Poll();
            Assert(innerDone, "reentrant Cancel hook did not run");
            Assert(innerResult == RequestState.Requested,
                "reentrant Cancel must return the cached snapshot, got " + innerResult);
            Assert(outer == RequestState.Ready, "outer Poll not Ready: " + outer);
            Assert(fake.CancelCalls == 0, "queued cancel was drained after Ready, calls=" + fake.CancelCalls);
            EntityRef entity;
            Assert(request.TryGetEntity(out entity) && entity.IsValid, "Ready entity not published");

            int polls = fake.PollCalls;
            int cancels = fake.CancelCalls;
            Assert(request.Poll() == RequestState.Ready, "terminal Poll changed state");
            Assert(request.Cancel() == RequestState.Ready, "terminal Cancel changed state");
            Assert(fake.PollCalls == polls && fake.CancelCalls == cancels,
                "terminal Poll/Cancel made further service calls");
        }

        private static SpawnRequest NewSpawn(FakeWorldService fake)
        {
            PluginContext context = new PluginContext(null, null, fake);
            SpawnRequest request = context.World.SpawnPed(
                new ModelKey(FakeWorldService.ModelKeyValue),
                new WorldPosition(1.5f, 2.5f, 3.5f), 90f);
            Assert(request.State == RequestState.Requested, "submit not Requested: " + request.State);
            return request;
        }

        private sealed class Worker
        {
            internal Thread Thread;
            internal Exception Error;
            internal bool Join(int ms) { return Thread.Join(ms); }
        }

        private static Worker StartWorker(string name, Action action)
        {
            Worker w = new Worker();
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

        private static string ErrorText(Exception ex)
        {
            return ex == null ? "<null>" : ex.GetType().FullName + ": " + ex.Message;
        }

        private static void Assert(bool condition, string message)
        {
            if (!condition) throw new InvalidOperationException(message);
        }

        // In-process IWorldServiceV1 fake. PollHook runs inside the service
        // Poll call (the native-callback/reentry stand-in) after the call is
        // counted; one-shot behaviour is the caller's delegate's job.
        private sealed class FakeWorldService : IWorldServiceV1
        {
            internal const ulong ModelKeyValue = 0x2222222222222222UL;
            private const ulong OwnerGenerationValue = 424242UL;
            private const ulong RequestIdValue = 77UL;
            private const ulong EntityGenerationValue = 9100UL;
            private const ulong EntityIssuanceValue = 9200UL;

            internal int PollCalls;
            internal int CancelCalls;
            internal Action PollHook;
            internal RequestStateV1 PollReturns = RequestStateV1.Pending;

            public WorldRequestV1 RequestModel(ulong modelKey, uint timeoutMilliseconds)
            {
                throw new InvalidOperationException("unexpected RequestModel");
            }

            public ModelReadinessV1 GetModelReadiness(ulong modelKey)
            {
                return new ModelReadinessV1(modelKey, false, NativeCallStatus.Unsupported);
            }

            public WorldRequestV1 SpawnPed(ulong modelKey, WorldPositionV1 position,
                float headingDegrees, uint timeoutMilliseconds)
            {
                return Snapshot(RequestStateV1.Requested, NativeCallStatus.Ok, false, 0, 0);
            }

            public WorldRequestV1 SpawnVehicle(ulong modelKey, WorldPositionV1 position,
                float headingDegrees, uint timeoutMilliseconds)
            {
                throw new InvalidOperationException("unexpected SpawnVehicle");
            }

            public WorldRequestV1 Poll(ulong ownerGeneration, ulong requestId)
            {
                CheckIdentity(ownerGeneration, requestId, "Poll");
                Interlocked.Increment(ref PollCalls);
                Action hook = PollHook;
                if (hook != null) hook();
                if (PollReturns == RequestStateV1.Ready)
                {
                    return Snapshot(RequestStateV1.Ready, NativeCallStatus.Ok, true,
                        EntityGenerationValue, EntityIssuanceValue);
                }
                return Snapshot(PollReturns, NativeCallStatus.Ok, PollReturns != RequestStateV1.Requested, 0, 0);
            }

            public WorldRequestV1 Cancel(ulong ownerGeneration, ulong requestId)
            {
                CheckIdentity(ownerGeneration, requestId, "Cancel");
                Interlocked.Increment(ref CancelCalls);
                return Snapshot(RequestStateV1.Cancelled, NativeCallStatus.Cancelled, true, 0, 0);
            }

            private static void CheckIdentity(ulong ownerGeneration, ulong requestId, string operation)
            {
                if (ownerGeneration != OwnerGenerationValue || requestId != RequestIdValue)
                {
                    throw new InvalidOperationException(operation + " wrong identity: owner="
                        + ownerGeneration + " request=" + requestId);
                }
            }

            private static WorldRequestV1 Snapshot(RequestStateV1 state, NativeCallStatus status,
                bool mayHaveStarted, ulong entityGeneration, ulong entityIssuance)
            {
                return new WorldRequestV1(RequestIdValue, OwnerGenerationValue, state, status,
                    ModelKeyValue, entityGeneration, entityIssuance, mayHaveStarted);
            }
        }
    }
}
