// Compilation: this file + all Sentinel.Rage\*.cs sources +
// Sentinel.Managed.Bootstrap\GraphicsServiceProxy.cs,
// CheckpointServiceProxy.cs and FacadeServiceProviderProxy.cs sources,
// Contract and PluginApi (x64 exe, C# 5, System.Drawing /
// System.Windows.Forms referenced). Standalone Main: exit 0 only when
// every test passes.
//
// Coverage: fake-absent Unsupported for every Graphics / Drawing /
// Checkpoint entry point; fake success with exact copied payloads and
// the Drawing alias delegating identically; fake refusals (refusal
// status, Fault, unknown status mapped to BadState, raw exception
// propagation) and pre-service validation; the real graphics proxy
// queue (4096/frame overflow, MeasureText, observed resolution,
// scaled marker/rectangle/line/text flush onto a real Bitmap,
// clipped text, camera conversions Unsupported); the real checkpoint
// proxy (no-projector creation Unsupported, 128-record bound, CRUD,
// validation, effects drawn/destroyed only on FlushPostPresent);
// the checkpoint facade over a fake and over the real proxy
// (properties, Exists, IsInRange, IsInDirection, Delete); and a
// bounded concurrency smoke test. No live present pass is claimed:
// every flush is onto a Bitmap graphics object supplied by the test.
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Threading;
using Sentinel.Managed.Contract;

namespace Sentinel.Tests
{
    public static class GraphicsCheckpointTests
    {
        private static int _assertions;

        // ------------------------------------------------------------
        // Fakes. Provider and services marshal by reference, as the
        // host-facing seams require.
        // ------------------------------------------------------------

        private sealed class FakeProvider : MarshalByRefObject, IFacadeServiceProviderV1
        {
            internal IGraphicsServiceV1 GraphicsService;
            internal ICheckpointServiceV1 CheckpointService;

            public override object InitializeLifetimeService()
            {
                return null;
            }

            public object GetService(string interfaceName)
            {
                if (interfaceName == typeof(IGraphicsServiceV1).FullName)
                {
                    return GraphicsService;
                }
                if (interfaceName == typeof(ICheckpointServiceV1).FullName)
                {
                    return CheckpointService;
                }
                return null;
            }
        }

        private sealed class FakeGraphicsService : MarshalByRefObject, IGraphicsServiceV1
        {
            internal NativeCallStatus EnqueueStatus = NativeCallStatus.Ok;
            internal NativeCallStatus MeasureStatus = NativeCallStatus.Ok;
            internal NativeCallStatus ResolutionStatus = NativeCallStatus.Ok;
            internal NativeCallStatus ScreenStatus = NativeCallStatus.Ok;
            internal NativeCallStatus WorldStatus = NativeCallStatus.Ok;
            internal string RefusalReason = "fake graphics refusal";
            internal bool ThrowOnEnqueue;

            internal readonly List<GraphicsTextCommandV1> Texts = new List<GraphicsTextCommandV1>();
            internal readonly List<GraphicsRectangleCommandV1> Rectangles =
                new List<GraphicsRectangleCommandV1>();
            internal readonly List<GraphicsLineCommandV1> Lines = new List<GraphicsLineCommandV1>();
            internal readonly List<GraphicsMarkerCommandV1> Markers =
                new List<GraphicsMarkerCommandV1>();

            internal int MeasureCalls;
            internal int ResolutionCalls;
            internal int ScreenCalls;
            internal int WorldCalls;
            internal int MeasureWidth = 42;
            internal int MeasureHeight = 17;
            internal int ResolutionWidth = 800;
            internal int ResolutionHeight = 600;
            internal float WorldX = 1f;
            internal float WorldY = 2f;
            internal float WorldZ = 3f;
            internal float ScreenOutX = 9f;
            internal float ScreenOutY = 8f;

            public override object InitializeLifetimeService()
            {
                return null;
            }

            private NativeCallStatus EnqueueGate(out string reason)
            {
                if (ThrowOnEnqueue)
                {
                    throw new InvalidOperationException("synthetic graphics fault");
                }
                if (EnqueueStatus != NativeCallStatus.Ok)
                {
                    reason = RefusalReason;
                    return EnqueueStatus;
                }
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus EnqueueText(GraphicsTextCommandV1 command, out string reason)
            {
                NativeCallStatus status = EnqueueGate(out reason);
                if (status == NativeCallStatus.Ok) Texts.Add(command);
                return status;
            }

            public NativeCallStatus EnqueueRectangle(GraphicsRectangleCommandV1 command, out string reason)
            {
                NativeCallStatus status = EnqueueGate(out reason);
                if (status == NativeCallStatus.Ok) Rectangles.Add(command);
                return status;
            }

            public NativeCallStatus EnqueueLine(GraphicsLineCommandV1 command, out string reason)
            {
                NativeCallStatus status = EnqueueGate(out reason);
                if (status == NativeCallStatus.Ok) Lines.Add(command);
                return status;
            }

            public NativeCallStatus EnqueueMarker(GraphicsMarkerCommandV1 command, out string reason)
            {
                NativeCallStatus status = EnqueueGate(out reason);
                if (status == NativeCallStatus.Ok) Markers.Add(command);
                return status;
            }

            public NativeCallStatus MeasureText(string text, string fontName, float fontSize,
                out int width, out int height, out string reason)
            {
                MeasureCalls++;
                width = 0;
                height = 0;
                if (MeasureStatus != NativeCallStatus.Ok)
                {
                    reason = RefusalReason;
                    return MeasureStatus;
                }
                width = MeasureWidth;
                height = MeasureHeight;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus GetResolution(out int width, out int height, out string reason)
            {
                ResolutionCalls++;
                width = 0;
                height = 0;
                if (ResolutionStatus != NativeCallStatus.Ok)
                {
                    reason = RefusalReason;
                    return ResolutionStatus;
                }
                width = ResolutionWidth;
                height = ResolutionHeight;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus ScreenToWorld(float screenX, float screenY,
                out float worldX, out float worldY, out float worldZ, out string reason)
            {
                ScreenCalls++;
                worldX = 0f;
                worldY = 0f;
                worldZ = 0f;
                if (ScreenStatus != NativeCallStatus.Ok)
                {
                    reason = RefusalReason;
                    return ScreenStatus;
                }
                worldX = WorldX;
                worldY = WorldY;
                worldZ = WorldZ;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus WorldToScreen(float worldX, float worldY, float worldZ,
                out float screenX, out float screenY, out string reason)
            {
                WorldCalls++;
                screenX = 0f;
                screenY = 0f;
                if (WorldStatus != NativeCallStatus.Ok)
                {
                    reason = RefusalReason;
                    return WorldStatus;
                }
                screenX = ScreenOutX;
                screenY = ScreenOutY;
                reason = null;
                return NativeCallStatus.Ok;
            }
        }

        private sealed class FakeCheckpointService : MarshalByRefObject, ICheckpointServiceV1
        {
            internal NativeCallStatus CreateStatus = NativeCallStatus.Ok;
            internal NativeCallStatus UpdateStatus = NativeCallStatus.Ok;
            internal NativeCallStatus DeleteStatus = NativeCallStatus.Ok;
            internal NativeCallStatus GetStatus = NativeCallStatus.Ok;
            internal NativeCallStatus ExistsStatus = NativeCallStatus.Ok;
            internal string RefusalReason = "fake checkpoint refusal";
            internal bool ThrowOnCreate;

            internal readonly Dictionary<ulong, CheckpointRecordV1> Records =
                new Dictionary<ulong, CheckpointRecordV1>();
            internal readonly List<CheckpointRecordV1> Created = new List<CheckpointRecordV1>();
            internal readonly List<CheckpointRecordV1> UpdatedRecords = new List<CheckpointRecordV1>();
            internal ulong NextId = 1UL;
            internal int CreateCalls;
            internal int UpdateCalls;
            internal int DeleteCalls;
            internal int GetCalls;
            internal int ExistsCalls;

            // Deterministic interleaving hooks for the mutation-gate tests.
            internal bool BlockNextUpdate;
            private int _blockConsumed;
            internal ManualResetEvent UpdateEntered;
            internal ManualResetEvent UpdateRelease;
            internal Rage.Checkpoint ReenterTarget;
            internal int ReenterMode;
            private bool _reentered;
            internal bool ReentrantThrew;
            internal NativeCallStatus ReentrantStatus;
            internal string ReentrantReason;

            public override object InitializeLifetimeService()
            {
                return null;
            }

            public NativeCallStatus CreateCheckpoint(CheckpointRecordV1 record,
                out ulong checkpointId, out string reason)
            {
                CreateCalls++;
                checkpointId = 0UL;
                if (ThrowOnCreate)
                {
                    throw new InvalidOperationException("synthetic checkpoint fault");
                }
                if (CreateStatus != NativeCallStatus.Ok)
                {
                    reason = RefusalReason;
                    return CreateStatus;
                }
                Created.Add(record);
                ulong assigned = NextId;
                NextId++;
                CheckpointRecordV1 stored = record;
                stored.Id = assigned;
                Records.Add(assigned, stored);
                checkpointId = assigned;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus UpdateCheckpoint(CheckpointRecordV1 record, out string reason)
            {
                UpdateCalls++;
                if (BlockNextUpdate && Interlocked.Exchange(ref _blockConsumed, 1) == 0)
                {
                    if (UpdateEntered != null) UpdateEntered.Set();
                    if (UpdateRelease != null && !UpdateRelease.WaitOne(30000))
                    {
                        throw new InvalidOperationException("synthetic update gate timeout");
                    }
                }
                if (ReenterMode != 0 && !_reentered && ReenterTarget != null)
                {
                    _reentered = true;
                    try
                    {
                        if (ReenterMode == 1)
                        {
                            ReenterTarget.Radius = 42f;
                        }
                        else
                        {
                            ReenterTarget.Delete();
                        }
                    }
                    catch (Rage.Native.NativeCallException ex)
                    {
                        ReentrantThrew = true;
                        ReentrantStatus = ex.Status;
                        ReentrantReason = ex.Data["Reason"] as string;
                    }
                }
                if (UpdateStatus != NativeCallStatus.Ok)
                {
                    reason = RefusalReason;
                    return UpdateStatus;
                }
                if (!Records.ContainsKey(record.Id))
                {
                    reason = "fake checkpoint not found";
                    return NativeCallStatus.NotFound;
                }
                UpdatedRecords.Add(record);
                Records[record.Id] = record;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus DeleteCheckpoint(ulong checkpointId, out string reason)
            {
                DeleteCalls++;
                if (DeleteStatus != NativeCallStatus.Ok)
                {
                    reason = RefusalReason;
                    return DeleteStatus;
                }
                if (!Records.Remove(checkpointId))
                {
                    reason = "fake checkpoint not found";
                    return NativeCallStatus.NotFound;
                }
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus GetCheckpoint(ulong checkpointId,
                out CheckpointRecordV1 record, out string reason)
            {
                GetCalls++;
                record = new CheckpointRecordV1();
                if (GetStatus != NativeCallStatus.Ok)
                {
                    reason = RefusalReason;
                    return GetStatus;
                }
                CheckpointRecordV1 stored;
                if (!Records.TryGetValue(checkpointId, out stored))
                {
                    reason = "fake checkpoint not found";
                    return NativeCallStatus.NotFound;
                }
                record = stored;
                reason = null;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus Exists(ulong checkpointId, out bool exists, out string reason)
            {
                ExistsCalls++;
                exists = false;
                if (ExistsStatus != NativeCallStatus.Ok)
                {
                    reason = RefusalReason;
                    return ExistsStatus;
                }
                exists = Records.ContainsKey(checkpointId);
                reason = null;
                return NativeCallStatus.Ok;
            }
        }

        // ------------------------------------------------------------
        // Projectors for the real checkpoint proxy.
        // ------------------------------------------------------------

        private static bool ProjectCenterReal(CheckpointRecordV1 checkpoint,
            out float screenX, out float screenY, out float screenRadius)
        {
            screenX = 960f;
            screenY = 540f;
            screenRadius = 500f;
            return true;
        }

        private static bool ProjectHidden(CheckpointRecordV1 checkpoint,
            out float screenX, out float screenY, out float screenRadius)
        {
            screenX = 0f;
            screenY = 0f;
            screenRadius = 0f;
            return false;
        }

        private static bool ProjectThrowing(CheckpointRecordV1 checkpoint,
            out float screenX, out float screenY, out float screenRadius)
        {
            throw new InvalidOperationException("synthetic projector fault");
        }

        // ------------------------------------------------------------
        // Main
        // ------------------------------------------------------------

        public static int Main()
        {
            List<KeyValuePair<string, Action>> tests = new List<KeyValuePair<string, Action>>();
            tests.Add(T("FakeAbsentUnsupported", FakeAbsentUnsupported));
            tests.Add(T("FakeGraphicsSuccessAndDrawingAlias", FakeGraphicsSuccessAndDrawingAlias));
            tests.Add(T("FakeGraphicsRefusalsAndValidation", FakeGraphicsRefusalsAndValidation));
            tests.Add(T("RealGraphicsProxyQueueAndFlush", RealGraphicsProxyQueueAndFlush));
            tests.Add(T("RealGraphicsProxyBoundsAndOverflow", RealGraphicsProxyBoundsAndOverflow));
            tests.Add(T("RealGraphicsProxyClipText", RealGraphicsProxyClipText));
            tests.Add(T("RealGraphicsProxyClipIntersectsHostClip", RealGraphicsProxyClipIntersectsHostClip));
            tests.Add(T("RealCheckpointProxyBounds", RealCheckpointProxyBounds));
            tests.Add(T("RealCheckpointProxyFlushLifecycle", RealCheckpointProxyFlushLifecycle));
            tests.Add(T("FakeCheckpointFacadeSuccess", FakeCheckpointFacadeSuccess));
            tests.Add(T("FakeCheckpointRefusals", FakeCheckpointRefusals));
            tests.Add(T("RealCheckpointFacadeIntegration", RealCheckpointFacadeIntegration));
            tests.Add(T("ConcurrentEnqueueAndCreate", ConcurrentEnqueueAndCreate));
            tests.Add(T("ConcurrentCheckpointUpdatesDoNotLoseFields", ConcurrentCheckpointUpdatesDoNotLoseFields));
            tests.Add(T("CheckpointReentrantMutationRejected", CheckpointReentrantMutationRejected));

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
            Console.WriteLine("GraphicsCheckpointTests tests=" + tests.Count
                + " passed=" + (tests.Count - failures) + " failed=" + failures
                + " assertions=" + _assertions);
            return failures == 0 ? 0 : 1;
        }

        // ------------------------------------------------------------
        // Tests
        // ------------------------------------------------------------

        private static void FakeAbsentUnsupported()
        {
            FakeProvider provider = new FakeProvider();
            using (Enter(provider))
            {
                ExpectNative(delegate { Rage.Graphics.DrawText("t", "Arial", 12f, new PointF(1f, 2f), Color.Red); },
                    NativeCallStatus.Unsupported, "absent DrawText");
                ExpectNative(delegate { Rage.Graphics.DrawText("t", "Arial", 12f, new PointF(1f, 2f), Color.Red, new RectangleF(0f, 0f, 9f, 9f)); },
                    NativeCallStatus.Unsupported, "absent DrawText clip");
                ExpectNative(delegate { Rage.Graphics.DrawRectangle(new RectangleF(0f, 0f, 9f, 9f), Color.Red); },
                    NativeCallStatus.Unsupported, "absent DrawRectangle");
                ExpectNative(delegate { Rage.Graphics.DrawLine(new PointF(0f, 0f), new PointF(9f, 9f), Color.Red); },
                    NativeCallStatus.Unsupported, "absent DrawLine");
                ExpectNative(delegate { Rage.Graphics.DrawMarker(new PointF(1f, 1f), Color.Red); },
                    NativeCallStatus.Unsupported, "absent DrawMarker");
                ExpectNative(delegate { GC.KeepAlive(Rage.Graphics.MeasureText("t", "Arial", 12f)); },
                    NativeCallStatus.Unsupported, "absent MeasureText");
                ExpectNative(delegate { GC.KeepAlive(Rage.Graphics.Resolution); },
                    NativeCallStatus.Unsupported, "absent Resolution");
                ExpectNative(delegate { GC.KeepAlive(Rage.Graphics.ScreenToWorld(new PointF(1f, 2f))); },
                    NativeCallStatus.Unsupported, "absent ScreenToWorld");
                ExpectNative(delegate { GC.KeepAlive(Rage.Graphics.WorldToScreen(new Rage.Vector3(1f, 2f, 3f))); },
                    NativeCallStatus.Unsupported, "absent WorldToScreen");
                ExpectNative(delegate { Rage.Drawing.DrawText("t", "Arial", 12f, new PointF(1f, 2f), Color.Red); },
                    NativeCallStatus.Unsupported, "absent Drawing.DrawText alias");
                ExpectNative(delegate { GC.KeepAlive(Rage.Drawing.MeasureText("t", "Arial", 12f)); },
                    NativeCallStatus.Unsupported, "absent Drawing.MeasureText alias");
                ExpectNative(delegate { new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f); },
                    NativeCallStatus.Unsupported, "absent checkpoint creation");
            }
            ExpectNative(delegate { Rage.Graphics.DrawText("t", "Arial", 12f, new PointF(1f, 2f), Color.Red); },
                NativeCallStatus.Unsupported, "unbound DrawText");
            ExpectNative(delegate { new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f); },
                NativeCallStatus.Unsupported, "unbound checkpoint creation");
        }

        private static void FakeGraphicsSuccessAndDrawingAlias()
        {
            FakeGraphicsService fake = new FakeGraphicsService();
            FakeProvider provider = new FakeProvider();
            provider.GraphicsService = fake;
            using (Enter(provider))
            {
                Rage.Graphics.DrawText("Hi", "Arial", 12f, new PointF(10f, 20f), Color.Red);
                Assert(fake.Texts.Count == 1, "DrawText count");
                GraphicsTextCommandV1 text = fake.Texts[0];
                Assert(text.Text == "Hi" && text.FontName == "Arial" && text.FontSize == 12f
                    && text.X == 10f && text.Y == 20f && text.Argb == Color.Red.ToArgb()
                    && !text.HasClip, "DrawText payload");

                Rage.Graphics.DrawText("Clip", "Consolas", 9f, new PointF(3f, 4f), Color.Blue,
                    new RectangleF(1f, 2f, 30f, 40f));
                Assert(fake.Texts.Count == 2, "DrawText clip count");
                text = fake.Texts[1];
                Assert(text.HasClip && text.ClipX == 1f && text.ClipY == 2f
                    && text.ClipWidth == 30f && text.ClipHeight == 40f
                    && text.Argb == Color.Blue.ToArgb(), "DrawText clip payload");

                Rage.Graphics.DrawRectangle(new RectangleF(5f, 6f, 70f, 80f), Color.Green);
                Assert(fake.Rectangles.Count == 1 && fake.Rectangles[0].X == 5f
                    && fake.Rectangles[0].Width == 70f && fake.Rectangles[0].Argb == Color.Green.ToArgb(),
                    "DrawRectangle payload");

                Rage.Graphics.DrawLine(new PointF(0f, 1f), new PointF(2f, 3f), Color.Black);
                Rage.Graphics.DrawLine(new PointF(0f, 1f), new PointF(2f, 3f), Color.Black, 3f);
                Assert(fake.Lines.Count == 2 && fake.Lines[0].Thickness == 1f
                    && fake.Lines[1].Thickness == 3f && fake.Lines[1].X2 == 2f, "DrawLine payloads");

                Rage.Graphics.DrawMarker(new PointF(7f, 8f), Color.Yellow);
                Rage.Graphics.DrawMarker(new PointF(7f, 8f), Color.Yellow, 20f);
                Assert(fake.Markers.Count == 2 && fake.Markers[0].Diameter == 12f
                    && fake.Markers[1].Diameter == 20f, "DrawMarker payloads");

                Size measured = Rage.Graphics.MeasureText("Hi", "Arial", 12f);
                Assert(measured.Width == 42 && measured.Height == 17 && fake.MeasureCalls == 1,
                    "MeasureText result");
                Size resolution = Rage.Graphics.Resolution;
                Assert(resolution.Width == 800 && resolution.Height == 600, "Resolution result");
                Assert(Rage.Graphics.VirtualResolution.Width == 1920
                    && Rage.Graphics.VirtualResolution.Height == 1080, "VirtualResolution");

                // Drawing alias delegates identically to the same service.
                Rage.Drawing.DrawText("alias", "Arial", 12f, new PointF(11f, 22f), Color.Red);
                Assert(fake.Texts.Count == 3 && fake.Texts[2].Text == "alias" && fake.Texts[2].X == 11f,
                    "Drawing.DrawText alias");
                Rage.Drawing.DrawRectangle(new RectangleF(1f, 1f, 2f, 2f), Color.Red);
                Rage.Drawing.DrawLine(new PointF(0f, 0f), new PointF(1f, 1f), Color.Red);
                Rage.Drawing.DrawMarker(new PointF(1f, 1f), Color.Red, 5f);
                Assert(fake.Rectangles.Count == 2 && fake.Lines.Count == 3 && fake.Markers.Count == 3,
                    "Drawing alias shapes");
                Size aliasMeasured = Rage.Drawing.MeasureText("Hi", "Arial", 12f);
                Assert(aliasMeasured.Width == 42 && aliasMeasured.Height == 17 && fake.MeasureCalls == 2,
                    "Drawing.MeasureText alias");
                Assert(Rage.Drawing.Resolution.Width == 800, "Drawing.Resolution alias");
                Rage.Vector3 world = Rage.Drawing.ScreenToWorld(new PointF(9f, 8f));
                Assert(world.X == 1f && world.Y == 2f && world.Z == 3f, "Drawing.ScreenToWorld alias (fake)");

                // A compatible fake camera-looking service is only a fake:
                // the real proxy refusal is covered in the proxy tests.
                PointF screen = Rage.Graphics.WorldToScreen(new Rage.Vector3(1f, 2f, 3f));
                Assert(screen.X == 9f && screen.Y == 8f, "WorldToScreen delegation (fake)");
            }
        }

        private static void FakeGraphicsRefusalsAndValidation()
        {
            FakeGraphicsService fake = new FakeGraphicsService();
            FakeProvider provider = new FakeProvider();
            provider.GraphicsService = fake;
            using (Enter(provider))
            {
                fake.EnqueueStatus = NativeCallStatus.LimitExceeded;
                Rage.Native.NativeCallException ex = ExpectNative(
                    delegate { Rage.Graphics.DrawText("t", "Arial", 12f, new PointF(1f, 2f), Color.Red); },
                    NativeCallStatus.LimitExceeded, "fake queue full refusal");
                Assert((string)ex.Data["Reason"] == "fake graphics refusal", "refusal reason preserved");
                Assert(fake.Texts.Count == 0, "refused text was stored");

                fake.EnqueueStatus = NativeCallStatus.Fault;
                ExpectNative(delegate { Rage.Graphics.DrawRectangle(new RectangleF(0f, 0f, 1f, 1f), Color.Red); },
                    NativeCallStatus.Fault, "fake fault refusal");

                fake.EnqueueStatus = (NativeCallStatus)999;
                Rage.Native.NativeCallException unknownEx = ExpectNative(
                    delegate { Rage.Graphics.DrawMarker(new PointF(1f, 1f), Color.Red); },
                    NativeCallStatus.BadState, "fake unknown status maps to BadState");
                Assert(unknownEx.MayHaveStarted, "unknown response is conservatively MayHaveStarted");
                fake.EnqueueStatus = NativeCallStatus.Ok;

                fake.MeasureStatus = NativeCallStatus.InvalidArgument;
                ExpectNative(delegate { GC.KeepAlive(Rage.Graphics.MeasureText("t", "Arial", 12f)); },
                    NativeCallStatus.InvalidArgument, "fake measure refusal");
                fake.MeasureStatus = NativeCallStatus.Ok;

                fake.ResolutionStatus = NativeCallStatus.Unsupported;
                ExpectNative(delegate { GC.KeepAlive(Rage.Graphics.Resolution); },
                    NativeCallStatus.Unsupported, "fake resolution refusal");
                fake.ResolutionStatus = NativeCallStatus.NotReady;
                ExpectNative(delegate { GC.KeepAlive(Rage.Graphics.Resolution); },
                    NativeCallStatus.NotReady, "fake resolution not yet observed");
                Assert(Rage.Graphics.VirtualResolution.Width == 1920, "virtual resolution while NotReady");
                fake.ResolutionStatus = NativeCallStatus.Ok;
                Assert(Rage.Graphics.Resolution.Width == 800 && Rage.Graphics.Resolution.Height == 600,
                    "fake resolution after observation");

                fake.ScreenStatus = NativeCallStatus.Unsupported;
                ExpectNative(delegate { GC.KeepAlive(Rage.Graphics.ScreenToWorld(new PointF(1f, 2f))); },
                    NativeCallStatus.Unsupported, "fake screen refusal");
                fake.ScreenStatus = NativeCallStatus.Ok;
                fake.WorldStatus = NativeCallStatus.Unsupported;
                ExpectNative(delegate { GC.KeepAlive(Rage.Graphics.WorldToScreen(new Rage.Vector3(1f, 2f, 3f))); },
                    NativeCallStatus.Unsupported, "fake world refusal");
                fake.WorldStatus = NativeCallStatus.Ok;

                fake.ThrowOnEnqueue = true;
                bool raw = false;
                try { Rage.Graphics.DrawLine(new PointF(0f, 0f), new PointF(1f, 1f), Color.Red); }
                catch (Rage.Native.NativeCallException) { raw = false; }
                catch (InvalidOperationException thrown) { raw = thrown.Message == "synthetic graphics fault"; }
                Assert(raw, "throwing graphics service must propagate raw");
                fake.ThrowOnEnqueue = false;

                // Pre-service validation: no fake call is made.
                int textsBefore = fake.Texts.Count;
                ExpectNative(delegate { Rage.Graphics.DrawText(null, "Arial", 12f, new PointF(1f, 2f), Color.Red); },
                    NativeCallStatus.InvalidArgument, "null text validation");
                ExpectNative(delegate { Rage.Graphics.DrawText("t", "Arial", 0f, new PointF(1f, 2f), Color.Red); },
                    NativeCallStatus.InvalidArgument, "zero font size validation");
                ExpectNative(delegate { Rage.Graphics.DrawText("t", "Arial", 12f, new PointF(float.NaN, 2f), Color.Red); },
                    NativeCallStatus.InvalidArgument, "NaN text position validation");
                ExpectNative(delegate { Rage.Graphics.DrawText("t", "Arial", 12f, new PointF(1f, 2f), Color.Red, new RectangleF(0f, 0f, -1f, 1f)); },
                    NativeCallStatus.InvalidArgument, "negative clip validation");
                ExpectNative(delegate { Rage.Graphics.DrawRectangle(new RectangleF(0f, 0f, -1f, 1f), Color.Red); },
                    NativeCallStatus.InvalidArgument, "negative rectangle validation");
                ExpectNative(delegate { Rage.Graphics.DrawLine(new PointF(0f, 0f), new PointF(1f, 1f), Color.Red, 0f); },
                    NativeCallStatus.InvalidArgument, "zero line thickness validation");
                ExpectNative(delegate { Rage.Graphics.DrawMarker(new PointF(1f, 1f), Color.Red, 0f); },
                    NativeCallStatus.InvalidArgument, "zero marker diameter validation");
                ExpectNative(delegate { GC.KeepAlive(Rage.Graphics.MeasureText("t", "", 12f)); },
                    NativeCallStatus.InvalidArgument, "empty font validation");
                Assert(fake.Texts.Count == textsBefore, "validation reached the fake service");
            }
        }

        private static void RealGraphicsProxyQueueAndFlush()
        {
            Sentinel.Managed.Bootstrap.GraphicsServiceProxy proxy =
                new Sentinel.Managed.Bootstrap.GraphicsServiceProxy();
            string reason;
            int width;
            int height;
            Assert(proxy.GetResolution(out width, out height, out reason) == NativeCallStatus.NotReady
                && width == 0 && height == 0
                && reason == "No host resolution has been observed yet; FlushPostPresent has not supplied an actual host size.",
                "resolution is NotReady before any flush observes a host size");
            Assert(Rage.Graphics.VirtualResolution.Width == 1920
                && Rage.Graphics.VirtualResolution.Height == 1080, "virtual resolution stays available");

            Assert(proxy.EnqueueMarker(new GraphicsMarkerCommandV1(960f, 540f, 100f, Color.Red.ToArgb()),
                out reason) == NativeCallStatus.Ok && reason == null, "enqueue marker");
            Assert(proxy.EnqueueRectangle(new GraphicsRectangleCommandV1(100f, 100f, 200f, 100f, Color.Green.ToArgb()),
                out reason) == NativeCallStatus.Ok, "enqueue rectangle");
            Assert(proxy.EnqueueLine(new GraphicsLineCommandV1(0f, 900f, 1920f, 900f, 20f, Color.Blue.ToArgb()),
                out reason) == NativeCallStatus.Ok, "enqueue line");
            Assert(proxy.EnqueueText(new GraphicsTextCommandV1("Hello", "Arial", 100f, 1000f, 100f, Color.Black.ToArgb()),
                out reason) == NativeCallStatus.Ok, "enqueue text");
            Assert(proxy.QueuedCount == 4, "queued count before flush");

            bool nullThrew = false;
            try { proxy.FlushPostPresent(null, new Size(192, 108)); }
            catch (ArgumentNullException) { nullThrew = true; }
            Assert(nullThrew, "flush null target must throw");
            Assert(proxy.QueuedCount == 4, "failed flush must not drain the queue");

            using (Bitmap bmp = new Bitmap(192, 108))
            {
                using (Graphics g = Graphics.FromImage(bmp))
                {
                    g.Clear(Color.White);
                    Assert(proxy.FlushPostPresent(g, new Size(192, 108)) == 4, "flush draws queued items");
                }
                Assert(PixelArgb(bmp, 96, 54) == Color.Red.ToArgb(), "scaled marker centre pixel");
                Assert(PixelArgb(bmp, 20, 15) == Color.Green.ToArgb(), "scaled rectangle pixel");
                Assert(PixelArgb(bmp, 35, 15) == Color.White.ToArgb(), "outside rectangle stays background");
                Assert(PixelArgb(bmp, 96, 89) == Color.Blue.ToArgb()
                    || PixelArgb(bmp, 96, 90) == Color.Blue.ToArgb()
                    || PixelArgb(bmp, 96, 91) == Color.Blue.ToArgb(), "scaled line pixel");
                Assert(CountNonBackground(bmp, Color.White, 95, 5, 80, 40) > 0, "scaled text ink on canvas");
            }
            Assert(proxy.QueuedCount == 0 && proxy.TotalDrawnCount == 4, "queue drained by flush");
            Assert(proxy.GetResolution(out width, out height, out reason) == NativeCallStatus.Ok
                && width == 192 && height == 108, "observed resolution updated by flush");
            using (Bitmap bmp = new Bitmap(8, 8))
            using (Graphics g = Graphics.FromImage(bmp))
            {
                Assert(proxy.FlushPostPresent(g, new Size(8, 8)) == 0, "empty flush draws nothing");
            }

            // MeasureText via the real proxy (TextRenderer).
            int measuredWidth;
            int measuredHeight;
            Assert(proxy.MeasureText("Hello", "Arial", 12f, out measuredWidth, out measuredHeight, out reason)
                == NativeCallStatus.Ok && measuredWidth > 0 && measuredHeight > 0, "real MeasureText");

            // Camera conversions are precise Unsupported on the real proxy.
            float wx;
            float wy;
            float wz;
            Assert(proxy.ScreenToWorld(1f, 2f, out wx, out wy, out wz, out reason) == NativeCallStatus.Unsupported
                && reason != null && wx == 0f && wy == 0f && wz == 0f, "real ScreenToWorld unsupported");
            float sx;
            float sy;
            Assert(proxy.WorldToScreen(1f, 2f, 3f, out sx, out sy, out reason) == NativeCallStatus.Unsupported
                && reason != null && sx == 0f && sy == 0f, "real WorldToScreen unsupported");

            // Facade over the real proxy: queue through Rage.Graphics and
            // the Drawing alias, flush on the proxy, observe resolution.
            Sentinel.Managed.Bootstrap.GraphicsServiceProxy facadeProxy =
                new Sentinel.Managed.Bootstrap.GraphicsServiceProxy();
            FakeProvider provider = new FakeProvider();
            provider.GraphicsService = facadeProxy;
            using (Enter(provider))
            {
                Rage.Graphics.DrawMarker(new PointF(960f, 540f), Color.Red, 100f);
                Rage.Drawing.DrawRectangle(new RectangleF(100f, 100f, 200f, 100f), Color.Green);
                Assert(facadeProxy.QueuedCount == 2, "facade queue count over real proxy");
                ExpectNative(delegate { GC.KeepAlive(Rage.Graphics.Resolution); },
                    NativeCallStatus.NotReady, "facade resolution before any flush observation");
                Assert(Rage.Graphics.VirtualResolution.Width == 1920
                    && Rage.Graphics.VirtualResolution.Height == 1080,
                    "facade virtual resolution before observation");
                using (Bitmap bmp = new Bitmap(192, 108))
                using (Graphics g = Graphics.FromImage(bmp))
                {
                    g.Clear(Color.White);
                    Assert(facadeProxy.FlushPostPresent(g, new Size(192, 108)) == 2, "facade flush");
                }
                Assert(Rage.Graphics.Resolution.Width == 192 && Rage.Graphics.Resolution.Height == 108,
                    "facade resolution after flush");
                Size measured = Rage.Graphics.MeasureText("Hello", "Arial", 12f);
                Assert(measured.Width > 0 && measured.Height > 0, "facade MeasureText over real proxy");
                ExpectNative(delegate { GC.KeepAlive(Rage.Graphics.ScreenToWorld(new PointF(1f, 2f))); },
                    NativeCallStatus.Unsupported, "facade ScreenToWorld over real proxy");
                ExpectNative(delegate { GC.KeepAlive(Rage.Graphics.WorldToScreen(new Rage.Vector3(1f, 2f, 3f))); },
                    NativeCallStatus.Unsupported, "facade WorldToScreen over real proxy");
            }
        }

        private static void RealGraphicsProxyBoundsAndOverflow()
        {
            Sentinel.Managed.Bootstrap.GraphicsServiceProxy proxy =
                new Sentinel.Managed.Bootstrap.GraphicsServiceProxy();
            string reason;

            Assert(proxy.EnqueueText(new GraphicsTextCommandV1(null, "Arial", 12f, 0f, 0f, 0),
                out reason) == NativeCallStatus.InvalidArgument && reason != null, "null text refused");
            Assert(proxy.EnqueueText(new GraphicsTextCommandV1("t", "Arial", 0f, 0f, 0f, 0),
                out reason) == NativeCallStatus.InvalidArgument, "zero font refused");
            Assert(proxy.EnqueueMarker(new GraphicsMarkerCommandV1(float.NaN, 0f, 10f, 0),
                out reason) == NativeCallStatus.InvalidArgument, "NaN marker refused");
            Assert(proxy.EnqueueRectangle(new GraphicsRectangleCommandV1(0f, 0f, -1f, 1f, 0),
                out reason) == NativeCallStatus.InvalidArgument, "negative rectangle refused");
            Assert(proxy.EnqueueLine(new GraphicsLineCommandV1(0f, 0f, 1f, 1f, 0f, 0),
                out reason) == NativeCallStatus.InvalidArgument, "zero thickness refused");
            Assert(proxy.QueuedCount == 0, "refused items were not queued");

            int mw;
            int mh;
            Assert(proxy.MeasureText(null, "Arial", 12f, out mw, out mh, out reason)
                == NativeCallStatus.InvalidArgument && mw == 0 && mh == 0, "null measure refused");
            float wx;
            float wy;
            float wz;
            Assert(proxy.ScreenToWorld(float.NaN, 0f, out wx, out wy, out wz, out reason)
                == NativeCallStatus.InvalidArgument, "NaN screen refused before Unsupported");

            for (int i = 0; i < GraphicsContractV1.MaximumQueueItemsPerFrame; i++)
            {
                NativeCallStatus status = proxy.EnqueueMarker(
                    new GraphicsMarkerCommandV1(10f, 10f, 5f, Color.Red.ToArgb()), out reason);
                Assert(status == NativeCallStatus.Ok, "queue accepts item " + i);
            }
            Assert(proxy.QueuedCount == 4096, "queue at capacity");
            Assert(proxy.EnqueueMarker(new GraphicsMarkerCommandV1(10f, 10f, 5f, Color.Red.ToArgb()),
                out reason) == NativeCallStatus.LimitExceeded && reason != null, "4097th item refused");
            Assert(proxy.QueuedCount == 4096, "refused overflow item not queued");

            using (Bitmap bmp = new Bitmap(64, 64))
            using (Graphics g = Graphics.FromImage(bmp))
            {
                g.Clear(Color.White);
                Assert(proxy.FlushPostPresent(g, new Size(64, 64)) == 4096, "full frame flushes 4096");
            }
            Assert(proxy.QueuedCount == 0, "queue emptied by full flush");
        }

        private static void RealGraphicsProxyClipText()
        {
            Sentinel.Managed.Bootstrap.GraphicsServiceProxy proxy =
                new Sentinel.Managed.Bootstrap.GraphicsServiceProxy();
            string reason;
            // Virtual clip (0,0,200,60) maps to screen (0,0,100,30) at 960x540.
            Assert(proxy.EnqueueText(new GraphicsTextCommandV1("WWWWWWWWWW", "Arial", 32f,
                0f, 0f, Color.Black.ToArgb(), true, 0f, 0f, 200f, 60f),
                out reason) == NativeCallStatus.Ok, "enqueue clipped text");
            using (Bitmap bmp = new Bitmap(960, 540))
            {
                using (Graphics g = Graphics.FromImage(bmp))
                {
                    g.Clear(Color.White);
                    Assert(proxy.FlushPostPresent(g, new Size(960, 540)) == 1, "clipped text flush");
                }
                Assert(CountNonBackground(bmp, Color.White, 0, 0, 100, 30) > 0, "ink inside clip");
                Assert(CountNonBackground(bmp, Color.White, 110, 0, 200, 40) == 0, "no ink outside clip");
            }
        }

        private static void RealGraphicsProxyClipIntersectsHostClip()
        {
            Sentinel.Managed.Bootstrap.GraphicsServiceProxy proxy =
                new Sentinel.Managed.Bootstrap.GraphicsServiceProxy();
            string reason;
            // Item clip covers the whole virtual canvas; the host clip
            // installed before the flush covers only the left 120
            // device pixels. Intersect must keep ink inside the host
            // clip (Replace would widen it and ink past x=120).
            Assert(proxy.EnqueueText(new GraphicsTextCommandV1("WWWWWWWWWWWWWW", "Arial", 32f,
                0f, 0f, Color.Black.ToArgb(), true, 0f, 0f, 1920f, 1080f),
                out reason) == NativeCallStatus.Ok, "enqueue full-canvas clipped text");
            using (Bitmap bmp = new Bitmap(960, 540))
            {
                using (Graphics g = Graphics.FromImage(bmp))
                {
                    g.Clear(Color.White);
                    g.SetClip(new RectangleF(0f, 0f, 120f, 540f));
                    Assert(proxy.FlushPostPresent(g, new Size(960, 540)) == 1, "intersect clip flush");
                }
                Assert(CountNonBackground(bmp, Color.White, 0, 0, 110, 40) > 0, "ink inside host clip");
                Assert(CountNonBackground(bmp, Color.White, 130, 0, 300, 40) == 0,
                    "no ink widened beyond host clip");
            }
        }

        private static CheckpointRecordV1 ValidRecord(float radius)
        {
            return new CheckpointRecordV1(1f, 2f, 3f, radius, Color.Red.ToArgb(),
                0f, 1f, 0f, "cp");
        }

        private static void RealCheckpointProxyBounds()
        {
            string reason;
            ulong id;

            Sentinel.Managed.Bootstrap.CheckpointServiceProxy noProjector =
                new Sentinel.Managed.Bootstrap.CheckpointServiceProxy();
            Assert(!noProjector.HasProjector, "no projector installed");
            Assert(noProjector.CreateCheckpoint(ValidRecord(5f), out id, out reason)
                == NativeCallStatus.Unsupported && reason != null && id == 0UL,
                "creation without projector refused, not faked");
            Assert(noProjector.RecordCount == 0, "refused creation stored nothing");

            Sentinel.Managed.Bootstrap.CheckpointServiceProxy proxy =
                new Sentinel.Managed.Bootstrap.CheckpointServiceProxy(
                    new Sentinel.Managed.Bootstrap.CheckpointProjector(ProjectCenterReal));
            Assert(proxy.HasProjector, "projector installed");

            CheckpointRecordV1 preset = ValidRecord(5f);
            preset.Id = 9UL;
            Assert(proxy.CreateCheckpoint(preset, out id, out reason)
                == NativeCallStatus.InvalidArgument && id == 0UL, "preset id refused");
            Assert(proxy.CreateCheckpoint(ValidRecord(0f), out id, out reason)
                == NativeCallStatus.InvalidArgument, "zero radius refused");
            CheckpointRecordV1 nan = ValidRecord(5f);
            nan.PositionX = float.NaN;
            Assert(proxy.CreateCheckpoint(nan, out id, out reason)
                == NativeCallStatus.InvalidArgument, "NaN position refused");
            CheckpointRecordV1 zeroDirection = ValidRecord(5f);
            zeroDirection.DirectionX = 0f;
            zeroDirection.DirectionY = 0f;
            zeroDirection.DirectionZ = 0f;
            Assert(proxy.CreateCheckpoint(zeroDirection, out id, out reason)
                == NativeCallStatus.InvalidArgument, "zero direction refused");
            CheckpointRecordV1 longName = ValidRecord(5f);
            longName.Name = new string('x', CheckpointContractV1.MaximumNameLength + 1);
            Assert(proxy.CreateCheckpoint(longName, out id, out reason)
                == NativeCallStatus.InvalidArgument, "overlong name refused");
            Assert(proxy.RecordCount == 0, "invalid creations stored nothing");

            Assert(proxy.CreateCheckpoint(ValidRecord(5f), out id, out reason)
                == NativeCallStatus.Ok && id == 1UL && reason == null, "first create assigns id 1");
            CheckpointRecordV1 fetched;
            Assert(proxy.GetCheckpoint(1UL, out fetched, out reason) == NativeCallStatus.Ok
                && fetched.Id == 1UL && fetched.PositionX == 1f && fetched.Radius == 5f
                && fetched.Argb == Color.Red.ToArgb() && fetched.Name == "cp", "get created record");
            bool exists;
            Assert(proxy.Exists(1UL, out exists, out reason) == NativeCallStatus.Ok && exists,
                "exists for accepted registration");
            Assert(proxy.Exists(999UL, out exists, out reason) == NativeCallStatus.Ok && !exists,
                "exists false for missing record");
            Assert(proxy.Exists(0UL, out exists, out reason) == NativeCallStatus.InvalidArgument && !exists,
                "exists zero id refused");
            Assert(proxy.GetCheckpoint(999UL, out fetched, out reason) == NativeCallStatus.NotFound,
                "get missing is NotFound");

            CheckpointRecordV1 missing = ValidRecord(5f);
            missing.Id = 999UL;
            Assert(proxy.UpdateCheckpoint(missing, out reason) == NativeCallStatus.NotFound,
                "update missing is NotFound");
            Assert(proxy.DeleteCheckpoint(999UL, out reason) == NativeCallStatus.NotFound,
                "delete missing is NotFound");

            CheckpointRecordV1 updated = ValidRecord(7f);
            updated.Id = 1UL;
            updated.Name = "moved";
            Assert(proxy.UpdateCheckpoint(updated, out reason) == NativeCallStatus.Ok, "update accepted registration");
            Assert(proxy.GetCheckpoint(1UL, out fetched, out reason) == NativeCallStatus.Ok
                && fetched.Radius == 7f && fetched.Name == "moved", "update visible in store");

            for (int i = 1; i < CheckpointContractV1.MaximumRecords; i++)
            {
                ulong createdId;
                Assert(proxy.CreateCheckpoint(ValidRecord(1f), out createdId, out reason)
                    == NativeCallStatus.Ok, "fill record " + i);
                Assert(createdId == (ulong)(i + 1), "sequential id " + createdId);
            }
            Assert(proxy.RecordCount == 128, "record store at capacity");
            Assert(proxy.CreateCheckpoint(ValidRecord(1f), out id, out reason)
                == NativeCallStatus.LimitExceeded && reason != null && id == 0UL, "129th record refused");
            Assert(proxy.RecordCount == 128, "refused 129th not stored");

            Assert(proxy.DeleteCheckpoint(1UL, out reason) == NativeCallStatus.Ok, "delete accepted registration");
            Assert(proxy.Exists(1UL, out exists, out reason) == NativeCallStatus.Ok && !exists,
                "deleted record no longer exists");
            Assert(proxy.RecordCount == 127, "count after delete");
        }

        private static void RealCheckpointProxyFlushLifecycle()
        {
            string reason;
            ulong id;
            Sentinel.Managed.Bootstrap.CheckpointServiceProxy proxy =
                new Sentinel.Managed.Bootstrap.CheckpointServiceProxy(
                    new Sentinel.Managed.Bootstrap.CheckpointProjector(ProjectCenterReal));

            using (Bitmap bmp = new Bitmap(192, 108))
            {
                using (Graphics g = Graphics.FromImage(bmp))
                {
                    g.Clear(Color.White);
                    Assert(proxy.FlushPostPresent(g, new Size(192, 108)) == 0, "flush with no records");
                }
                CheckpointRecordV1 record = ValidRecord(10f);
                record.Argb = Color.Blue.ToArgb();
                Assert(proxy.CreateCheckpoint(record, out id, out reason) == NativeCallStatus.Ok,
                    "create for flush lifecycle");
                Assert(PixelArgb(bmp, 96, 54) == Color.White.ToArgb(),
                    "creation alone draws nothing");
                using (Graphics g = Graphics.FromImage(bmp))
                {
                    g.Clear(Color.White);
                    Assert(proxy.FlushPostPresent(g, new Size(192, 108)) == 1, "flush draws accepted checkpoint");
                }
                Assert(PixelArgb(bmp, 96, 54) == Color.Blue.ToArgb(), "checkpoint centre pixel after flush");

                Assert(proxy.DeleteCheckpoint(id, out reason) == NativeCallStatus.Ok, "delete for flush lifecycle");
                using (Graphics g = Graphics.FromImage(bmp))
                {
                    g.Clear(Color.White);
                    Assert(proxy.FlushPostPresent(g, new Size(192, 108)) == 0, "flush after delete draws nothing");
                }
                Assert(PixelArgb(bmp, 96, 54) == Color.White.ToArgb(), "deleted checkpoint not drawn");
            }

            Sentinel.Managed.Bootstrap.CheckpointServiceProxy hidden =
                new Sentinel.Managed.Bootstrap.CheckpointServiceProxy(
                    new Sentinel.Managed.Bootstrap.CheckpointProjector(ProjectHidden));
            Assert(hidden.CreateCheckpoint(ValidRecord(10f), out id, out reason) == NativeCallStatus.Ok,
                "hidden-projector creation");
            using (Bitmap bmp = new Bitmap(192, 108))
            using (Graphics g = Graphics.FromImage(bmp))
            {
                g.Clear(Color.White);
                Assert(hidden.FlushPostPresent(g, new Size(192, 108)) == 0, "hidden projector draws nothing");
            }

            Sentinel.Managed.Bootstrap.CheckpointServiceProxy throwing =
                new Sentinel.Managed.Bootstrap.CheckpointServiceProxy(
                    new Sentinel.Managed.Bootstrap.CheckpointProjector(ProjectThrowing));
            Assert(throwing.CreateCheckpoint(ValidRecord(10f), out id, out reason) == NativeCallStatus.Ok,
                "throwing-projector creation");
            using (Bitmap bmp = new Bitmap(192, 108))
            using (Graphics g = Graphics.FromImage(bmp))
            {
                g.Clear(Color.White);
                Assert(throwing.FlushPostPresent(g, new Size(192, 108)) == 0,
                    "throwing projector record skipped, flush survives");
            }

            bool rangeThrew = false;
            try { proxy.FlushPostPresent(null, new Size(192, 108)); }
            catch (ArgumentNullException) { rangeThrew = true; }
            Assert(rangeThrew, "checkpoint flush null target throws");
        }

        private static void FakeCheckpointFacadeSuccess()
        {
            FakeCheckpointService fake = new FakeCheckpointService();
            fake.NextId = 77UL;
            FakeProvider provider = new FakeProvider();
            provider.CheckpointService = fake;
            using (Enter(provider))
            {
                Rage.Checkpoint cp = new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f);
                Assert(cp.Id == 77UL, "host-assigned id captured");
                Assert(fake.CreateCalls == 1 && fake.Created.Count == 1, "create called once");
                CheckpointRecordV1 created = fake.Created[0];
                Assert(created.Id == 0UL && created.PositionX == 1f && created.Radius == 4f
                    && created.Argb == Color.Red.ToArgb()
                    && created.DirectionZ == 1f && created.Name == string.Empty, "create payload defaults");
                Assert(cp.Position.X == 1f && cp.Radius == 4f && cp.Color.ToArgb() == Color.Red.ToArgb()
                    && cp.Direction.Z == 1f && cp.Name == string.Empty, "local snapshot defaults");
                Assert(cp.Exists(), "exists through fake");
                Assert(fake.Records.ContainsKey(77UL), "fake store holds record");

                cp.Position = new Rage.Vector3(10f, 20f, 30f);
                Assert(fake.UpdateCalls == 1 && fake.Records[77UL].PositionX == 10f
                    && cp.Position.Y == 20f, "Position update through service");
                cp.Radius = 9f;
                Assert(fake.Records[77UL].Radius == 9f && cp.Radius == 9f, "Radius update");
                cp.Color = Color.Blue;
                Assert(fake.Records[77UL].Argb == Color.Blue.ToArgb()
                    && cp.Color.ToArgb() == Color.Blue.ToArgb(), "Color update");
                cp.Direction = new Rage.Vector3(1f, 0f, 0f);
                Assert(fake.Records[77UL].DirectionX == 1f && cp.Direction.X == 1f, "Direction update");
                cp.Name = "alpha";
                Assert(fake.Records[77UL].Name == "alpha" && cp.Name == "alpha", "Name update");

                Assert(cp.IsInRange(new Rage.Vector3(10f, 20f, 30f)), "centre in range");
                Assert(cp.IsInRange(new Rage.Vector3(19f, 20f, 30f)), "edge in range");
                Assert(!cp.IsInRange(new Rage.Vector3(20f, 20f, 30f)), "outside range");
                Assert(cp.IsInDirection(new Rage.Vector3(20f, 20f, 30f)), "along direction");
                Assert(!cp.IsInDirection(new Rage.Vector3(0f, 20f, 30f)), "against direction");
                Assert(!cp.IsInDirection(new Rage.Vector3(10f, 20f, 30f)), "centre not in direction");

                cp.Delete();
                Assert(fake.DeleteCalls == 1 && !cp.Exists(), "delete through service");
                Assert(!cp.IsInRange(new Rage.Vector3(10f, 20f, 30f)), "deleted not in range");
                Assert(!cp.IsInDirection(new Rage.Vector3(20f, 20f, 30f)), "deleted not in direction");
                ExpectNative(delegate { cp.Delete(); }, NativeCallStatus.NotFound, "second delete");
                Assert(fake.DeleteCalls == 1, "second delete did not reach service");
                int updatesBefore = fake.UpdateCalls;
                ExpectNative(delegate { cp.Position = new Rage.Vector3(0f, 0f, 0f); },
                    NativeCallStatus.NotFound, "update after delete");
                Assert(fake.UpdateCalls == updatesBefore, "update after delete did not reach service");
            }
        }

        private static void FakeCheckpointRefusals()
        {
            FakeCheckpointService fake = new FakeCheckpointService();
            FakeProvider provider = new FakeProvider();
            provider.CheckpointService = fake;
            using (Enter(provider))
            {
                fake.CreateStatus = NativeCallStatus.LimitExceeded;
                Rage.Native.NativeCallException ex = ExpectNative(
                    delegate { new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f); },
                    NativeCallStatus.LimitExceeded, "fake create limit refusal");
                Assert((string)ex.Data["Reason"] == "fake checkpoint refusal", "create reason preserved");
                Assert(fake.Records.Count == 0, "refused creation stored nothing in fake");

                fake.CreateStatus = NativeCallStatus.Fault;
                ExpectNative(delegate { new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f); },
                    NativeCallStatus.Fault, "fake create fault");
                fake.CreateStatus = (NativeCallStatus)999;
                Rage.Native.NativeCallException unknownCreateEx = ExpectNative(
                    delegate { new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f); },
                    NativeCallStatus.BadState, "fake create unknown status");
                Assert(unknownCreateEx.MayHaveStarted, "unknown create response is conservatively MayHaveStarted");
                fake.CreateStatus = NativeCallStatus.Ok;

                fake.ThrowOnCreate = true;
                bool raw = false;
                try { new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f); }
                catch (Rage.Native.NativeCallException) { raw = false; }
                catch (InvalidOperationException thrown) { raw = thrown.Message == "synthetic checkpoint fault"; }
                Assert(raw, "throwing checkpoint service must propagate raw");
                fake.ThrowOnCreate = false;

                int createsBefore = fake.CreateCalls;
                ExpectNative(delegate { new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 0f); },
                    NativeCallStatus.InvalidArgument, "zero radius validation");
                ExpectNative(delegate { new Rage.Checkpoint(new Rage.Vector3(float.NaN, 2f, 3f), 4f); },
                    NativeCallStatus.InvalidArgument, "NaN position validation");
                ExpectNative(delegate
                {
                    new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f, Color.Red,
                        new Rage.Vector3(0f, 0f, 0f), "");
                }, NativeCallStatus.InvalidArgument, "zero direction validation");
                ExpectNative(delegate
                {
                    new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f, Color.Red,
                        new Rage.Vector3(0f, 0f, 1f), new string('x', CheckpointContractV1.MaximumNameLength + 1));
                }, NativeCallStatus.InvalidArgument, "overlong name validation");
                Assert(fake.CreateCalls == createsBefore, "validation reached the fake service");

                // Update refusals surface on setters without committing locally.
                Rage.Checkpoint cp = new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f);
                fake.UpdateStatus = NativeCallStatus.BadState;
                ExpectNative(delegate { cp.Radius = 8f; }, NativeCallStatus.BadState, "fake update refusal");
                Assert(cp.Radius == 4f, "refused update did not commit locally");
                fake.UpdateStatus = NativeCallStatus.Ok;

                fake.ExistsStatus = NativeCallStatus.Fault;
                ExpectNative(delegate { GC.KeepAlive(cp.Exists()); }, NativeCallStatus.Fault, "fake exists refusal");
                fake.ExistsStatus = NativeCallStatus.Ok;
                Assert(cp.Exists(), "exists after refusal cleared");

                fake.DeleteStatus = NativeCallStatus.BadState;
                ExpectNative(delegate { cp.Delete(); }, NativeCallStatus.BadState, "fake delete refusal");
                Assert(cp.Exists(), "refused delete leaves checkpoint existing");
                fake.DeleteStatus = NativeCallStatus.Ok;
                cp.Delete();
                Assert(!cp.Exists(), "delete after refusal cleared");
            }
        }

        private static void RealCheckpointFacadeIntegration()
        {
            string reason;
            Sentinel.Managed.Bootstrap.CheckpointServiceProxy proxy =
                new Sentinel.Managed.Bootstrap.CheckpointServiceProxy(
                    new Sentinel.Managed.Bootstrap.CheckpointProjector(ProjectCenterReal));
            FakeProvider provider = new FakeProvider();
            provider.CheckpointService = proxy;
            using (Enter(provider))
            {
                Rage.Checkpoint cp = new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 5f,
                    Color.Lime, new Rage.Vector3(0f, 1f, 0f), "target");
                Assert(cp.Exists() && proxy.RecordCount == 1, "facade creation over real proxy");
                CheckpointRecordV1 stored;
                Assert(proxy.GetCheckpoint(cp.Id, out stored, out reason) == NativeCallStatus.Ok
                    && stored.PositionY == 2f && stored.Argb == Color.Lime.ToArgb()
                    && stored.DirectionY == 1f && stored.Name == "target", "real store fields");
                cp.Radius = 7f;
                cp.Name = "moved";
                Assert(proxy.GetCheckpoint(cp.Id, out stored, out reason) == NativeCallStatus.Ok
                    && stored.Radius == 7f && stored.Name == "moved", "real store after updates");
                Assert(cp.IsInRange(new Rage.Vector3(1f, 9f, 3f)), "real IsInRange");
                Assert(!cp.IsInRange(new Rage.Vector3(1f, 11f, 3f)), "real IsInRange outside");
                Assert(cp.IsInDirection(new Rage.Vector3(1f, 5f, 3f)), "real IsInDirection");
                Assert(!cp.IsInDirection(new Rage.Vector3(1f, 0f, 3f)), "real IsInDirection against");
                cp.Delete();
                Assert(!cp.Exists() && proxy.RecordCount == 0, "real delete");
            }

            // No projector installed on the real proxy: facade creation is
            // precise Unsupported and stores nothing.
            Sentinel.Managed.Bootstrap.CheckpointServiceProxy noProjector =
                new Sentinel.Managed.Bootstrap.CheckpointServiceProxy();
            FakeProvider noProjectorProvider = new FakeProvider();
            noProjectorProvider.CheckpointService = noProjector;
            using (Enter(noProjectorProvider))
            {
                ExpectNative(delegate { new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f); },
                    NativeCallStatus.Unsupported, "facade creation without projector");
                Assert(noProjector.RecordCount == 0, "no-projector facade creation stored nothing");
            }

            // 128 bound through the facade itself.
            Sentinel.Managed.Bootstrap.CheckpointServiceProxy full =
                new Sentinel.Managed.Bootstrap.CheckpointServiceProxy(
                    new Sentinel.Managed.Bootstrap.CheckpointProjector(ProjectCenterReal));
            FakeProvider fullProvider = new FakeProvider();
            fullProvider.CheckpointService = full;
            using (Enter(fullProvider))
            {
                List<Rage.Checkpoint> all = new List<Rage.Checkpoint>();
                for (int i = 0; i < CheckpointContractV1.MaximumRecords; i++)
                {
                    all.Add(new Rage.Checkpoint(new Rage.Vector3((float)i, 0f, 0f), 1f));
                }
                Assert(full.RecordCount == 128, "facade filled the store");
                ExpectNative(delegate { new Rage.Checkpoint(new Rage.Vector3(0f, 0f, 0f), 1f); },
                    NativeCallStatus.LimitExceeded, "facade 129th checkpoint refused");
                for (int i = 0; i < all.Count; i++)
                {
                    all[i].Delete();
                }
                Assert(full.RecordCount == 0, "facade cleanup empties the store");
            }
        }

        private static void ConcurrentEnqueueAndCreate()
        {
            Sentinel.Managed.Bootstrap.GraphicsServiceProxy graphics =
                new Sentinel.Managed.Bootstrap.GraphicsServiceProxy();
            int[] graphicsErrors = new int[1];
            Thread[] graphicsThreads = new Thread[4];
            for (int t = 0; t < graphicsThreads.Length; t++)
            {
                int threadIndex = t;
                graphicsThreads[t] = new Thread(delegate()
                {
                    for (int i = 0; i < 250; i++)
                    {
                        string reason;
                        NativeCallStatus status = graphics.EnqueueMarker(
                            new GraphicsMarkerCommandV1((float)(threadIndex * 250 + i), 10f, 5f,
                                Color.Red.ToArgb()), out reason);
                        if (status != NativeCallStatus.Ok)
                        {
                            Interlocked.Increment(ref graphicsErrors[0]);
                        }
                    }
                });
            }
            for (int t = 0; t < graphicsThreads.Length; t++) graphicsThreads[t].Start();
            for (int t = 0; t < graphicsThreads.Length; t++) graphicsThreads[t].Join();
            Assert(graphicsErrors[0] == 0, "concurrent enqueues all accepted");
            Assert(graphics.QueuedCount == 1000, "concurrent enqueue count");

            Sentinel.Managed.Bootstrap.CheckpointServiceProxy checkpoints =
                new Sentinel.Managed.Bootstrap.CheckpointServiceProxy(
                    new Sentinel.Managed.Bootstrap.CheckpointProjector(ProjectCenterReal));
            ulong[] ids = new ulong[100];
            int[] checkpointErrors = new int[1];
            Thread[] checkpointThreads = new Thread[4];
            for (int t = 0; t < checkpointThreads.Length; t++)
            {
                int threadIndex = t;
                checkpointThreads[t] = new Thread(delegate()
                {
                    for (int i = 0; i < 25; i++)
                    {
                        ulong createdId;
                        string reason;
                        NativeCallStatus status = checkpoints.CreateCheckpoint(
                            ValidRecord(1f), out createdId, out reason);
                        if (status != NativeCallStatus.Ok || createdId == 0UL)
                        {
                            Interlocked.Increment(ref checkpointErrors[0]);
                        }
                        else
                        {
                            ids[threadIndex * 25 + i] = createdId;
                        }
                    }
                });
            }
            for (int t = 0; t < checkpointThreads.Length; t++) checkpointThreads[t].Start();
            for (int t = 0; t < checkpointThreads.Length; t++) checkpointThreads[t].Join();
            Assert(checkpointErrors[0] == 0, "concurrent creates all accepted");
            Assert(checkpoints.RecordCount == 100, "concurrent create count");
            HashSet<ulong> distinct = new HashSet<ulong>(ids);
            Assert(distinct.Count == 100 && !distinct.Contains(0UL), "concurrent ids distinct");
        }

        private static void ConcurrentCheckpointUpdatesDoNotLoseFields()
        {
            FakeCheckpointService fake = new FakeCheckpointService();
            FakeProvider provider = new FakeProvider();
            provider.CheckpointService = fake;
            using (Enter(provider))
            {
                Rage.Checkpoint cp = new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f);
                fake.BlockNextUpdate = true;
                fake.UpdateEntered = new ManualResetEvent(false);
                fake.UpdateRelease = new ManualResetEvent(false);
                string[] errors = new string[2];
                ManualResetEvent secondStarted = new ManualResetEvent(false);
                Thread first = new Thread(delegate()
                {
                    try { cp.Position = new Rage.Vector3(10f, 20f, 30f); }
                    catch (Exception ex) { errors[0] = ex.ToString(); }
                });
                Thread second = new Thread(delegate()
                {
                    secondStarted.Set();
                    try { cp.Radius = 9f; }
                    catch (Exception ex) { errors[1] = ex.ToString(); }
                });
                first.Start();
                Assert(fake.UpdateEntered.WaitOne(10000), "first update entered the fake service");
                second.Start();
                Assert(secondStarted.WaitOne(10000), "second update thread started");
                // Bounded window for the second thread to reach the service
                // (the old interleaving) or block on the mutation gate.
                for (int i = 0; i < 200 && fake.UpdateCalls < 2; i++)
                {
                    Thread.Sleep(10);
                }
                fake.UpdateRelease.Set();
                Assert(first.Join(10000) && second.Join(10000), "update threads completed");
                Assert(errors[0] == null && errors[1] == null,
                    "update threads faulted: " + errors[0] + " " + errors[1]);
                Assert(cp.Position.X == 10f && cp.Position.Y == 20f && cp.Position.Z == 30f,
                    "local position preserved");
                Assert(cp.Radius == 9f, "local radius preserved");
                Assert(fake.UpdatedRecords.Count == 2, "both updates reached the host");
                Assert(fake.UpdatedRecords[0].PositionX == 10f && fake.UpdatedRecords[0].Radius == 4f,
                    "first update carried the blocked snapshot");
                Assert(fake.UpdatedRecords[1].PositionX == 10f && fake.UpdatedRecords[1].Radius == 9f,
                    "second update serialized on the fresh snapshot");
                Assert(fake.Records[cp.Id].PositionX == 10f && fake.Records[cp.Id].Radius == 9f,
                    "host record converged with local snapshot");
            }
        }

        private static void CheckpointReentrantMutationRejected()
        {
            FakeProvider provider = new FakeProvider();
            using (Enter(provider))
            {
                FakeCheckpointService fake = new FakeCheckpointService();
                provider.CheckpointService = fake;
                Rage.Checkpoint cp = new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f);
                fake.ReenterTarget = cp;
                fake.ReenterMode = 1;
                cp.Position = new Rage.Vector3(10f, 20f, 30f);
                Assert(fake.ReentrantThrew && fake.ReentrantStatus == NativeCallStatus.WouldDeadlock,
                    "reentrant radius mutation refused with WouldDeadlock");
                Assert(fake.ReentrantReason != null && fake.ReentrantReason.IndexOf("Reentrant") >= 0,
                    "reentrant refusal carries an exact reason");
                Assert(cp.Position.X == 10f && cp.Radius == 4f,
                    "outer update committed, reentrant update rejected");
                Assert(fake.Records[cp.Id].PositionX == 10f && fake.Records[cp.Id].Radius == 4f,
                    "host matches local copy after reentrant refusal");

                FakeCheckpointService fake2 = new FakeCheckpointService();
                provider.CheckpointService = fake2;
                Rage.Checkpoint cp2 = new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f);
                fake2.ReenterTarget = cp2;
                fake2.ReenterMode = 2;
                cp2.Radius = 8f;
                Assert(fake2.ReentrantThrew && fake2.ReentrantStatus == NativeCallStatus.WouldDeadlock,
                    "reentrant delete refused with WouldDeadlock");
                Assert(fake2.DeleteCalls == 0, "reentrant delete never reached the service");
                Assert(cp2.Radius == 8f && cp2.Exists(), "outer update committed after reentrant delete refusal");
                cp2.Delete();
                Assert(!cp2.Exists(), "delete works once the outer mutation finished");
            }
        }

        // ------------------------------------------------------------
        // Helpers
        // ------------------------------------------------------------

        private static KeyValuePair<string, Action> T(string name, Action test)
        {
            return new KeyValuePair<string, Action>(name, test);
        }

        private static IDisposable Enter(FakeProvider provider)
        {
            return Rage.LocalCompatibility.Enter(new Sentinel.PluginContext(null, null), provider);
        }

        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new InvalidOperationException(message);
        }

        private static Rage.Native.NativeCallException ExpectNative(Action action,
            NativeCallStatus expected, string label)
        {
            try
            {
                action();
            }
            catch (Rage.Native.NativeCallException ex)
            {
                Assert(ex.Status == expected, label + ": status " + ex.Status + " != " + expected);
                return ex;
            }
            throw new InvalidOperationException(label + ": expected NativeCallException " + expected);
        }

        private static int PixelArgb(Bitmap bmp, int x, int y)
        {
            return bmp.GetPixel(x, y).ToArgb();
        }

        private static int CountNonBackground(Bitmap bmp, Color background, int x, int y, int width, int height)
        {
            int backgroundArgb = background.ToArgb();
            int count = 0;
            for (int yy = y; yy < y + height; yy++)
            {
                for (int xx = x; xx < x + width; xx++)
                {
                    if (bmp.GetPixel(xx, yy).ToArgb() != backgroundArgb)
                    {
                        count++;
                    }
                }
            }
            return count;
        }
    }
}
