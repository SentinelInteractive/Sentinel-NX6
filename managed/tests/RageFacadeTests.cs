using System;
using System.Collections;
using System.Collections.Generic;
using System.Reflection;
using System.Text;
using System.Threading;
using Sentinel;
using Sentinel.Managed.Contract;

// Standalone C# 5 test executable for the planned Sentinel.Rage facade.
// It tests the real facade types (Rage.LocalCompatibility, Rage.Game,
// Rage.GameFiber, Rage.Plugin and Rage.Native.*) against local fake
// services implementing the copied Sentinel contract interfaces.  No
// duplicate facade is implemented here.
//
// Planned API surface exercised, as specified for the parent
// implementation:
//   using (Rage.LocalCompatibility.EnterFixture(context, table))
//   using (Rage.LocalCompatibility.Enter(context))
//   Rage.Native.NativeFunction.Call / CallHash / CallByHash / CallByName
//     (generic <T> and (..., Type, ...) overloads)
//   Rage.Native.NativeArgument implicit conversions from int, uint,
//     float, bool, Rage.Vector3, string and Sentinel.ModelKey
//   Rage.Native.NativeCallException with Status / MayHaveStarted
//   Rage.Native.NativeArgumentPacker.Pack(...)
//   Rage.Native.NativeCatalog.GetEntries()
//   Rage.Game.FrameCount (uint) / FrameTime (float)
//   Rage.GameFiber.CanSleepNow / StartNew / Yield / Sleep / Wait
//   Rage.Plugin participating in IManagedProgramV1
//   Sentinel.Managed.Contract.INativeStringTableV1 (new contract file)
//
// The main catalog holds exactly seven title candidates: none has a
// proven exact local name or offset-to-handler hash.  Exactly three
// RVAs route by Call(offset) with zero arguments and a raw scalar
// return (tagged NativeId 0x5256410000000000UL | rva, long/ulong/object
// only); the other four offsets stay metadata-only.  Title pre-service
// statuses are precise: metadata-only known offset is Unsupported, an
// unknown offset/hash/name is NotFound, a null name is InvalidArgument,
// and an unsupported RVA return Type is BadSignature; all carry
// MayHaveStarted=false before the service.  No hash or name routes.
// The separate fixture catalog holds six synthetic entries reachable by
// exact CallByName only, and only in EnterFixture scope; a known
// fixture name outside that scope is Unsupported (fixture disabled).
// The fixture entry names are given exactly by the specification and
// are tested as literals.

namespace Sentinel.Tests
{
    public static class RageFacadeTests
    {
        private static int _assertions;

        // The exact seven title-candidate offsets, in catalog order.
        private static readonly uint[] TitleOffsets = new uint[]
        {
            0x03182920U, 0x03E85810U, 0x03E857D0U, 0x03E85700U,
            0x03E85740U, 0x03E87E10U, 0x03E87DD0U
        };

        // The three routable RVAs (indices 1..3 above): zero arguments,
        // one raw scalar return, wire NativeId tagged
        // 0x5256410000000000UL | rva.  The other four catalog offsets
        // stay metadata-only.  Hash and name forms never route.
        private static readonly uint[] RoutableOffsets = new uint[]
        {
            0x03E85810U, 0x03E857D0U, 0x03E85700U
        };

        private const ulong RvaNativeIdTag = 0x5256410000000000UL;

        private static bool IsRoutableOffset(uint offset)
        {
            for (int index = 0; index < RoutableOffsets.Length; index++)
            {
                if (RoutableOffsets[index] == offset) return true;
            }
            return false;
        }

        // Recorded cold-path immediates for the same seven rows, in the
        // same order.  These are evidence only: no row has a proven
        // offset-to-handler hash, so none of them resolves by hash.
        private static readonly ulong[] TitleColdPathImmediates = new ulong[]
        {
            0x73E518F7444ED924UL, 0x582C0998B0981713UL,
            0xDEFC528DB7C473ABUL, 0x030EFF3E882056A7UL,
            0xEB31C3C7A18DFDD6UL, 0xE81CA5834180DDABUL,
            0x51C501E3C0CE8D01UL
        };

        private static readonly uint[] TitleArgumentCounts = new uint[]
        {
            1U, 0U, 0U, 0U, 0U, 0U, 0U
        };

        private static readonly uint[] TitleReturnCounts = new uint[]
        {
            1U, 1U, 1U, 1U, 1U, 1U, 1U
        };

        private static readonly Rage.Native.NativeCandidateReturnKind[] TitleReturnKinds =
            new Rage.Native.NativeCandidateReturnKind[]
        {
            Rage.Native.NativeCandidateReturnKind.Boolean,
            Rage.Native.NativeCandidateReturnKind.SignedInt32Extended,
            Rage.Native.NativeCandidateReturnKind.SignedInt32Extended,
            Rage.Native.NativeCandidateReturnKind.SignedInt32Extended,
            Rage.Native.NativeCandidateReturnKind.SingleBits,
            Rage.Native.NativeCandidateReturnKind.SignedInt32Extended,
            Rage.Native.NativeCandidateReturnKind.SingleBits
        };

        // The GET_FRAME_COUNT hash coincides with the recorded cold-path
        // immediate of the fourth row, but that row's Hash stays null and
        // the name/hash forms stay unrouted.
        private const ulong GetFrameCountHash = 0x030EFF3E882056A7UL;

        // Local fixture echo entries: exact names and synthetic fixture
        // wire ids only.  Fixtures have no offset or hash addressing.
        private static readonly string[] FixtureNames = new string[]
        {
            "SentinelFixtureInt32", "SentinelFixtureUInt32", "SentinelFixtureSingle",
            "SentinelFixtureBoolean", "SentinelFixtureVector3", "SentinelFixtureString"
        };

        private static readonly ulong[] FixtureWireIds = new ulong[]
        {
            0x534E540000000001UL, 0x534E540000000002UL, 0x534E540000000003UL,
            0x534E540000000004UL, 0x534E540000000005UL, 0x534E540000000006UL
        };

        public static int Main()
        {
            List<KeyValuePair<string, Action>> tests = new List<KeyValuePair<string, Action>>();
            tests.Add(Test("OutsideBindingUnsupported", OutsideBindingUnsupported));
            tests.Add(Test("EnterBindsNonNativeButDeniesNative", EnterBindsNonNativeButDeniesNative));
            tests.Add(Test("EnterWithSuppliedNativeServiceStillDisabled", EnterWithSuppliedNativeServiceStillDisabled));
            tests.Add(Test("EnterFixtureWithoutNativeServiceUnsupported", EnterFixtureWithoutNativeServiceUnsupported));
            tests.Add(Test("GameFrameValuesLiveBinding", GameFrameValuesLiveBinding));
            tests.Add(Test("GameTitleStateIsNeverSynthesized", GameTitleStateIsNeverSynthesized));
            tests.Add(Test("GameFrameValuesValidateHostData", GameFrameValuesValidateHostData));
            tests.Add(Test("ConsolePrintUsesOnlyBoundLogSink", ConsolePrintUsesOnlyBoundLogSink));
            tests.Add(Test("ConsoleAbsentServiceStaysUnsupported", ConsoleAbsentServiceStaysUnsupported));
            tests.Add(Test("ConsoleServicePrintIsOpenAndRequests", ConsoleServicePrintIsOpenAndRequests));
            tests.Add(Test("ConsoleServiceFailuresMapWithoutRetry", ConsoleServiceFailuresMapWithoutRetry));
            tests.Add(Test("InputDrawingAndCheckpointAreUnsupported", InputDrawingAndCheckpointAreUnsupported));
            tests.Add(Test("HashKeyRequiresLocalAlgorithmProof", HashKeyRequiresLocalAlgorithmProof));
            tests.Add(Test("NativeAddressingOverloadsKeepFixtureBoundary", NativeAddressingOverloadsKeepFixtureBoundary));
            tests.Add(Test("TitleAndUnknownAddressingPrecisePreService", TitleAndUnknownAddressingPrecisePreService));
            tests.Add(Test("RvaOffsetRouteTaggedExactlyOnce", RvaOffsetRouteTaggedExactlyOnce));
            tests.Add(Test("PreciseStatusMatrixPreService", PreciseStatusMatrixPreService));
            tests.Add(Test("FixtureUnavailableServicePropagatesPreciseStatus", FixtureUnavailableServicePropagatesPreciseStatus));
            tests.Add(Test("ServiceTransportExactlyOnceAndStatusPropagation", ServiceTransportExactlyOnceAndStatusPropagation));
            tests.Add(Test("StringLifetimeInternCallReadOrder", StringLifetimeInternCallReadOrder));
            tests.Add(Test("FixtureEchoAllKindsByExactName", FixtureEchoAllKindsByExactName));
            tests.Add(Test("FixtureStringEchoTableOnceAndHighIdRetained", FixtureStringEchoTableOnceAndHighIdRetained));
            tests.Add(Test("FixtureSchemaAndValuesRejectPreService", FixtureSchemaAndValuesRejectPreService));
            tests.Add(Test("EnterFixtureNullStringTableRejected", EnterFixtureNullStringTableRejected));
            tests.Add(Test("NativeArgumentImplicitConversionsAndForbiddenTypes", NativeArgumentImplicitConversionsAndForbiddenTypes));
            tests.Add(Test("PackerMixedKindsCanonicalSlots", PackerMixedKindsCanonicalSlots));
            tests.Add(Test("PackerStringTableValidation", PackerStringTableValidation));
            tests.Add(Test("PackerCapacityBoundsBeforeIntern", PackerCapacityBoundsBeforeIntern));
            tests.Add(Test("PackerRejectsInvalidArgumentsBeforeIntern", PackerRejectsInvalidArgumentsBeforeIntern));
            tests.Add(Test("ResponseTamperYieldsBadStateMayHaveStarted", ResponseTamperYieldsBadStateMayHaveStarted));
            tests.Add(Test("ServiceFaultStatusAndExceptionNoRetry", ServiceFaultStatusAndExceptionNoRetry));
            tests.Add(Test("StringTableExceptionPropagatesOnceNoRetry", StringTableExceptionPropagatesOnceNoRetry));
            tests.Add(Test("CatalogEntriesDisabledImmutableAndTuples", CatalogEntriesDisabledImmutableAndTuples));
            tests.Add(Test("SevenNativeCandidatesStaySeparateAndUnrouted", SevenNativeCandidatesStaySeparateAndUnrouted));
            tests.Add(Test("NestedScopesRestoreOuterLifo", NestedScopesRestoreOuterLifo));
            tests.Add(Test("ThreadIsolationNewThreadDenied", ThreadIsolationNewThreadDenied));
            tests.Add(Test("GameFiberUnsupportedEverywhere", GameFiberUnsupportedEverywhere));
            tests.Add(Test("PluginLifecycleBindsOnlyDuringCallbacks", PluginLifecycleBindsOnlyDuringCallbacks));
            tests.Add(Test("AssemblyIdentityAndPluginAttribute", AssemblyIdentityAndPluginAttribute));

            int failures = 0;
            foreach (KeyValuePair<string, Action> test in tests)
            {
                try
                {
                    test.Value();
                    Console.WriteLine("PASS " + test.Key);
                }
                catch (Exception exception)
                {
                    failures++;
                    Console.WriteLine("FAIL " + test.Key + ": " + exception.Message);
                    Console.Error.WriteLine(exception.ToString());
                }
            }

            Console.WriteLine("RageFacadeTests tests=" + tests.Count
                + " passed=" + (tests.Count - failures) + " failed=" + failures
                + " assertions=" + _assertions);
            return failures == 0 ? 0 : 1;
        }

        private static KeyValuePair<string, Action> Test(string name, Action test)
        {
            return new KeyValuePair<string, Action>(name, test);
        }

        // ----------------------------------------------------------------
        // Binding scopes
        // ----------------------------------------------------------------

        private static void OutsideBindingUnsupported()
        {
            Harness h = new Harness();

            // Routable RVA with an unsupported return Type: BadSignature
            // is validated before context resolution, still pre-service.
            Rage.Native.NativeCallException ex = ExpectNative(
                delegate { Rage.Native.NativeFunction.Call<int>(TitleOffsets[1]); },
                NativeCallStatus.BadSignature, "outside routable offset int call");
            Assert(!ex.MayHaveStarted, "outside routable offset call may-have-started");
            // Routable RVA, supported Type, but no context: Unsupported.
            ExpectNative(
                delegate { Rage.Native.NativeFunction.Call(TitleOffsets[1]); },
                NativeCallStatus.Unsupported, "outside routable offset object call");

            ExpectNative(
                delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1); },
                NativeCallStatus.Unsupported, "outside fixture name call");
            ExpectNative(
                delegate { Rage.Native.NativeFunction.CallHash<int>(GetFrameCountHash); },
                NativeCallStatus.NotFound, "outside GET_FRAME_COUNT hash call");
            ExpectNative(
                delegate { Rage.Native.NativeFunction.CallByName<int>("GET_FRAME_COUNT"); },
                NativeCallStatus.NotFound, "outside GET_FRAME_COUNT name call");
            ExpectNative(
                delegate { Rage.Native.NativeFunction.Call(TitleOffsets[1], typeof(int)); },
                NativeCallStatus.BadSignature, "outside routable offset Type call");

            Assert(h.Native.Calls == 0, "outside binding contacted native service");
            Assert(h.Table.InternCalls == 0 && h.Table.ReadCalls == 0, "outside binding contacted string table");
            ExpectGameUnbound("outside binding Game.FrameCount");
        }

        private static void EnterBindsNonNativeButDeniesNative()
        {
            Harness h = new Harness();
            Sentinel.ModelKey model = new Sentinel.ModelKey(99UL);
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                uint frameCount = Rage.Game.FrameCount;
                Assert(frameCount == (uint)h.Game.FrameCountValue, "Enter Game.FrameCount");
                float frameTime = Rage.Game.FrameTime;
                Assert(Math.Abs((double)frameTime - h.Game.FrameTimeValue) < 0.000001, "Enter Game.FrameTime");

                h.Context.Log.Write("enter-log");
                Assert(h.Log.Messages.Contains("enter-log"), "Enter log binding");
                Rage.Game.LogTrivial("enter-game-log");
                Assert(h.Log.Messages.Contains("enter-game-log"), "Enter Game.LogTrivial logging");

                Assert(h.Context.Game.FrameCount == h.Game.FrameCountValue, "Enter context Game");

                ModelReadiness readiness = h.Context.World.GetModelReadiness(model);
                Assert(readiness.IsReady && readiness.Status == NativeCallStatus.Ok, "Enter world readiness");
                Assert(h.WorldSvc.ReadinessCalls == 1, "Enter world service calls");
                ModelReadiness rageReadiness = Rage.World.GetModelReadiness(model);
                Assert(rageReadiness.IsReady && rageReadiness.Status == NativeCallStatus.Ok, "Enter Rage.World readiness");
                Assert(h.WorldSvc.ReadinessCalls == 2, "Enter Rage.World service calls");

                // Live binding: changing the fake is visible immediately.
                h.Game.FrameCountValue = 222UL;
                Assert(Rage.Game.FrameCount == 222u, "Enter Game.FrameCount live");

                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<int>(TitleOffsets[1]); },
                    NativeCallStatus.BadSignature, "Enter routable offset int return denied");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallByName<int>("GET_FRAME_COUNT"); },
                    NativeCallStatus.NotFound, "Enter GET_FRAME_COUNT name denied");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1); },
                    NativeCallStatus.Unsupported, "Enter fixture native denied");
                Assert(h.Native.Calls == 0, "Enter contacted native service");
                Assert(h.Table.InternCalls == 0, "Enter contacted string table");
            }

            ExpectGameUnbound("after Enter disposed Game.FrameCount");
            ExpectNative(
                delegate { Rage.Native.NativeFunction.Call<int>(TitleOffsets[1]); },
                NativeCallStatus.BadSignature, "after Enter disposed routable offset int");
        }

        private static void EnterWithSuppliedNativeServiceStillDisabled()
        {
            // Still disabled here: int returns on routable RVAs are
            // BadSignature pre-service, and hash/name/fixture forms do
            // not route in an ordinary Enter scope.  The supported
            // long/ulong/object RVA form is covered separately.
            Harness h = new Harness();
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<int>(TitleOffsets[2]); },
                    NativeCallStatus.BadSignature, "Enter supplied service routable offset int");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallHash<int>(GetFrameCountHash); },
                    NativeCallStatus.NotFound, "Enter supplied service GET_FRAME_COUNT hash");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallByHash<int>(GetFrameCountHash); },
                    NativeCallStatus.NotFound, "Enter supplied service GET_FRAME_COUNT CallByHash");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallByName<int>("GET_FRAME_COUNT"); },
                    NativeCallStatus.NotFound, "Enter supplied service GET_FRAME_COUNT name");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<int>(TitleOffsets[0] + 1U); },
                    NativeCallStatus.NotFound, "Enter supplied service unknown offset");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1); },
                    NativeCallStatus.Unsupported, "Enter supplied service fixture name");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "x"); },
                    NativeCallStatus.Unsupported, "Enter supplied service fixture string");
            }
            Assert(h.Native.Calls == 0, "Enter supplied native service was called");
            Assert(h.Table.InternCalls == 0 && h.Table.ReadCalls == 0, "Enter supplied service touched string table");
        }

        private static void EnterFixtureWithoutNativeServiceUnsupported()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.EnterFixture(h.ContextNoNative, h.Table))
            {
                Assert(Rage.Game.FrameCount == (uint)h.Game.FrameCountValue, "fixture-no-service Game binding");
                Rage.Native.NativeCallException ex = ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1); },
                    NativeCallStatus.Unsupported, "fixture without native service");
                Assert(!ex.MayHaveStarted, "fixture without native service may-have-started");
            }
            Assert(h.Native.Calls == 0, "unrelated native service was called");
        }

        private static void GameFrameValuesLiveBinding()
        {
            Harness h = new Harness();
            h.Game.FrameCountValue = 123456789UL;
            h.Game.FrameTimeValue = 0.0165;
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                uint count = Rage.Game.FrameCount;
                float time = Rage.Game.FrameTime;
                Assert(count == 123456789u, "FrameCount uint value");
                Assert(Math.Abs((double)time - 0.0165) < 0.000001, "FrameTime float approximate");
                h.Game.FrameCountValue = 987654321UL;
                h.Game.FrameTimeValue = 0.25;
                Assert(Rage.Game.FrameCount == 987654321u, "FrameCount live update");
                Assert(Math.Abs((double)Rage.Game.FrameTime - 0.25) < 0.000001, "FrameTime live update");
            }
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                Assert(Rage.Game.FrameCount == 987654321u, "FrameCount in fixture scope");
            }
        }

        private static void GameTitleStateIsNeverSynthesized()
        {
            Harness h = new Harness();
            AssertUnsupportedTitleState(h);
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                AssertUnsupportedTitleState(h);
            }
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                AssertUnsupportedTitleState(h);
            }
            Assert(typeof(Rage.Player).GetConstructors().Length == 0,
                "a public Player constructor could fabricate a player");
        }

        private static void AssertUnsupportedTitleState(Harness h)
        {
            NativeCallStatus[] unsupported = { NativeCallStatus.Unsupported };
            ExpectPreService(delegate { GC.KeepAlive(Rage.Game.Player); }, unsupported, h, "Game.Player");
            ExpectPreService(delegate { GC.KeepAlive(Rage.Game.PlayerPedId); }, unsupported, h, "Game.PlayerPedId");
            ExpectPreService(delegate { GC.KeepAlive(Rage.Game.GameTime); }, unsupported, h, "Game.GameTime");
            ExpectPreService(delegate { GC.KeepAlive(Rage.Game.TickCount); }, unsupported, h, "Game.TickCount");
            ExpectPreService(delegate { GC.KeepAlive(Rage.Game.IsPaused); }, unsupported, h, "Game.IsPaused");
            ExpectPreService(delegate { GC.KeepAlive(Rage.Game.IsLoading); }, unsupported, h, "Game.IsLoading");
            ExpectPreService(delegate { GC.KeepAlive(Rage.Console.IsOpen); }, unsupported, h, "Console.IsOpen");
        }

        private static void GameFrameValuesValidateHostData()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.Enter(new Sentinel.PluginContext(h.Log, null)))
            {
                ExpectPreService(delegate { GC.KeepAlive(Rage.Game.FrameCount); },
                    new NativeCallStatus[] { NativeCallStatus.Unsupported }, h, "missing frame count service");
                ExpectPreService(delegate { GC.KeepAlive(Rage.Game.FrameTime); },
                    new NativeCallStatus[] { NativeCallStatus.Unsupported }, h, "missing frame time service");
            }
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                h.Game.FrameCountValue = uint.MaxValue;
                Assert(Rage.Game.FrameCount == uint.MaxValue, "frame count upper boundary changed");
                h.Game.FrameCountValue = (ulong)uint.MaxValue + 1;
                ExpectPreService(delegate { GC.KeepAlive(Rage.Game.FrameCount); },
                    new NativeCallStatus[] { NativeCallStatus.BadState }, h, "wide frame count must not wrap");
                double[] invalid = { double.NaN, double.PositiveInfinity, double.NegativeInfinity, -0.1, double.MaxValue };
                foreach (double value in invalid)
                {
                    h.Game.FrameTimeValue = value;
                    ExpectPreService(delegate { GC.KeepAlive(Rage.Game.FrameTime); },
                        new NativeCallStatus[] { NativeCallStatus.BadState }, h, "invalid frame time " + value);
                }
            }
        }

        private static void ConsolePrintUsesOnlyBoundLogSink()
        {
            Harness h = new Harness();
            ExpectPreService(delegate { Rage.Console.Print("unbound"); },
                new NativeCallStatus[] { NativeCallStatus.Unsupported }, h, "unbound console output");
            ExpectPreService(delegate { Rage.Console.Print(); },
                new NativeCallStatus[] { NativeCallStatus.Unsupported }, h, "unbound blank console output");
            Assert(h.Log.Messages.Count == 0, "unbound console output reached a sink");
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                Rage.Console.Print("local log message");
                Rage.Console.Print();
                Assert(h.Log.Messages.Count == 2 && h.Log.Messages[0] == "local log message"
                    && h.Log.Messages[1] == "", "Console.Print changed or duplicated log messages");
            }
            Harness inner = new Harness();
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                using (Rage.LocalCompatibility.Enter(inner.Context))
                {
                    Rage.Console.Print("inner log");
                }
                Rage.Console.Print("outer log");
            }
            Assert(inner.Log.Messages.Count == 1 && inner.Log.Messages[0] == "inner log"
                && h.Log.Messages.Count == 3 && h.Log.Messages[2] == "outer log",
                "Console.Print did not follow the current binding");
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                Rage.Console.Print(null);
                Assert(h.Log.Messages.Count == 4 && h.Log.Messages[3] == null,
                    "Console.Print did not pass null through to the supplied log sink");
            }
            using (Rage.LocalCompatibility.Enter(new Sentinel.PluginContext(null, h.Game)))
            {
                ExpectPreService(delegate { Rage.Console.Print("missing"); },
                    new NativeCallStatus[] { NativeCallStatus.Unsupported }, h, "missing console log sink");
                ExpectPreService(delegate { Rage.Console.Print(); },
                    new NativeCallStatus[] { NativeCallStatus.Unsupported }, h, "missing console blank log sink");
            }
            h.Log.Throw = true;
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                bool threw = false;
                try { Rage.Console.Print("sink fault"); }
                catch (InvalidOperationException ex) { threw = ex.Message == "synthetic log fault"; }
                Assert(threw && h.Log.Messages.Count == 5,
                    "Console.Print swallowed the sink exception or retried the write");
            }
            Assert(h.Native.Calls == 0 && h.Table.InternCalls == 0 && h.Table.ReadCalls == 0,
                "console output contacted a native or string service");
        }

        private static void ConsoleAbsentServiceStaysUnsupported()
        {
            Harness h = new Harness();
            NativeCallStatus[] unsupported = { NativeCallStatus.Unsupported };
            // h.Context was built with the four-argument constructor and
            // therefore has no console service at all.
            ExpectPreService(delegate { GC.KeepAlive(Rage.Console.IsOpen); },
                unsupported, h, "unbound Console.IsOpen");
            ExpectPreService(delegate { Rage.Console.Open(); },
                unsupported, h, "unbound Console.Open");
            ExpectPreService(delegate { Rage.Console.Close(); },
                unsupported, h, "unbound Console.Close");
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                ExpectPreService(delegate { GC.KeepAlive(Rage.Console.IsOpen); },
                    unsupported, h, "bound log-only Console.IsOpen");
                ExpectPreService(delegate { Rage.Console.Open(); },
                    unsupported, h, "bound log-only Console.Open");
                ExpectPreService(delegate { Rage.Console.Close(); },
                    unsupported, h, "bound log-only Console.Close");
                // Log-only Print still works exactly as before the console
                // service existed, and never contacts an absent service.
                Rage.Console.Print("log only");
                Assert(h.Log.Messages.Count == 1 && h.Log.Messages[0] == "log only",
                    "log-only Console.Print changed");
                Assert(h.ConsoleSvc.PrintCalls == 0 && h.ConsoleSvc.GetIsOpenCalls == 0
                    && h.ConsoleSvc.RequestOpenCalls == 0,
                    "absent console service was contacted");
            }
        }

        private static void ConsoleServicePrintIsOpenAndRequests()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.Enter(h.ContextWithConsole))
            {
                Assert(!Rage.Console.IsOpen, "Console.IsOpen must report the service's real closed state");
                Rage.Console.Open();
                Assert(h.ConsoleSvc.OpenRequests.Count == 1 && h.ConsoleSvc.OpenRequests[0],
                    "Console.Open did not queue an open request");
                Assert(!Rage.Console.IsOpen,
                    "queued Console.Open must not change IsOpen before the host applies it");
                h.ConsoleSvc.IsOpenValue = true;
                Assert(Rage.Console.IsOpen, "Console.IsOpen did not report the applied open state");
                Rage.Console.Close();
                Assert(h.ConsoleSvc.OpenRequests.Count == 2 && !h.ConsoleSvc.OpenRequests[1],
                    "Console.Close did not queue a close request");

                Rage.Console.Print("hello console");
                Rage.Console.Print();
                Rage.Console.Print(null);
                Assert(h.ConsoleSvc.Messages.Count == 3
                    && h.ConsoleSvc.Messages[0] == "hello console"
                    && h.ConsoleSvc.Messages[1] == ""
                    && h.ConsoleSvc.Messages[2] == null,
                    "Console.Print did not forward each message once to the console service");
                Assert(h.Log.Messages.Count == 3
                    && h.Log.Messages[0] == "hello console"
                    && h.Log.Messages[1] == ""
                    && h.Log.Messages[2] == null,
                    "Console.Print did not also write each message once to the log sink");
            }
            // Console-only binding (no log sink) still prints successfully.
            int logCount = h.Log.Messages.Count;
            using (Rage.LocalCompatibility.Enter(
                new Sentinel.PluginContext(null, h.Game, null, null, h.ConsoleSvc)))
            {
                Rage.Console.Print("console only");
                Assert(h.ConsoleSvc.Messages.Count == 4 && h.ConsoleSvc.Messages[3] == "console only",
                    "console-only Console.Print did not reach the console service");
                Assert(h.Log.Messages.Count == logCount, "console-only Console.Print wrote to an unrelated log");
            }
        }

        private static void ConsoleServiceFailuresMapWithoutRetry()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.Enter(h.ContextWithConsole))
            {
                // Unsupported from the service wrapper is the absent-tail
                // signal: Print falls back to log-only without throwing.
                h.ConsoleSvc.PrintStatus = NativeCallStatus.Unsupported;
                int logBefore = h.Log.Messages.Count;
                Rage.Console.Print("fallback");
                Assert(h.ConsoleSvc.PrintCalls == 1 && h.Log.Messages.Count == logBefore + 1,
                    "Unsupported console Print did not fall back to the log sink exactly once");

                // Fault: callback entered, so MayHaveStarted. The log leg
                // already ran first (legacy behavior), exactly once.
                h.ConsoleSvc.PrintStatus = NativeCallStatus.Fault;
                Rage.Native.NativeCallException ex = ExpectNativeAny(
                    delegate { Rage.Console.Print("faulted"); },
                    new NativeCallStatus[] { NativeCallStatus.Fault }, false, "console Print Fault");
                Assert(ex.MayHaveStarted, "console Print Fault must report MayHaveStarted");
                Assert(h.ConsoleSvc.PrintCalls == 2 && h.Log.Messages.Count == logBefore + 2,
                    "console Print Fault retried or skipped/duplicated the log leg");

                // Proven pre-service rejection: InvalidArgument, not started
                // on the console leg; the log leg still ran first.
                h.ConsoleSvc.PrintStatus = NativeCallStatus.InvalidArgument;
                ex = ExpectNativeAny(delegate { Rage.Console.Print("bad"); },
                    new NativeCallStatus[] { NativeCallStatus.InvalidArgument }, true, "console Print InvalidArgument");
                Assert(h.Log.Messages.Count == logBefore + 3,
                    "console Print InvalidArgument skipped the log leg");

                // Unknown status values are malformed service output.
                h.ConsoleSvc.PrintStatus = (NativeCallStatus)999;
                ex = ExpectNativeAny(delegate { Rage.Console.Print("unknown"); },
                    new NativeCallStatus[] { NativeCallStatus.BadState }, true, "console Print unknown status");
                h.ConsoleSvc.PrintStatus = NativeCallStatus.Ok;

                // A throwing service propagates its own exception once; no
                // NativeCallException wrapping and no retry. The log leg
                // ran first: fallback + faulted + bad + unknown + this one.
                h.ConsoleSvc.ThrowOnPrint = true;
                int callsBefore = h.ConsoleSvc.PrintCalls;
                bool threwRaw = false;
                try { Rage.Console.Print("throws"); }
                catch (Rage.Native.NativeCallException) { threwRaw = false; }
                catch (InvalidOperationException thrown) { threwRaw = thrown.Message == "synthetic console fault"; }
                Assert(threwRaw && h.ConsoleSvc.PrintCalls == callsBefore + 1
                    && h.Log.Messages.Count == logBefore + 5,
                    "throwing console Print was wrapped, retried, or skipped/duplicated the log leg");
                h.ConsoleSvc.ThrowOnPrint = false;

                // IsOpen is a read-only query: every failure is not-started.
                h.ConsoleSvc.IsOpenStatus = NativeCallStatus.Unsupported;
                ExpectNativeAny(delegate { GC.KeepAlive(Rage.Console.IsOpen); },
                    new NativeCallStatus[] { NativeCallStatus.Unsupported }, true, "Console.IsOpen Unsupported");
                h.ConsoleSvc.IsOpenStatus = NativeCallStatus.Fault;
                ExpectNativeAny(delegate { GC.KeepAlive(Rage.Console.IsOpen); },
                    new NativeCallStatus[] { NativeCallStatus.Fault }, true, "Console.IsOpen Fault");
                h.ConsoleSvc.IsOpenStatus = (NativeCallStatus)999;
                ExpectNativeAny(delegate { GC.KeepAlive(Rage.Console.IsOpen); },
                    new NativeCallStatus[] { NativeCallStatus.BadState }, true, "Console.IsOpen unknown status");
                h.ConsoleSvc.IsOpenStatus = NativeCallStatus.Ok;

                // RequestOpen: BadState proves nothing queued; Fault may have queued.
                h.ConsoleSvc.RequestOpenStatus = NativeCallStatus.BadState;
                ex = ExpectNativeAny(delegate { Rage.Console.Open(); },
                    new NativeCallStatus[] { NativeCallStatus.BadState }, true, "Console.Open BadState");
                h.ConsoleSvc.RequestOpenStatus = NativeCallStatus.Fault;
                ex = ExpectNativeAny(delegate { Rage.Console.Close(); },
                    new NativeCallStatus[] { NativeCallStatus.Fault }, false, "Console.Close Fault");
                Assert(ex.MayHaveStarted, "Console.Close Fault must report MayHaveStarted");
                h.ConsoleSvc.RequestOpenStatus = NativeCallStatus.Ok;
            }
            Assert(h.Native.Calls == 0 && h.Table.InternCalls == 0 && h.Table.ReadCalls == 0,
                "console service contacted a native or string service");
        }

        private static void InputDrawingAndCheckpointAreUnsupported()
        {
            Harness h = new Harness();
            AssertUnsupportedInteractiveServices(h);
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                AssertUnsupportedInteractiveServices(h);
            }
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                AssertUnsupportedInteractiveServices(h);
            }
        }

        private static void AssertUnsupportedInteractiveServices(Harness h)
        {
            NativeCallStatus[] unsupported = { NativeCallStatus.Unsupported };
            ExpectPreService(delegate { Rage.Input.IsKeyDown(System.Windows.Forms.Keys.F5); },
                unsupported, h, "input key state");
            ExpectPreService(delegate { Rage.Input.IsControlPressed(0, 1); },
                unsupported, h, "input control state");
            ExpectPreService(delegate { Rage.Graphics.DrawText("text", "Arial", 12f,
                new System.Drawing.PointF(10f, 20f), System.Drawing.Color.White); },
                unsupported, h, "text drawing");
            ExpectPreService(delegate { Rage.Graphics.DrawText("text", "Arial", 12f,
                new System.Drawing.PointF(10f, 20f), System.Drawing.Color.White,
                new System.Drawing.RectangleF(0f, 0f, 100f, 100f)); },
                unsupported, h, "bounded text drawing");
            ExpectPreService(delegate { Rage.Graphics.DrawRectangle(
                new System.Drawing.RectangleF(1f, 2f, 30f, 40f), System.Drawing.Color.Red); },
                unsupported, h, "rectangle drawing");
            ExpectPreService(delegate { new Rage.Checkpoint(new Rage.Vector3(1f, 2f, 3f), 4f); },
                unsupported, h, "checkpoint creation");
            Assert(h.Log.Messages.Count == 0, "unsupported interaction emitted substitute log output");
        }

        private static void HashKeyRequiresLocalAlgorithmProof()
        {
            Harness h = new Harness();
            AssertUnsupportedHashKeys(h);
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                AssertUnsupportedHashKeys(h);
            }
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                AssertUnsupportedHashKeys(h);
            }
        }

        private static void AssertUnsupportedHashKeys(Harness h)
        {
            string[] names = { "example", "EXAMPLE", "", null, "caf\u00e9" };
            foreach (string name in names)
            {
                ExpectPreService(delegate { Rage.Native.NativeFunction.GetHashKey(name); },
                    new NativeCallStatus[] { NativeCallStatus.Unsupported }, h, "native hash key");
                ExpectPreService(delegate { Rage.Game.GetHashKey(name); },
                    new NativeCallStatus[] { NativeCallStatus.Unsupported }, h, "game hash key alias");
            }
        }

        private static void NativeAddressingOverloadsKeepFixtureBoundary()
        {
            Harness h = new Harness();
            AssertUnroutedNativeOverloads(h);
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                AssertUnroutedNativeOverloads(h);
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName("SentinelFixtureInt32", 17); },
                    new NativeCallStatus[] { NativeCallStatus.Unsupported }, h, "ordinary inferred fixture call");
            }
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                AssertUnroutedNativeOverloads(h);
                object result = Rage.Native.NativeFunction.CallByName("SentinelFixtureInt32", 17);
                Assert(result is int && (int)result == 17 && h.Native.Calls == 1,
                    "inferred fixture return did not use exactly one validated synthetic call");
            }
        }

        private static void AssertUnroutedNativeOverloads(Harness h)
        {
            NativeCallStatus[] unsupported = { NativeCallStatus.Unsupported };
            NativeCallStatus[] notFound = { NativeCallStatus.NotFound };
            // Metadata-only offset (index 4): the object overload routes
            // only for the three routable RVAs, covered separately.
            ExpectPreService(delegate { Rage.Native.NativeFunction.Call(TitleOffsets[4]); },
                unsupported, h, "object metadata offset overload");
            ExpectPreService(delegate { Rage.Native.NativeFunction.CallHash(GetFrameCountHash); },
                notFound, h, "object hash overload");
            ExpectPreService(delegate { Rage.Native.NativeFunction.CallByHash(GetFrameCountHash); },
                notFound, h, "object hash alias overload");
            ExpectPreService(delegate { Rage.Native.NativeFunction.CallByHash(GetFrameCountHash, typeof(int)); },
                notFound, h, "Type hash alias overload");
            ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName("GET_FRAME_COUNT"); },
                notFound, h, "inferred title name overload");
        }

        // ----------------------------------------------------------------
        // Title candidates and unknown addressing in fixture mode: known
        // exact-build offsets are Unsupported (known but unrouted) and
        // unknown offsets/hashes/names are NotFound, all before the
        // service, even with a fixture native service bound.  A null
        // name is InvalidArgument.  No title candidate is ever routed.
        // ----------------------------------------------------------------


        private static void TitleAndUnknownAddressingPrecisePreService()
        {
            Harness h = new Harness();
            NativeCallStatus[] unsupported = new NativeCallStatus[] { NativeCallStatus.Unsupported };
            NativeCallStatus[] notFound = new NativeCallStatus[] { NativeCallStatus.NotFound };
            NativeCallStatus[] badSignature = new NativeCallStatus[] { NativeCallStatus.BadSignature };
            NativeCallStatus[] invalidArgument = new NativeCallStatus[] { NativeCallStatus.InvalidArgument };
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                // Every exact title offset, generic and Type forms with an
                // int return: routable RVAs reject the Type (BadSignature),
                // metadata-only offsets stay Unsupported.  Neither calls.
                for (int index = 0; index < TitleOffsets.Length; index++)
                {
                    uint offset = TitleOffsets[index];
                    NativeCallStatus[] expected = IsRoutableOffset(offset) ? badSignature : unsupported;
                    ExpectPreService(delegate { Rage.Native.NativeFunction.Call<int>(offset); },
                        expected, h, "exact title offset index=" + index);
                    ExpectPreService(delegate { Rage.Native.NativeFunction.Call(offset, typeof(int)); },
                        expected, h, "exact title offset Type form index=" + index);
                }

                // Every recorded cold-path immediate used as a hash, both
                // spellings.  None is a proven handler hash, so none
                // resolves in the main catalog.
                for (int index = 0; index < TitleColdPathImmediates.Length; index++)
                {
                    ulong immediate = TitleColdPathImmediates[index];
                    ExpectPreService(delegate { Rage.Native.NativeFunction.CallHash<int>(immediate); },
                        notFound, h, "cold-path immediate as CallHash index=" + index);
                    ExpectPreService(delegate { Rage.Native.NativeFunction.CallByHash<int>(immediate); },
                        notFound, h, "cold-path immediate as CallByHash index=" + index);
                }

                // GET_FRAME_COUNT by hash and by name, generic and Type.
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallHash<int>(GetFrameCountHash); },
                    notFound, h, "GET_FRAME_COUNT hash");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByHash<int>(GetFrameCountHash); },
                    notFound, h, "GET_FRAME_COUNT CallByHash");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<int>("GET_FRAME_COUNT"); },
                    notFound, h, "GET_FRAME_COUNT name");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName("GET_FRAME_COUNT", typeof(int)); },
                    notFound, h, "GET_FRAME_COUNT name Type form");

                // Unknown offsets.
                ExpectPreService(delegate { Rage.Native.NativeFunction.Call<int>(TitleOffsets[0] + 1U); },
                    notFound, h, "unknown offset off by one");
                ExpectPreService(delegate { Rage.Native.NativeFunction.Call<int>(0U); },
                    notFound, h, "unknown offset zero");
                ExpectPreService(delegate { Rage.Native.NativeFunction.Call<int>(0xDEADBEEFU); },
                    notFound, h, "unknown offset deadbeef");
                ExpectPreService(delegate { Rage.Native.NativeFunction.Call(0x12345678UL, typeof(int)); },
                    notFound, h, "unknown offset Type form");

                // Unknown hashes.
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallHash<int>(0UL); },
                    notFound, h, "unknown hash zero");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByHash<int>(GetFrameCountHash + 1UL); },
                    notFound, h, "unknown hash off by one");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallHash(0x0123456789ABCDEFUL, typeof(int)); },
                    notFound, h, "unknown hash Type form");

                // Unknown and inexact names.  Only exact fixture names in
                // fixture scope resolve; nothing inexact ever matches.
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<int>("Sentinel.DoesNotExist"); },
                    notFound, h, "unknown name");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<int>(""); },
                    notFound, h, "empty name");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<int>((string)null); },
                    invalidArgument, h, "null name");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<int>("get_frame_count"); },
                    notFound, h, "lowercase GET_FRAME_COUNT is not exact");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<int>("sentinelfixtureint32", 1); },
                    notFound, h, "lowercase fixture name is not exact");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName("Nope.Nope", typeof(int)); },
                    notFound, h, "unknown name Type form");
            }
            Assert(h.Native.Calls == 0, "title or unknown addressing reached service");
        }

        // ----------------------------------------------------------------
        // Explicit RVA route: exactly three RVAs, zero arguments, one
        // raw scalar return.  Wire NativeId is the fixed tag
        // 0x5256410000000000UL | rva with Flags/Reserved 0.  The route
        // uses the bound context's existing NativeCallV1 transport in
        // any scope (no fixture gate); no service means Unsupported,
        // a bound service's NotReady propagates, and hash/name forms
        // still never route.
        // ----------------------------------------------------------------

        private static void RvaOffsetRouteTaggedExactlyOnce()
        {
            Harness h = new Harness();
            Rage.Native.NativeCallException ex;
            int before;

            // No context at all: Unsupported, nothing started.
            ex = ExpectNative(
                delegate { Rage.Native.NativeFunction.Call<long>(RoutableOffsets[0]); },
                NativeCallStatus.Unsupported, "RVA no context long");
            Assert(ex.Operation == "NativeFunction.Call" && !ex.MayHaveStarted,
                "RVA no context operation/started");
            Assert(h.Native.Calls == 0, "RVA no context contacted service");

            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                // Metadata-only offsets and unknown offsets never route,
                // even in the supported long form.
                uint[] metadataOnly = new uint[]
                {
                    TitleOffsets[0], TitleOffsets[4], TitleOffsets[5], TitleOffsets[6]
                };
                for (int index = 0; index < metadataOnly.Length; index++)
                {
                    uint rva = metadataOnly[index];
                    ex = ExpectNative(
                        delegate { Rage.Native.NativeFunction.Call<long>(rva); },
                        NativeCallStatus.Unsupported, "RVA metadata-only long index=" + index);
                    Assert(!ex.MayHaveStarted, "RVA metadata-only started index=" + index);
                }
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<long>(0xDEADBEEFUL); },
                    NativeCallStatus.NotFound, "RVA unknown offset long");

                // Unsupported return Types: BadSignature before the service.
                before = h.Native.Calls;
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<int>(RoutableOffsets[0]); },
                    NativeCallStatus.BadSignature, "RVA int return");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<uint>(RoutableOffsets[0]); },
                    NativeCallStatus.BadSignature, "RVA uint return");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<float>(RoutableOffsets[0]); },
                    NativeCallStatus.BadSignature, "RVA float return");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<bool>(RoutableOffsets[0]); },
                    NativeCallStatus.BadSignature, "RVA bool return");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<string>(RoutableOffsets[0]); },
                    NativeCallStatus.BadSignature, "RVA string return");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<double>(RoutableOffsets[0]); },
                    NativeCallStatus.BadSignature, "RVA double return");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call(RoutableOffsets[0], typeof(void)); },
                    NativeCallStatus.BadSignature, "RVA void Type return");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call(RoutableOffsets[0], (Type)null); },
                    NativeCallStatus.BadSignature, "RVA null Type return");
                Assert(h.Native.Calls == before, "RVA Type rejects contacted service");

                // Exact zero arguments only; strings are never interned.
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<long>(RoutableOffsets[1], 1); },
                    NativeCallStatus.BadSignature, "RVA one int argument");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<long>(RoutableOffsets[1], "text"); },
                    NativeCallStatus.BadSignature, "RVA one string argument");
                ExpectNative(
                    delegate
                    {
                        Rage.Native.NativeFunction.Call<long>(RoutableOffsets[1],
                            (Rage.Native.NativeArgument[])null);
                    },
                    NativeCallStatus.BadSignature, "RVA null arguments");
                Rage.Native.NativeArgument[] many = new Rage.Native.NativeArgument[33];
                for (int index = 0; index < many.Length; index++) many[index] = index;
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<long>(RoutableOffsets[1], many); },
                    NativeCallStatus.Bounds, "RVA 33 arguments");
                Assert(h.Native.Calls == before, "RVA argument rejects contacted service");
                Assert(h.Table.InternCalls == 0 && h.Table.ReadCalls == 0,
                    "RVA argument rejects touched string table");

                // Hash and name forms still have no route.
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallHash<long>(GetFrameCountHash); },
                    NativeCallStatus.NotFound, "RVA hash form unrouted");
                ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallByName<long>("GET_FRAME_COUNT"); },
                    NativeCallStatus.NotFound, "RVA name form unrouted");
                Assert(h.Native.Calls == before, "RVA hash/name forms contacted service");

                // Mock service returns raw sign-extended -5 in Slot00.
                h.Native.Mutate = delegate(NativeCallV1 response)
                {
                    response.Returns.Slot00 = 0xFFFFFFFFFFFFFFFBUL;
                    return response;
                };
                for (int index = 0; index < RoutableOffsets.Length; index++)
                {
                    uint rva = RoutableOffsets[index];
                    before = h.Native.Calls;
                    long value = Rage.Native.NativeFunction.Call<long>(rva);
                    Assert(value == -5L, "RVA long raw return index=" + index);
                    Assert(h.Native.Calls == before + 1, "RVA long not exactly once index=" + index);
                    NativeCallV1 request = h.Native.LastRequest;
                    Assert(request.NativeId == (RvaNativeIdTag | (ulong)rva)
                        && request.ArgumentCount == 0 && request.ReturnCount == 1
                        && request.Size == NativeCallV1.ByteSize
                        && request.Version == NativeCallV1.RecordVersion
                        && request.Flags == 0 && request.Status == 0 && request.Reserved == 0
                        && request.TimeoutMilliseconds == Sentinel.NativeCalls.DefaultTimeoutMilliseconds,
                        "RVA long request shape index=" + index);
                }

                ulong bits = Rage.Native.NativeFunction.Call<ulong>(RoutableOffsets[2]);
                Assert(bits == 0xFFFFFFFFFFFFFFFBUL, "RVA ulong raw bits return");
                object boxed = Rage.Native.NativeFunction.Call(RoutableOffsets[0]);
                Assert(boxed is long && (long)boxed == -5L, "RVA object overload boxed long");
                object boxedLong = Rage.Native.NativeFunction.Call(RoutableOffsets[1], typeof(long));
                Assert(boxedLong is long && (long)boxedLong == -5L, "RVA Type long boxed");
                object boxedUlong = Rage.Native.NativeFunction.Call(RoutableOffsets[1], typeof(ulong));
                Assert(boxedUlong is ulong && (ulong)boxedUlong == 0xFFFFFFFFFFFFFFFBUL,
                    "RVA Type ulong boxed bits");
                object boxedObject = Rage.Native.NativeFunction.Call(RoutableOffsets[1], typeof(object));
                Assert(boxedObject is long && (long)boxedObject == -5L, "RVA Type object boxed long");
                h.Native.Mutate = null;

                // Enabled mock service answering NotReady: propagated
                // verbatim, exactly once, no retry.
                h.Native.Status = NativeCallStatus.NotReady;
                before = h.Native.Calls;
                ex = ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<long>(RoutableOffsets[0]); },
                    NativeCallStatus.NotReady, "RVA service NotReady");
                Assert(ex.Operation == "NativeFunction.Call" && ex.MayHaveStarted,
                    "RVA NotReady operation/started");
                Assert(h.Native.Calls == before + 1, "RVA NotReady not exactly once");
                h.Native.Status = NativeCallStatus.Ok;

                // Throwing service: propagates unchanged, exactly once.
                h.Native.Throw = true;
                before = h.Native.Calls;
                bool threw = false;
                try
                {
                    Rage.Native.NativeFunction.Call<long>(RoutableOffsets[0]);
                }
                catch (InvalidOperationException exception)
                {
                    threw = exception.Message.Contains("synthetic native service fault");
                }
                Assert(threw && h.Native.Calls == before + 1, "RVA service exception not propagated once");
                h.Native.Throw = false;
            }

            // Bound context without a native service: Unsupported, not started.
            using (Rage.LocalCompatibility.Enter(h.ContextNoNative))
            {
                before = h.Native.Calls;
                ex = ExpectNative(
                    delegate { Rage.Native.NativeFunction.Call<long>(RoutableOffsets[0]); },
                    NativeCallStatus.Unsupported, "RVA absent service long");
                Assert(ex.Operation == "NativeFunction.Call" && !ex.MayHaveStarted,
                    "RVA absent service operation/started");
                Assert(h.Native.Calls == before, "RVA absent service contacted fake elsewhere");
            }
        }

        // ----------------------------------------------------------------
        // Precise disabled/unavailable statuses across scopes.  Every
        // rejection here is pre-service: MayHaveStarted=false, precise
        // Operation, and zero service/string-table contact.  The three
        // routable RVAs route only in their supported form, above.
        // ----------------------------------------------------------------

        private static void PreciseStatusMatrixPreService()
        {
            Harness h = new Harness();
            Rage.Native.NativeCallException ex;

            // Outside any binding.
            ex = ExpectNative(delegate { Rage.Native.NativeFunction.Call<int>(TitleOffsets[1]); },
                NativeCallStatus.BadSignature, "matrix outside routable offset int");
            Assert(ex.Operation == "NativeFunction.Call" && !ex.MayHaveStarted,
                "matrix outside routable offset operation/started");
            ex = ExpectNative(delegate { Rage.Native.NativeFunction.Call<int>(0xDEADBEEFU); },
                NativeCallStatus.NotFound, "matrix outside unknown offset");
            Assert(ex.Operation == "NativeFunction.Call" && !ex.MayHaveStarted,
                "matrix outside unknown offset operation/started");
            ex = ExpectNative(delegate { Rage.Native.NativeFunction.CallHash<int>(GetFrameCountHash); },
                NativeCallStatus.NotFound, "matrix outside hash");
            Assert(ex.Operation == "NativeFunction.CallHash" && !ex.MayHaveStarted,
                "matrix outside hash operation/started");
            ex = ExpectNative(delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1); },
                NativeCallStatus.Unsupported, "matrix outside fixture name");
            Assert(ex.Operation == "NativeFunction.CallByName" && !ex.MayHaveStarted,
                "matrix outside fixture name operation/started");
            ex = ExpectNative(delegate { Rage.Native.NativeFunction.CallByName<int>("No.Such.Native"); },
                NativeCallStatus.NotFound, "matrix outside unknown name");
            Assert(ex.Operation == "NativeFunction.CallByName" && !ex.MayHaveStarted,
                "matrix outside unknown name operation/started");
            ex = ExpectNative(delegate { Rage.Native.NativeFunction.CallByName<int>((string)null); },
                NativeCallStatus.InvalidArgument, "matrix outside null name");
            Assert(ex.Operation == "NativeFunction.CallByName" && !ex.MayHaveStarted,
                "matrix outside null name operation/started");
            ex = ExpectNative(delegate { Rage.Native.NativeFunction.GetHashKey("example"); },
                NativeCallStatus.Unsupported, "matrix outside GetHashKey");
            Assert(ex.Operation == "NativeFunction.GetHashKey" && !ex.MayHaveStarted,
                "matrix outside GetHashKey operation/started");

            // Ordinary Enter binding (native disabled even with a service).
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                ex = ExpectNative(delegate { Rage.Native.NativeFunction.Call<int>(TitleOffsets[6]); },
                    NativeCallStatus.Unsupported, "matrix Enter known offset");
                Assert(ex.Operation == "NativeFunction.Call" && !ex.MayHaveStarted,
                    "matrix Enter known offset operation/started");
                ex = ExpectNative(delegate { Rage.Native.NativeFunction.CallByHash<int>(GetFrameCountHash); },
                    NativeCallStatus.NotFound, "matrix Enter hash");
                Assert(ex.Operation == "NativeFunction.CallHash" && !ex.MayHaveStarted,
                    "matrix Enter hash operation/started");
                ex = ExpectNative(delegate { Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "x"); },
                    NativeCallStatus.Unsupported, "matrix Enter fixture string");
                Assert(ex.Operation == "NativeFunction.CallByName" && !ex.MayHaveStarted,
                    "matrix Enter fixture string operation/started");
                ex = ExpectNative(delegate { Rage.Native.NativeFunction.CallByName<int>((string)null); },
                    NativeCallStatus.InvalidArgument, "matrix Enter null name");
                Assert(!ex.MayHaveStarted, "matrix Enter null name started");
                ex = ExpectNative(delegate { Rage.Native.NativeFunction.GetHashKey(null); },
                    NativeCallStatus.Unsupported, "matrix Enter GetHashKey null");
                Assert(ex.Operation == "NativeFunction.GetHashKey" && !ex.MayHaveStarted,
                    "matrix Enter GetHashKey operation/started");
            }

            // Fixture scope: title forms stay precise and pre-service;
            // only exact fixture names route (covered elsewhere).
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                for (int index = 0; index < TitleOffsets.Length; index++)
                {
                    uint offset = TitleOffsets[index];
                    NativeCallStatus expected = IsRoutableOffset(offset)
                        ? NativeCallStatus.BadSignature : NativeCallStatus.Unsupported;
                    ex = ExpectNative(delegate { Rage.Native.NativeFunction.Call<int>(offset); },
                        expected, "matrix fixture known offset index=" + index);
                    Assert(!ex.MayHaveStarted, "matrix fixture known offset started index=" + index);
                }
                ex = ExpectNative(delegate { Rage.Native.NativeFunction.Call<int>(TitleOffsets[0] + 1U); },
                    NativeCallStatus.NotFound, "matrix fixture unknown offset");
                Assert(!ex.MayHaveStarted, "matrix fixture unknown offset started");
                ex = ExpectNative(delegate { Rage.Native.NativeFunction.CallByName<int>("GET_FRAME_COUNT"); },
                    NativeCallStatus.NotFound, "matrix fixture title name");
                Assert(!ex.MayHaveStarted, "matrix fixture title name started");
                ex = ExpectNative(delegate { Rage.Native.NativeFunction.GetHashKey(""); },
                    NativeCallStatus.Unsupported, "matrix fixture GetHashKey empty");
                Assert(ex.Operation == "NativeFunction.GetHashKey" && !ex.MayHaveStarted,
                    "matrix fixture GetHashKey operation/started");
            }
            Assert(h.Native.Calls == 0, "matrix contacted native service");
            Assert(h.Table.InternCalls == 0 && h.Table.ReadCalls == 0,
                "matrix contacted string table");
        }

        private static void FixtureUnavailableServicePropagatesPreciseStatus()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.EnterFixture(h.ContextNoNative, h.Table))
            {
                Rage.Native.NativeCallException ex = ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1); },
                    NativeCallStatus.Unsupported, "unavailable fixture int");
                Assert(ex.Operation == "NativeFunction.SentinelFixtureInt32" && !ex.MayHaveStarted,
                    "unavailable fixture int operation/started");
                Assert(h.Table.InternCalls == 0 && h.Table.ReadCalls == 0,
                    "unavailable fixture int touched string table");

                ex = ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    NativeCallStatus.Unsupported, "unavailable fixture bool");
                Assert(ex.Operation == "NativeFunction.SentinelFixtureBoolean" && !ex.MayHaveStarted,
                    "unavailable fixture bool operation/started");

                // Packing (Intern) precedes the transport call, so the
                // unavailable service is discovered there: exactly one
                // Intern, no Read, and no service exists to contact.
                ex = ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "unavailable"); },
                    NativeCallStatus.Unsupported, "unavailable fixture string");
                Assert(ex.Operation == "NativeFunction.SentinelFixtureString" && !ex.MayHaveStarted,
                    "unavailable fixture string operation/started");
                Assert(h.Table.InternCalls == 1 && h.Table.ReadCalls == 0,
                    "unavailable fixture string Intern/Read counts");
            }
            Assert(h.Native.Calls == 0, "unavailable fixture contacted a service");
        }

        private static void ServiceTransportExactlyOnceAndStatusPropagation()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                int before = h.Native.Calls;
                Assert(Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 7) == 7,
                    "transport fixture int value");
                Assert(h.Native.Calls == before + 1, "transport fixture int exactly once");
                NativeCallV1 request = h.Native.LastRequest;
                Assert(request.Size == NativeCallV1.ByteSize && request.Version == NativeCallV1.RecordVersion
                    && request.Flags == 0 && request.Status == 0 && request.Reserved == 0
                    && request.TimeoutMilliseconds == Sentinel.NativeCalls.DefaultTimeoutMilliseconds
                    && request.NativeId == FixtureWireIds[0]
                    && request.ArgumentCount == 1 && request.ReturnCount == 1,
                    "transport fixture int request shape");

                before = h.Native.Calls;
                Rage.Vector3 echoed = Rage.Native.NativeFunction.CallByName<Rage.Vector3>(
                    "SentinelFixtureVector3", new Rage.Vector3(1f, 2f, 3f));
                Assert(echoed.X == 1f && echoed.Y == 2f && echoed.Z == 3f, "transport fixture Vector3 value");
                Assert(h.Native.Calls == before + 1, "transport fixture Vector3 exactly once");
                Assert(h.Native.LastRequest.NativeId == FixtureWireIds[4]
                    && h.Native.LastRequest.ArgumentCount == 3 && h.Native.LastRequest.ReturnCount == 3,
                    "transport fixture Vector3 request shape");

                // Service statuses propagate verbatim, once each, with
                // MayHaveStarted from the response StartedFlag.
                NativeCallStatus[] statuses = new NativeCallStatus[]
                {
                    NativeCallStatus.TimedOut, NativeCallStatus.NotReady,
                    NativeCallStatus.BadSignature, NativeCallStatus.Unsupported,
                    NativeCallStatus.Fault
                };
                for (int index = 0; index < statuses.Length; index++)
                {
                    NativeCallStatus serviceStatus = statuses[index];
                    h.Native.Status = serviceStatus;
                    before = h.Native.Calls;
                    Rage.Native.NativeCallException ex = ExpectNative(
                        delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                        serviceStatus, "transport propagates " + serviceStatus);
                    Assert(ex.Operation == "NativeFunction.SentinelFixtureBoolean" && ex.MayHaveStarted,
                        "transport propagates " + serviceStatus + " operation/started");
                    Assert(h.Native.Calls == before + 1,
                        "transport propagates " + serviceStatus + " not exactly once");
                }
                h.Native.Status = NativeCallStatus.Ok;

                // Same status with StartedFlag clear reports not started.
                h.Native.Status = NativeCallStatus.Unsupported;
                h.Native.Mutate = delegate(NativeCallV1 response)
                {
                    response.Flags = 0;
                    return response;
                };
                before = h.Native.Calls;
                Rage.Native.NativeCallException notStarted = ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    NativeCallStatus.Unsupported, "transport unstarted Unsupported");
                Assert(!notStarted.MayHaveStarted && h.Native.Calls == before + 1,
                    "transport unstarted Unsupported started/count");
                h.Native.Mutate = null;
                h.Native.Status = NativeCallStatus.Ok;
            }
        }

        private static void StringLifetimeInternCallReadOrder()
        {
            Harness h = new Harness();
            List<string> events = new List<string>();
            h.Table.Events = events;
            h.Native.Events = events;
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                string result = Rage.Native.NativeFunction.CallByName<string>(
                    "SentinelFixtureString", "lifetime-text");
                Assert(result == "lifetime-text", "string lifetime resolved value");
                Assert(events.Count == 3 && events[0] == "intern" && events[1] == "service"
                    && events[2] == "read", "string lifetime Intern/call/Read order");
                Assert(h.Table.InternCalls == 1 && h.Table.ReadCalls == 1 && h.Native.Calls == 1,
                    "string lifetime call counts");
                Assert(h.Table.LastInternValue == "lifetime-text", "string lifetime Intern value");
                ulong firstId = h.Table.LastIssuedId;
                Assert(firstId != 0 && (firstId >> 32) != 0, "string lifetime id full width");
                Assert(h.Native.LastRequest.Arguments.Slot00 == firstId,
                    "string lifetime id in argument slot");
                Assert(h.Native.LastResponse.Returns.Slot00 == firstId,
                    "string lifetime id in return slot");
                Assert(h.Table.LastReadId == firstId, "string lifetime Read id");

                string second = Rage.Native.NativeFunction.CallByName<string>(
                    "SentinelFixtureString", "second-lifetime");
                Assert(second == "second-lifetime", "string lifetime second value");
                Assert(events.Count == 6 && events[3] == "intern" && events[4] == "service"
                    && events[5] == "read", "string lifetime second Intern/call/Read order");
                Assert(h.Table.LastIssuedId != firstId, "string lifetime second distinct id");
            }
        }

        // ----------------------------------------------------------------
        // Fixture echo entries
        // ----------------------------------------------------------------

        // Fixture values are called by exact name only, generic and Type
        // forms.  Fixtures have no offset or hash addressing.
        private static void FixtureEchoAllKindsByExactName()
        {
            Harness h = new Harness();
            float negativeZero = FloatFromBits(0x80000000u);
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                // Int32
                Assert(Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", -5) == -5, "fixture int by name");
                Assert(h.Native.LastRequest.NativeId == FixtureWireIds[0], "fixture int wire id");
                Assert(h.Native.LastRequest.Arguments.Slot00 == 0xFFFFFFFFFFFFFFFBUL, "fixture int sign extension");
                Assert(Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", int.MinValue) == int.MinValue,
                    "fixture int by name min value");
                Assert(Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 42) == 42, "fixture int by name 42");
                object boxedInt = Rage.Native.NativeFunction.CallByName("SentinelFixtureInt32", typeof(int), -7);
                Assert(boxedInt is int && (int)boxedInt == -7, "fixture int Type by name boxed");

                // UInt32
                Assert(Rage.Native.NativeFunction.CallByName<uint>("SentinelFixtureUInt32", 4000000000u) == 4000000000u,
                    "fixture uint by name");
                Assert(h.Native.LastRequest.NativeId == FixtureWireIds[1], "fixture uint wire id");
                Assert(h.Native.LastRequest.Arguments.Slot00 == 4000000000UL, "fixture uint zero extension");
                Assert(Rage.Native.NativeFunction.CallByName<uint>("SentinelFixtureUInt32", 0u) == 0u, "fixture uint by name zero");
                Assert(Rage.Native.NativeFunction.CallByName<uint>("SentinelFixtureUInt32", uint.MaxValue) == uint.MaxValue,
                    "fixture uint by name max");
                object boxedUint = Rage.Native.NativeFunction.CallByName("SentinelFixtureUInt32", typeof(uint), 11u);
                Assert(boxedUint is uint && (uint)boxedUint == 11u, "fixture uint Type by name boxed");

                // Single
                Assert(Rage.Native.NativeFunction.CallByName<float>("SentinelFixtureSingle", 1.5f) == 1.5f, "fixture float by name");
                Assert(h.Native.LastRequest.NativeId == FixtureWireIds[2], "fixture float wire id");
                Assert(h.Native.LastRequest.Arguments.Slot00 == (ulong)FloatBits(1.5f), "fixture float low32 bits");
                float echoedNegativeZero = Rage.Native.NativeFunction.CallByName<float>("SentinelFixtureSingle", negativeZero);
                Assert(FloatBits(echoedNegativeZero) == 0x80000000u, "fixture float negative zero preserved");
                Assert(h.Native.LastRequest.Arguments.Slot00 == 0x80000000UL, "fixture float negative zero slot");
                Assert(Rage.Native.NativeFunction.CallByName<float>("SentinelFixtureSingle", -12.25f) == -12.25f,
                    "fixture float by name negative");
                object boxedFloat = Rage.Native.NativeFunction.CallByName("SentinelFixtureSingle", typeof(float), 2.5f);
                Assert(boxedFloat is float && (float)boxedFloat == 2.5f, "fixture float Type by name boxed");

                // Boolean
                Assert(Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true), "fixture bool by name");
                Assert(h.Native.LastRequest.NativeId == FixtureWireIds[3], "fixture bool wire id");
                Assert(!Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", false), "fixture bool by name false");
                Assert(Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true), "fixture bool by name true again");
                object boxedBool = Rage.Native.NativeFunction.CallByName("SentinelFixtureBoolean", typeof(bool), false);
                Assert(boxedBool is bool && !(bool)boxedBool, "fixture bool Type by name boxed");

                // Vector3: one argument expanding to three slots in each direction.
                Rage.Vector3 vec = new Rage.Vector3(1f, -2f, 3.5f);
                Rage.Vector3 echoed = Rage.Native.NativeFunction.CallByName<Rage.Vector3>("SentinelFixtureVector3", vec);
                Assert(echoed.X == 1f && echoed.Y == -2f && echoed.Z == 3.5f, "fixture Vector3 by name");
                Assert(h.Native.LastRequest.NativeId == FixtureWireIds[4], "fixture Vector3 wire id");
                Assert(h.Native.LastRequest.ArgumentCount == 3 && h.Native.LastRequest.ReturnCount == 3, "fixture Vector3 counts");
                Assert(h.Native.LastRequest.Arguments.Slot00 == (ulong)FloatBits(1f)
                    && h.Native.LastRequest.Arguments.Slot01 == (ulong)FloatBits(-2f)
                    && h.Native.LastRequest.Arguments.Slot02 == (ulong)FloatBits(3.5f), "fixture Vector3 slots");
                Rage.Vector3 vec2 = new Rage.Vector3(0.25f, negativeZero, 90f);
                Rage.Vector3 echoed2 = Rage.Native.NativeFunction.CallByName<Rage.Vector3>("SentinelFixtureVector3", vec2);
                Assert(echoed2.X == 0.25f && FloatBits(echoed2.Y) == 0x80000000u && echoed2.Z == 90f,
                    "fixture Vector3 by name preserves components");
                Rage.Vector3 echoed3 = Rage.Native.NativeFunction.CallByName<Rage.Vector3>("SentinelFixtureVector3", vec);
                Assert(echoed3.X == vec.X && echoed3.Y == vec.Y && echoed3.Z == vec.Z, "fixture Vector3 by name again");
                object boxedVec = Rage.Native.NativeFunction.CallByName("SentinelFixtureVector3", typeof(Rage.Vector3), vec);
                Assert(boxedVec is Rage.Vector3, "fixture Vector3 Type by name boxed type");
                Rage.Vector3 boxedVecValue = (Rage.Vector3)boxedVec;
                Assert(boxedVecValue.X == vec.X && boxedVecValue.Y == vec.Y && boxedVecValue.Z == vec.Z,
                    "fixture Vector3 Type by name boxed value");

                // String
                Assert(Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "alpha") == "alpha",
                    "fixture string by name");
                Assert(Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "beta") == "beta",
                    "fixture string by name beta");
                Assert(Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "gamma") == "gamma",
                    "fixture string by name gamma");
                Assert(Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "delta") == "delta",
                    "fixture string by name delta");
                object boxedString = Rage.Native.NativeFunction.CallByName("SentinelFixtureString", typeof(string), "epsilon");
                Assert(boxedString is string && (string)boxedString == "epsilon", "fixture string Type by name boxed");
            }
        }

        private static void FixtureStringEchoTableOnceAndHighIdRetained()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                string result = Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "fixture-text");
                Assert(result == "fixture-text", "string echo resolved value");
                Assert(h.Table.InternCalls == 1, "string echo Intern called once");
                Assert(h.Table.ReadCalls == 1, "string echo Read called once");
                Assert(h.Table.LastIssuedId != 0UL && (h.Table.LastIssuedId >> 32) != 0UL,
                    "string table issued a wide high-bit id");
                Assert(h.Native.LastRequest.Arguments.Slot00 == h.Table.LastIssuedId,
                    "string id retained at full width in argument slot");
                NativeCallV1 copiedResponse = h.Native.LastResponse;
                Assert(copiedResponse.Returns.Slot00 == h.Table.LastIssuedId,
                    "string id echoed at full width");
                Assert(h.Native.LastRequest.NativeId == FixtureWireIds[5], "string fixture wire id");
                Assert(h.Table.LastInternValue == "fixture-text", "string Intern value");
                Assert(h.Table.LastReadId == h.Table.LastIssuedId, "string Read id");

                ulong firstId = h.Table.LastIssuedId;
                string second = Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "second-text");
                Assert(second == "second-text", "string echo second value");
                Assert(h.Table.InternCalls == 2 && h.Table.ReadCalls == 2, "string echo second call counts");
                Assert(h.Table.LastIssuedId != firstId, "string table issued a distinct second id");

                Assert(Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "") == "",
                    "string echo empty string");
            }
        }

        private static void FixtureSchemaAndValuesRejectPreService()
        {
            Harness h = new Harness();
            Rage.Vector3 vec = new Rage.Vector3(1f, 2f, 3f);
            string nullText = null;
            NativeCallStatus[] badSig = new NativeCallStatus[] { NativeCallStatus.BadSignature };
            NativeCallStatus[] badSigOrInvalid = new NativeCallStatus[]
            {
                NativeCallStatus.BadSignature, NativeCallStatus.InvalidArgument
            };
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32"); },
                    badSig, h, "fixture int zero arguments");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1, 2); },
                    badSig, h, "fixture int two arguments");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", "text"); },
                    badSig, h, "fixture int string argument");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1u); },
                    badSig, h, "fixture int uint argument");
                ExpectPreService(
                    delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", new Sentinel.ModelKey(1UL)); },
                    badSig, h, "fixture int ModelKey argument");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureInt32", 1); },
                    badSig, h, "fixture int string return type");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<float>("SentinelFixtureInt32", 1); },
                    badSig, h, "fixture int float return type");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<Rage.Vector3>("SentinelFixtureBoolean", true); },
                    badSig, h, "fixture bool Vector3 return type");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureVector3", vec); },
                    badSig, h, "fixture Vector3 bool return type");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<float>("SentinelFixtureSingle", 1); },
                    badSig, h, "fixture float int argument");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", 1); },
                    badSig, h, "fixture bool int argument");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<Rage.Vector3>("SentinelFixtureVector3", 1f, 2f, 3f); },
                    badSig, h, "fixture Vector3 three float arguments");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<Rage.Vector3>("SentinelFixtureVector3", 1); },
                    badSig, h, "fixture Vector3 int argument");
                ExpectPreService(
                    delegate { Rage.Native.NativeFunction.CallByName<float>("SentinelFixtureSingle", float.NaN); },
                    new NativeCallStatus[] { NativeCallStatus.InvalidArgument }, h, "fixture float NaN");
                ExpectPreService(
                    delegate
                    {
                        Rage.Native.NativeFunction.CallByName<Rage.Vector3>(
                            "SentinelFixtureVector3", new Rage.Vector3(0f, float.PositiveInfinity, 0f));
                    },
                    new NativeCallStatus[] { NativeCallStatus.InvalidArgument }, h, "fixture Vector3 infinity");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", nullText); },
                    new NativeCallStatus[] { NativeCallStatus.InvalidArgument }, h, "fixture string null");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<decimal>("SentinelFixtureInt32", 1); },
                    badSigOrInvalid, h, "fixture int decimal return type");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<double>("SentinelFixtureSingle", 1.5f); },
                    badSigOrInvalid, h, "fixture float double return type");
            }
            Assert(h.Native.Calls == 0, "fixture schema rejects reached service");
            Assert(h.Table.InternCalls == 0 && h.Table.ReadCalls == 0, "fixture schema rejects touched string table");
        }

        private static void EnterFixtureNullStringTableRejected()
        {
            Harness h = new Harness();
            bool threw = false;
            try
            {
                Rage.LocalCompatibility.EnterFixture(h.Context, null);
            }
            catch (ArgumentNullException)
            {
                threw = true;
            }
            Assert(threw, "EnterFixture null string table must throw ArgumentNullException");
            // The rejected enter must not leave a binding behind.
            ExpectGameUnbound("after rejected EnterFixture Game");
            ExpectNative(
                delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1); },
                NativeCallStatus.Unsupported, "after rejected EnterFixture native");
            Assert(h.Native.Calls == 0, "rejected EnterFixture contacted native service");
        }

        // ----------------------------------------------------------------
        // NativeArgument conversions and packer
        // ----------------------------------------------------------------

        private static void NativeArgumentImplicitConversionsAndForbiddenTypes()
        {
            FakeStringTable table = new FakeStringTable();
            int i = -3;
            uint u = 4000000000u;
            float f = 2.5f;
            bool b = true;
            Rage.Vector3 v = new Rage.Vector3(4f, 5f, 6f);
            string s = "implicit";
            Sentinel.ModelKey m = new Sentinel.ModelKey(0xFEDCBA9876543210UL);

            Rage.Native.NativeArgument[] arguments = new Rage.Native.NativeArgument[] { i, u, f, b, v, s, m };
            NativeArgumentSlotsV1 slots;
            uint count;
            NativeCallStatus status = Rage.Native.NativeArgumentPacker.Pack(arguments, table, out slots, out count);
            Assert(status == NativeCallStatus.Ok, "implicit conversions pack status");
            Assert(count == 9u, "implicit conversions pack count");
            Assert(slots.Slot00 == 0xFFFFFFFFFFFFFFFDUL, "implicit int sign extension");
            Assert(slots.Slot01 == 4000000000UL, "implicit uint zero extension");
            Assert(slots.Slot02 == (ulong)FloatBits(2.5f), "implicit float bits");
            Assert(slots.Slot03 == 1UL, "implicit bool");
            Assert(slots.Slot04 == (ulong)FloatBits(4f) && slots.Slot05 == (ulong)FloatBits(5f)
                && slots.Slot06 == (ulong)FloatBits(6f), "implicit Vector3 expansion");
            Assert(slots.Slot07 == table.LastIssuedId && table.InternCalls == 1, "implicit string interned");
            Assert(slots.Slot08 == m.Value, "implicit ModelKey full width");

            // Reflection: required implicit operators exist, raw pointer-shaped
            // conversions do not.
            List<Type> parameterTypes = new List<Type>();
            MethodInfo[] methods = typeof(Rage.Native.NativeArgument).GetMethods(BindingFlags.Public | BindingFlags.Static);
            foreach (MethodInfo method in methods)
            {
                if (method.Name == "op_Implicit")
                {
                    ParameterInfo[] parameters = method.GetParameters();
                    Assert(parameters.Length == 1, "implicit operator arity");
                    parameterTypes.Add(parameters[0].ParameterType);
                }
            }
            Assert(parameterTypes.Contains(typeof(int)), "implicit operator int missing");
            Assert(parameterTypes.Contains(typeof(uint)), "implicit operator uint missing");
            Assert(parameterTypes.Contains(typeof(float)), "implicit operator float missing");
            Assert(parameterTypes.Contains(typeof(bool)), "implicit operator bool missing");
            Assert(parameterTypes.Contains(typeof(Rage.Vector3)), "implicit operator Vector3 missing");
            Assert(parameterTypes.Contains(typeof(string)), "implicit operator string missing");
            Assert(parameterTypes.Contains(typeof(Sentinel.ModelKey)), "implicit operator ModelKey missing");
            Assert(!parameterTypes.Contains(typeof(IntPtr)), "implicit operator IntPtr must not exist");
            Assert(!parameterTypes.Contains(typeof(ulong)), "implicit operator ulong must not exist");

            ConstructorInfo[] constructors =
                typeof(Rage.Native.NativeArgument).GetConstructors(BindingFlags.Public | BindingFlags.Instance);
            foreach (ConstructorInfo constructor in constructors)
            {
                foreach (ParameterInfo parameter in constructor.GetParameters())
                {
                    Assert(parameter.ParameterType != typeof(IntPtr), "NativeArgument IntPtr constructor must not exist");
                    Assert(parameter.ParameterType != typeof(ulong), "NativeArgument ulong constructor must not exist");
                }
            }

            Assert(table is MarshalByRefObject, "string table fake marshals by ref");
        }

        private static void PackerMixedKindsCanonicalSlots()
        {
            FakeStringTable table = new FakeStringTable();
            float negativeZero = FloatFromBits(0x80000000u);
            Rage.Native.NativeArgument[] arguments = new Rage.Native.NativeArgument[]
            {
                -1, uint.MaxValue, negativeZero, true, false,
                new Rage.Vector3(-12.5f, 0.25f, 90f), "abc", new Sentinel.ModelKey(0xFEDCBA9876543210UL)
            };
            NativeArgumentSlotsV1 slots;
            uint count;
            NativeCallStatus status = Rage.Native.NativeArgumentPacker.Pack(arguments, table, out slots, out count);
            Assert(status == NativeCallStatus.Ok, "packer mixed status");
            Assert(count == 10u, "packer mixed count");
            Assert(slots.Slot00 == 0xFFFFFFFFFFFFFFFFUL, "packer int -1 sign extension");
            Assert(slots.Slot01 == 0x00000000FFFFFFFFUL, "packer uint zero extension");
            Assert(slots.Slot02 == 0x80000000UL, "packer float negative zero low32 only");
            Assert(slots.Slot03 == 1UL && slots.Slot04 == 0UL, "packer bool slots");
            Assert((slots.Slot05 >> 32) == 0UL && (slots.Slot06 >> 32) == 0UL && (slots.Slot07 >> 32) == 0UL,
                "packer Vector3 upper bits zero");
            Assert(slots.Slot05 == (ulong)FloatBits(-12.5f), "packer Vector3 X bits");
            Assert(slots.Slot06 == (ulong)FloatBits(0.25f), "packer Vector3 Y bits");
            Assert(slots.Slot07 == (ulong)FloatBits(90f), "packer Vector3 Z bits");
            Assert(slots.Slot08 == table.LastIssuedId && (slots.Slot08 >> 32) != 0UL, "packer string id full width");
            Assert(slots.Slot09 == 0xFEDCBA9876543210UL, "packer ModelKey full width");
            Assert(slots.Slot10 == 0UL && slots.Slot31 == 0UL, "packer unused slots zero");
            Assert(table.InternCalls == 1 && table.LastInternValue == "abc", "packer string Intern once");

            // Two strings: one Intern each, distinct slots.
            Rage.Native.NativeArgument[] twoStrings = new Rage.Native.NativeArgument[] { "one", "two" };
            status = Rage.Native.NativeArgumentPacker.Pack(twoStrings, table, out slots, out count);
            Assert(status == NativeCallStatus.Ok && count == 2u, "packer two strings");
            Assert(table.InternCalls == 3, "packer two strings Intern count");
            Assert(slots.Slot00 != slots.Slot01, "packer two strings distinct ids");
            string readBack;
            Assert(table.Read(slots.Slot00, out readBack) == NativeCallStatus.Ok && readBack == "one",
                "packer first string id resolves");
            Assert(table.Read(slots.Slot01, out readBack) == NativeCallStatus.Ok && readBack == "two",
                "packer second string id resolves");

            // Empty pack.
            status = Rage.Native.NativeArgumentPacker.Pack(
                new Rage.Native.NativeArgument[0], table, out slots, out count);
            Assert(status == NativeCallStatus.Ok && count == 0u, "packer empty");
            Assert(slots.Slot00 == 0UL && slots.Slot31 == 0UL, "packer empty slots zero");
        }

        private static void PackerStringTableValidation()
        {
            NativeArgumentSlotsV1 slots;
            uint count;
            Rage.Native.NativeArgument[] oneString = new Rage.Native.NativeArgument[] { "x" };

            FakeStringTable faultTable = new FakeStringTable();
            faultTable.NextInternStatus = NativeCallStatus.Fault;
            NativeCallStatus status = Rage.Native.NativeArgumentPacker.Pack(oneString, faultTable, out slots, out count);
            Assert(status == NativeCallStatus.Fault, "packer propagates table Fault status");
            Assert(faultTable.InternCalls == 1, "packer Fault table called once");

            FakeStringTable zeroTable = new FakeStringTable();
            zeroTable.InternReturnsZeroId = true;
            status = Rage.Native.NativeArgumentPacker.Pack(oneString, zeroTable, out slots, out count);
            Assert(status == NativeCallStatus.InvalidArgument, "packer rejects zero string id");
            Assert(zeroTable.InternCalls == 1, "packer zero-id table called once");

            FakeStringTable unknownTable = new FakeStringTable();
            unknownTable.NextInternStatus = (NativeCallStatus)999;
            status = Rage.Native.NativeArgumentPacker.Pack(oneString, unknownTable, out slots, out count);
            Assert(status == NativeCallStatus.BadState || status == NativeCallStatus.InvalidArgument,
                "packer rejects unknown table status, actual=" + status);
            Assert(unknownTable.InternCalls == 1, "packer unknown-status table called once");

            status = Rage.Native.NativeArgumentPacker.Pack(oneString, null, out slots, out count);
            Assert(status == NativeCallStatus.Unsupported, "packer string with null table");

            Rage.Native.NativeArgument[] noString = new Rage.Native.NativeArgument[] { 1, true };
            status = Rage.Native.NativeArgumentPacker.Pack(noString, null, out slots, out count);
            Assert(status == NativeCallStatus.Ok && count == 2u, "packer no string with null table");

            FakeStringTable throwingTable = new FakeStringTable();
            throwingTable.ThrowOnIntern = true;
            bool threw = false;
            try
            {
                Rage.Native.NativeArgumentPacker.Pack(oneString, throwingTable, out slots, out count);
            }
            catch (InvalidOperationException)
            {
                threw = true;
            }
            Assert(threw, "packer table exception propagates");
            Assert(throwingTable.InternCalls == 1, "packer table exception not retried");
        }

        private static void PackerCapacityBoundsBeforeIntern()
        {
            FakeStringTable table = new FakeStringTable();
            NativeArgumentSlotsV1 slots;
            uint count;

            Rage.Native.NativeArgument[] exactly32 = new Rage.Native.NativeArgument[32];
            for (int index = 0; index < exactly32.Length; index++) exactly32[index] = index;
            NativeCallStatus status = Rage.Native.NativeArgumentPacker.Pack(exactly32, table, out slots, out count);
            Assert(status == NativeCallStatus.Ok && count == 32u, "packer exactly 32 scalars");
            Assert(slots.Slot00 == 0UL && slots.Slot31 == 31UL, "packer exactly 32 slot values");

            Rage.Native.NativeArgument[] thirtyThree = new Rage.Native.NativeArgument[33];
            thirtyThree[0] = "capacity-string";
            for (int index = 1; index < thirtyThree.Length; index++) thirtyThree[index] = index;
            int internBefore = table.InternCalls;
            status = Rage.Native.NativeArgumentPacker.Pack(thirtyThree, table, out slots, out count);
            Assert(status == NativeCallStatus.Bounds, "packer 33 slots Bounds");
            Assert(table.InternCalls == internBefore, "packer 33 slots must not Intern");

            // String + 29 ints + Vector3 needs 33 slots: Bounds before Intern.
            List<Rage.Native.NativeArgument> crossing = new List<Rage.Native.NativeArgument>();
            crossing.Add("crossing-string");
            for (int index = 0; index < 29; index++) crossing.Add(index);
            crossing.Add(new Rage.Vector3(1f, 2f, 3f));
            internBefore = table.InternCalls;
            status = Rage.Native.NativeArgumentPacker.Pack(crossing.ToArray(), table, out slots, out count);
            Assert(status == NativeCallStatus.Bounds, "packer Vector3 crossing 32 Bounds");
            Assert(table.InternCalls == internBefore, "packer Vector3 crossing must not Intern");

            // String + 28 ints + Vector3 needs exactly 32 slots: Ok.
            List<Rage.Native.NativeArgument> exactVector = new List<Rage.Native.NativeArgument>();
            exactVector.Add("exact-string");
            for (int index = 0; index < 28; index++) exactVector.Add(index);
            exactVector.Add(new Rage.Vector3(7f, 8f, 9f));
            status = Rage.Native.NativeArgumentPacker.Pack(exactVector.ToArray(), table, out slots, out count);
            Assert(status == NativeCallStatus.Ok && count == 32u, "packer Vector3 exactly 32");
            Assert(table.InternCalls == internBefore + 1, "packer Vector3 exactly 32 Interns once");
            Assert(slots.Slot29 == (ulong)FloatBits(7f) && slots.Slot30 == (ulong)FloatBits(8f)
                && slots.Slot31 == (ulong)FloatBits(9f), "packer Vector3 exactly 32 tail slots");
        }

        private static void PackerRejectsInvalidArgumentsBeforeIntern()
        {
            FakeStringTable table = new FakeStringTable();
            NativeArgumentSlotsV1 slots;
            uint count;
            string nullText = null;

            NativeCallStatus status = Rage.Native.NativeArgumentPacker.Pack(
                (Rage.Native.NativeArgument[])null, table, out slots, out count);
            Assert(status == NativeCallStatus.InvalidArgument, "packer null arguments");
            Assert(count == 0u, "packer null arguments count");

            Rage.Native.NativeArgument[] defaultArg = new Rage.Native.NativeArgument[] { new Rage.Native.NativeArgument() };
            status = Rage.Native.NativeArgumentPacker.Pack(defaultArg, table, out slots, out count);
            Assert(status == NativeCallStatus.BadSignature || status == NativeCallStatus.InvalidArgument,
                "packer default argument rejected, actual=" + status);

            Rage.Native.NativeArgument[] badVectorFirst = new Rage.Native.NativeArgument[]
            {
                new Rage.Vector3(float.NaN, 0f, 0f), "after-bad-vector"
            };
            int internBefore = table.InternCalls;
            status = Rage.Native.NativeArgumentPacker.Pack(badVectorFirst, table, out slots, out count);
            Assert(status == NativeCallStatus.InvalidArgument, "packer NaN Vector3 rejected");
            Assert(table.InternCalls == internBefore, "packer NaN Vector3 must not Intern later string");

            float[] infinities = new float[] { float.PositiveInfinity, float.NegativeInfinity };
            foreach (float infinity in infinities)
            {
                Rage.Native.NativeArgument[] badVector = new Rage.Native.NativeArgument[]
                {
                    new Rage.Vector3(0f, infinity, 0f)
                };
                status = Rage.Native.NativeArgumentPacker.Pack(badVector, table, out slots, out count);
                Assert(status == NativeCallStatus.InvalidArgument, "packer infinite Vector3 rejected");
            }

            Rage.Native.NativeArgument[] nullString = new Rage.Native.NativeArgument[] { nullText };
            internBefore = table.InternCalls;
            status = Rage.Native.NativeArgumentPacker.Pack(nullString, table, out slots, out count);
            Assert(status == NativeCallStatus.InvalidArgument, "packer null string rejected");
            Assert(table.InternCalls == internBefore, "packer null string must not Intern");
        }

        // ----------------------------------------------------------------
        // Response validation and service failures
        // ----------------------------------------------------------------

        private static void ResponseTamperYieldsBadStateMayHaveStarted()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.Returns.Slot00 = 2UL; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    "bool return 2");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.Returns.Slot00 = 0x100000001UL; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    "bool return upper bits");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.Returns.Slot00 |= 1UL << 32; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<float>("SentinelFixtureSingle", 1.5f); },
                    "float return upper bits");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.Returns.Slot00 = 0x00000000FFFFFFFBUL; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", -5); },
                    "int return bad sign extension");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.Returns.Slot00 |= 1UL << 32; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<uint>("SentinelFixtureUInt32", 7u); },
                    "uint return upper bits");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.Returns.Slot01 |= 1UL << 40; return response; },
                    delegate
                    {
                        Rage.Native.NativeFunction.CallByName<Rage.Vector3>(
                            "SentinelFixtureVector3", new Rage.Vector3(1f, 2f, 3f));
                    },
                    "Vector3 return upper bits");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.Returns.Slot00 = 0UL; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "tamper-zero"); },
                    "string return zero id");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.Returns.Slot00 = 0xF222222222222222UL; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "tamper-unknown"); },
                    "string return unknown id");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.ReturnCount++; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    "return count incremented");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.ReturnCount = 0; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    "return count zeroed");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.Arguments.Slot00++; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    "argument slot tampered");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.Status = 999; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    "status enum invalid");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.NativeId++; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    "native id tampered");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.TimeoutMilliseconds++; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    "timeout tampered");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.Reserved = 1; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    "reserved tampered");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.Flags = 3; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    "flags extra bits tampered");
                ExpectTamper(h,
                    delegate(NativeCallV1 response) { response.Returns.Slot07 = 99UL; return response; },
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    "unused return slot nonzero");
            }
        }

        private static void ServiceFaultStatusAndExceptionNoRetry()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                h.Native.Status = NativeCallStatus.Fault;
                int before = h.Native.Calls;
                Rage.Native.NativeCallException ex = ExpectNative(
                    delegate { Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true); },
                    NativeCallStatus.Fault, "service Fault status");
                Assert(ex.MayHaveStarted, "service Fault may-have-started");
                Assert(h.Native.Calls == before + 1, "service Fault retried");
                h.Native.Status = NativeCallStatus.Ok;

                h.Native.Throw = true;
                before = h.Native.Calls;
                bool threw = false;
                try
                {
                    Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true);
                }
                catch (InvalidOperationException exception)
                {
                    threw = exception.Message.Contains("synthetic native service fault");
                }
                Assert(threw, "service exception propagates unchanged");
                Assert(h.Native.Calls == before + 1, "service exception retried");
                h.Native.Throw = false;
            }
        }

        private static void StringTableExceptionPropagatesOnceNoRetry()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                h.Table.ThrowOnIntern = true;
                int serviceBefore = h.Native.Calls;
                int internBefore = h.Table.InternCalls;
                bool threw = false;
                try
                {
                    Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "boom");
                }
                catch (InvalidOperationException)
                {
                    threw = true;
                }
                Assert(threw, "Intern exception propagates");
                Assert(h.Table.InternCalls == internBefore + 1, "Intern exception retried");
                Assert(h.Native.Calls == serviceBefore, "Intern failure contacted native service");
                h.Table.ThrowOnIntern = false;

                h.Table.ThrowOnRead = true;
                serviceBefore = h.Native.Calls;
                int readBefore = h.Table.ReadCalls;
                threw = false;
                try
                {
                    Rage.Native.NativeFunction.CallByName<string>("SentinelFixtureString", "read-boom");
                }
                catch (InvalidOperationException)
                {
                    threw = true;
                }
                Assert(threw, "Read exception propagates");
                Assert(h.Table.ReadCalls == readBefore + 1, "Read exception retried");
                Assert(h.Native.Calls == serviceBefore + 1, "Read failure must follow exactly one service call");
                h.Table.ThrowOnRead = false;
            }
        }

        // ----------------------------------------------------------------
        // Catalog
        // ----------------------------------------------------------------

        private static void CatalogEntriesDisabledImmutableAndTuples()
        {
            // Main catalog: exactly the seven title candidates, in order,
            // each as a disabled, unrouted tuple with recorded provenance.
            Rage.Native.NativeCallSignature[] entries = Rage.Native.NativeCatalog.GetEntries();
            Assert(entries != null && entries.Length == 7, "main catalog must contain exactly seven entries");

            for (int index = 0; index < entries.Length; index++)
            {
                Rage.Native.NativeCallSignature entry = entries[index];
                Assert(entry != null, "main catalog entry null index=" + index);
                Assert((ulong)entry.Offset == (ulong)TitleOffsets[index],
                    "main catalog offset index=" + index);
                Assert(entry.ColdPathImmediate == TitleColdPathImmediates[index],
                    "main catalog cold-path immediate index=" + index);
                Assert(entry.ArgumentCount == TitleArgumentCounts[index],
                    "main catalog argument count index=" + index);
                Assert(entry.ReturnCount == TitleReturnCounts[index],
                    "main catalog return count index=" + index);
                Assert(entry.ReturnKind == TitleReturnKinds[index],
                    "main catalog return evidence kind index=" + index);
                Assert(!String.IsNullOrEmpty(entry.Source)
                    && !String.IsNullOrEmpty(entry.Locator)
                    && !String.IsNullOrEmpty(entry.Qualification),
                    "main catalog provenance missing index=" + index);
                Assert(entry.Name == null, "main catalog name must be null index=" + index);
                Assert(!entry.Hash.HasValue, "main catalog hash must be null index=" + index);
                Assert(!entry.ProductionEnabled, "main catalog production must be disabled index=" + index);
                Assert(!entry.RouteAvailable, "main catalog route must be unavailable index=" + index);
            }

            Assert(typeof(Rage.Native.NativeCallSignature).GetProperty("NativeId") == null
                && typeof(Rage.Native.NativeCallSignature).GetField("NativeId") == null,
                "main catalog signature must have no NativeId member");

            // Offset lookups hit every row; hash and name lookups never
            // hit, because no row has a proven hash or exact local name.
            for (int index = 0; index < TitleOffsets.Length; index++)
            {
                Rage.Native.NativeCallSignature byOffset;
                Assert(Rage.Native.NativeCatalog.TryGetByOffset(TitleOffsets[index], out byOffset)
                    && byOffset != null
                    && (ulong)byOffset.Offset == (ulong)TitleOffsets[index]
                    && byOffset.ColdPathImmediate == TitleColdPathImmediates[index],
                    "main catalog TryGetByOffset index=" + index);
            }
            for (int index = 0; index < TitleColdPathImmediates.Length; index++)
            {
                Rage.Native.NativeCallSignature unmatched;
                Assert(!Rage.Native.NativeCatalog.TryGetByHash(TitleColdPathImmediates[index], out unmatched)
                    && unmatched == null,
                    "main catalog TryGetByHash must miss cold-path immediate index=" + index);
            }
            {
                Rage.Native.NativeCallSignature unmatched;
                Assert(!Rage.Native.NativeCatalog.TryGetByHash(GetFrameCountHash, out unmatched)
                    && unmatched == null, "main catalog TryGetByHash must miss GET_FRAME_COUNT");
                Assert(!Rage.Native.NativeCatalog.TryGetByHash(0UL, out unmatched) && unmatched == null,
                    "main catalog TryGetByHash must miss zero");
                Assert(!Rage.Native.NativeCatalog.TryGetByName("GET_FRAME_COUNT", out unmatched)
                    && unmatched == null, "main catalog TryGetByName must miss GET_FRAME_COUNT");
                Assert(!Rage.Native.NativeCatalog.TryGetByName("", out unmatched) && unmatched == null,
                    "main catalog TryGetByName must miss empty name");
                Assert(!Rage.Native.NativeCatalog.TryGetByName((string)null, out unmatched) && unmatched == null,
                    "main catalog TryGetByName must miss null name");
                for (int index = 0; index < FixtureNames.Length; index++)
                {
                    Assert(!Rage.Native.NativeCatalog.TryGetByName(FixtureNames[index], out unmatched)
                        && unmatched == null,
                        "main catalog must not contain fixture name " + FixtureNames[index]);
                }
                Assert(!Rage.Native.NativeCatalog.TryGetByOffset(TitleOffsets[0] + 1U, out unmatched)
                    && unmatched == null, "main catalog TryGetByOffset must miss unknown offset");
            }

            // Returned arrays are copies: mutating one cannot reach the
            // catalog tuples.
            Rage.Native.NativeCallSignature[] second = Rage.Native.NativeCatalog.GetEntries();
            Assert(!Object.ReferenceEquals(entries, second), "main catalog must return a copy per call");
            entries[0] = null;
            Rage.Native.NativeCallSignature[] fresh = Rage.Native.NativeCatalog.GetEntries();
            Assert(fresh.Length == 7 && fresh[0] != null
                && (ulong)fresh[0].Offset == (ulong)TitleOffsets[0],
                "main catalog copy mutated through returned array");

            // Separate fixture catalog: exactly the six explicit fixture
            // names with their synthetic fixture ids, and no offset or
            // hash fields at all.
            Rage.Native.FixtureNativeSignature[] fixtureEntries =
                Rage.Native.FixtureNativeCatalog.GetEntries();
            Assert(fixtureEntries != null && fixtureEntries.Length == FixtureNames.Length,
                "fixture catalog entry count");
            AssertNoOrdinaryMember(typeof(Rage.Native.FixtureNativeSignature),
                new string[] { "Offset", "NativeOffset", "Hash", "NativeHash", "NameHash", "ColdPathImmediate" });
            for (int index = 0; index < fixtureEntries.Length; index++)
            {
                Rage.Native.FixtureNativeSignature fixtureEntry = fixtureEntries[index];
                Assert(fixtureEntry != null, "fixture catalog entry null index=" + index);
                Assert(fixtureEntry.Name == FixtureNames[index],
                    "fixture catalog exact name index=" + index);
                Assert(GetUlongMember(fixtureEntry,
                        new string[] { "FixtureId", "FixtureWireId", "WireId", "WireID", "NativeId", "Id" }, "fixture id")
                    == FixtureWireIds[index], "fixture catalog synthetic fixture id index=" + index);
            }
            fixtureEntries[0] = null;
            Rage.Native.FixtureNativeSignature[] freshFixtures =
                Rage.Native.FixtureNativeCatalog.GetEntries();
            Assert(freshFixtures.Length == FixtureNames.Length && freshFixtures[0] != null
                && freshFixtures[0].Name == FixtureNames[0],
                "fixture catalog copy mutated through returned array");
        }

        private static void SevenNativeCandidatesStaySeparateAndUnrouted()
        {
            // The seven stay separate from the fixture catalog: the main
            // catalog tuples above are metadata only, and no title form
            // reaches the native service in any scope.  There is no fake
            // route through the fixture service either: even bound in
            // EnterFixture, every int-return title call is rejected
            // pre-service (routable RVAs BadSignature for int, other
            // known offsets Unsupported, unproven hashes NotFound).
            Rage.Native.NativeCallSignature[] entries = Rage.Native.NativeCatalog.GetEntries();
            Assert(entries.Length == 7, "main catalog exact-seven count");
            for (int index = 0; index < entries.Length; index++)
            {
                Assert((ulong)entries[index].Offset == (ulong)TitleOffsets[index],
                    "separate candidate offset index=" + index);
                Assert(entries[index].ColdPathImmediate == TitleColdPathImmediates[index],
                    "separate candidate cold-path immediate index=" + index);
                Assert(entries[index].ArgumentCount == TitleArgumentCounts[index]
                    && entries[index].ReturnCount == TitleReturnCounts[index]
                    && entries[index].ReturnKind == TitleReturnKinds[index],
                    "separate candidate tuple index=" + index);
                Assert(!String.IsNullOrEmpty(entries[index].Source)
                    && !String.IsNullOrEmpty(entries[index].Locator)
                    && !String.IsNullOrEmpty(entries[index].Qualification),
                    "separate candidate provenance index=" + index);
                Assert(!entries[index].ProductionEnabled && !entries[index].RouteAvailable,
                    "separate candidate must stay disabled and unrouted index=" + index);
                Assert(entries[index].Name == null && !entries[index].Hash.HasValue,
                    "separate candidate must have no proven name or hash index=" + index);
            }
            entries[0] = null;
            Assert(Rage.Native.NativeCatalog.GetEntries().Length == 7
                && Rage.Native.NativeCatalog.GetEntries()[0] != null,
                "separate candidate array mutation escaped");

            // int-return title calls unrouted in a plain Enter scope as
            // well as in EnterFixture: routable RVAs -> BadSignature,
            // metadata-only offsets -> Unsupported.  The supported
            // zero-arg long/ulong/object RVA form is covered separately.
            Harness plain = new Harness();
            using (Rage.LocalCompatibility.Enter(plain.Context))
            {
                for (int index = 0; index < TitleOffsets.Length; index++)
                {
                    uint offset = TitleOffsets[index];
                    NativeCallStatus expected = IsRoutableOffset(offset)
                        ? NativeCallStatus.BadSignature : NativeCallStatus.Unsupported;
                    ExpectNative(delegate { Rage.Native.NativeFunction.Call<int>(offset); },
                        expected, "Enter exact title offset index=" + index);
                }
            }
            Assert(plain.Native.Calls == 0, "Enter title candidate reached service");

            Harness h = new Harness();
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                for (int index = 0; index < TitleOffsets.Length; index++)
                {
                    uint offset = TitleOffsets[index];
                    ulong immediate = TitleColdPathImmediates[index];
                    ExpectPreService(delegate { Rage.Native.NativeFunction.Call<int>(offset); },
                        new NativeCallStatus[] { IsRoutableOffset(offset)
                            ? NativeCallStatus.BadSignature : NativeCallStatus.Unsupported }, h,
                        "fixture-scope exact title offset index=" + index);
                    ExpectPreService(delegate { Rage.Native.NativeFunction.CallHash<int>(immediate); },
                        new NativeCallStatus[] { NativeCallStatus.NotFound }, h,
                        "fixture-scope cold-path immediate as hash index=" + index);
                }

                ExpectPreService(delegate { Rage.Native.NativeFunction.CallHash<int>(GetFrameCountHash); },
                    new NativeCallStatus[] { NativeCallStatus.NotFound }, h,
                    "fixture-scope GET_FRAME_COUNT hash unrouted");
                ExpectPreService(delegate { Rage.Native.NativeFunction.CallByName<int>("GET_FRAME_COUNT"); },
                    new NativeCallStatus[] { NativeCallStatus.NotFound }, h,
                    "fixture-scope GET_FRAME_COUNT name unrouted");

                // The fixture service is genuinely bound in this scope:
                // an exact fixture name by CallByName routes, and it
                // still does not admit any int-return title form afterwards.
                Assert(Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 9) == 9,
                    "fixture-scope exact fixture name still routes");
                Assert(h.Native.Calls == 1, "fixture-scope fixture call count");
                ExpectPreService(delegate { Rage.Native.NativeFunction.Call<int>(TitleOffsets[3]); },
                    new NativeCallStatus[] { NativeCallStatus.BadSignature }, h,
                    "fixture-scope routable offset int after fixture call unrouted");
                Assert(h.Native.Calls == 1, "title candidate reached fixture service after fixture call");
            }
            Assert(h.Native.Calls == 1, "unrouted candidate reached service");
        }

        // ----------------------------------------------------------------
        // Nesting and threads
        // ----------------------------------------------------------------

        private static void NestedScopesRestoreOuterLifo()
        {
            Harness outer = new Harness();
            Harness inner = new Harness();
            outer.Game.FrameCountValue = 111UL;
            inner.Game.FrameCountValue = 222UL;

            IDisposable outerScope = Rage.LocalCompatibility.EnterFixture(outer.Context, outer.Table);
            try
            {
                Assert(Rage.Game.FrameCount == 111u, "nested outer Game");

                IDisposable innerEnter = Rage.LocalCompatibility.Enter(inner.Context);
                try
                {
                    Assert(Rage.Game.FrameCount == 222u, "nested inner Enter Game");
                    ExpectNative(
                        delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1); },
                        NativeCallStatus.Unsupported, "nested inner Enter native denied");
                }
                finally
                {
                    innerEnter.Dispose();
                }
                // Double-dispose must not pop the outer fixture scope.
                innerEnter.Dispose();
                Assert(Rage.Game.FrameCount == 111u, "nested outer restored after inner Enter");
                Assert(Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 3) == 3,
                    "nested outer fixture restored");
                Assert(outer.Native.Calls == 1 && inner.Native.Calls == 0, "nested outer fixture service");

                IDisposable innerFixture = Rage.LocalCompatibility.EnterFixture(inner.Context, inner.Table);
                try
                {
                    Assert(Rage.Game.FrameCount == 222u, "nested inner fixture Game");
                    Assert(Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 4) == 4,
                        "nested inner fixture call");
                    Assert(inner.Native.Calls == 1 && outer.Native.Calls == 1, "nested inner fixture service");
                }
                finally
                {
                    innerFixture.Dispose();
                }

                Assert(Rage.Game.FrameCount == 111u, "nested outer restored after inner fixture");
                Assert(Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 5) == 5,
                    "nested outer fixture after inner fixture");
                Assert(outer.Native.Calls == 2, "nested outer fixture service after inner");
            }
            finally
            {
                outerScope.Dispose();
            }
            outerScope.Dispose();
            ExpectGameUnbound("after nested outer disposed");
            ExpectNative(
                delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1); },
                NativeCallStatus.Unsupported, "after nested outer disposed native");
        }

        private static void ThreadIsolationNewThreadDenied()
        {
            Harness h = new Harness();
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                Assert(Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1) == 1, "thread main before");
                int callsBefore = h.Native.Calls;

                NativeCallStatus threadStatus = NativeCallStatus.Ok;
                bool threadMayHaveStarted = true;
                bool threadThrewNative = false;
                Exception threadError = null;
                bool threadGameThrewNative = false;

                Thread worker = new Thread(new ThreadStart(delegate
                {
                    try
                    {
                        Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 2);
                        threadError = new Exception("worker call unexpectedly succeeded");
                    }
                    catch (Rage.Native.NativeCallException exception)
                    {
                        threadThrewNative = true;
                        threadStatus = exception.Status;
                        threadMayHaveStarted = exception.MayHaveStarted;
                    }
                    catch (Exception exception)
                    {
                        threadError = exception;
                    }

                    try
                    {
                        GC.KeepAlive(Rage.Game.FrameCount);
                        threadError = new Exception("worker Game unexpectedly succeeded");
                    }
                    catch (Rage.Native.NativeCallException exception)
                    {
                        threadGameThrewNative = exception.Status == NativeCallStatus.Unsupported;
                    }
                    catch (Exception exception)
                    {
                        if (threadError == null) threadError = exception;
                    }
                }));
                worker.Start();
                Assert(worker.Join(5000), "worker thread did not finish");
                Assert(threadError == null, "worker thread error: " + (threadError == null ? "" : threadError.Message));
                Assert(threadThrewNative && threadStatus == NativeCallStatus.Unsupported && !threadMayHaveStarted,
                    "worker thread native must be Unsupported and not started");
                Assert(threadGameThrewNative, "worker thread Game must be Unsupported");
                Assert(h.Native.Calls == callsBefore, "worker thread contacted native service");

                Assert(Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 6) == 6,
                    "thread main still bound after worker");
                Assert(h.Native.Calls == callsBefore + 1, "thread main service count");
            }
        }

        // ----------------------------------------------------------------
        // GameFiber and Plugin lifecycle
        // ----------------------------------------------------------------

        private static void GameFiberUnsupportedEverywhere()
        {
            Harness h = new Harness();
            AssertFiberUnsupported("outside binding");
            using (Rage.LocalCompatibility.Enter(h.Context))
            {
                AssertFiberUnsupported("inside Enter");
            }
            using (Rage.LocalCompatibility.EnterFixture(h.Context, h.Table))
            {
                AssertFiberUnsupported("inside EnterFixture");
            }
        }

        private static void PluginLifecycleBindsOnlyDuringCallbacks()
        {
            Harness h = new Harness();
            ProbePlugin probe = new ProbePlugin();
            IManagedProgramV1 host = probe;

            host.OnLoad(h.ContractContext);
            Assert(probe.LoadCallbackRan, "plugin OnLoad ran");
            Assert(probe.SeenContextNotNull, "plugin OnLoad context");
            Assert(probe.LoadFrameCount == (uint)h.Game.FrameCountValue, "plugin OnLoad Game.FrameCount");
            Assert(probe.LoadNativeThrew && probe.LoadNativeStatus == NativeCallStatus.Unsupported,
                "plugin OnLoad native denied");
            Assert(probe.LoadFiberThrew && probe.LoadFiberStatus == NativeCallStatus.Unsupported,
                "plugin OnLoad GameFiber denied");
            Assert(h.Log.Messages.Contains("probe-load"), "plugin OnLoad logging");
            Assert(h.Log.Messages.Contains("probe-load-game"), "plugin OnLoad Game.LogTrivial logging");
            Assert(h.Native.Calls == 0, "plugin OnLoad contacted native service");
            ExpectUnboundAfterCallback("after plugin OnLoad");

            h.Game.FrameCountValue = 777UL;
            StepResultV1 tickResult = host.OnTick(new TickV1(7UL, 0.02, 0u));
            Assert(tickResult.Size == 16, "plugin OnTick result size");
            Assert(tickResult.Status == ManagedStatus.Ok, "plugin OnTick result status");
            Assert(tickResult.TickCount == 7UL, "plugin OnTick result tick count");
            Assert(probe.TickIndex == 7UL, "plugin OnTick tick index");
            Assert(probe.TickFrameCount == 777u, "plugin OnTick live Game.FrameCount");
            Assert(probe.TickNativeThrew && probe.TickNativeStatus == NativeCallStatus.Unsupported,
                "plugin OnTick native denied");
            Assert(h.Log.Messages.Contains("probe-tick"), "plugin OnTick logging");
            Assert(h.Native.Calls == 0, "plugin OnTick contacted native service");
            ExpectUnboundAfterCallback("after plugin OnTick");

            host.OnUnload();
            Assert(probe.UnloadCallbackRan, "plugin OnUnload ran");
            Assert(probe.UnloadWasBound, "plugin OnUnload Game bound inside callback");
            Assert(h.Log.Messages.Contains("probe-unload"), "plugin OnUnload logging");
            Assert(h.Native.Calls == 0, "plugin contacted native service");
            ExpectUnboundAfterCallback("after plugin OnUnload");
        }

        // ----------------------------------------------------------------
        // Assembly identity and plugin attribute (built-DLL runs)
        // ----------------------------------------------------------------

        private static void AssemblyIdentityAndPluginAttribute()
        {
            string facadeAssemblyName = typeof(Rage.Native.NativeFunction).Assembly.GetName().Name;
            string testAssemblyName = typeof(RageFacadeTests).Assembly.GetName().Name;
            MarshalByRefObject unused = null;
            Assert(unused == null, "assembly identity probe");
            if (!String.Equals(facadeAssemblyName, testAssemblyName, StringComparison.Ordinal))
            {
                // Built-DLL mode: the facade must be the Sentinel.Rage assembly.
                Assert(facadeAssemblyName == "Sentinel.Rage",
                    "facade assembly identity expected Sentinel.Rage actual=" + facadeAssemblyName);
            }
            // Source-compiled mode (facade sources compiled into this exe):
            // the Sentinel.Rage identity assertion above is reserved for the
            // built-DLL test run, as specified.

            Type attributeType = FindPluginAttributeType();
            Assert(attributeType != null, "PluginAttribute type missing from facade assembly");
            Assert(typeof(Attribute).IsAssignableFrom(attributeType), "PluginAttribute must derive from Attribute");

            object[] usages = attributeType.GetCustomAttributes(typeof(AttributeUsageAttribute), false);
            Assert(usages.Length == 1, "PluginAttribute AttributeUsage missing");
            AttributeUsageAttribute usage = (AttributeUsageAttribute)usages[0];
            Assert((usage.ValidOn & AttributeTargets.Assembly) != 0, "PluginAttribute must target Assembly");

            Assert(typeof(string) == GetRequiredPropertyType(attributeType, "Name"), "PluginAttribute Name property");
            Assert(typeof(string) == GetRequiredPropertyType(attributeType, "EntryPoint"),
                "PluginAttribute EntryPoint property");
            Assert(typeof(string) == GetRequiredPropertyType(attributeType, "ExitPoint"),
                "PluginAttribute ExitPoint property");

            object instance;
            ConstructorInfo stringConstructor =
                attributeType.GetConstructor(new Type[] { typeof(string) });
            if (stringConstructor != null)
            {
                instance = stringConstructor.Invoke(new object[] { "ProbePlugin" });
            }
            else
            {
                instance = Activator.CreateInstance(attributeType);
                SetStringProperty(instance, "Name", "ProbePlugin");
            }
            SetStringProperty(instance, "EntryPoint", "ProbePlugin.Main");
            SetStringProperty(instance, "ExitPoint", "ProbePlugin.OnUnload");
            Assert(GetStringProperty(instance, "EntryPoint") == "ProbePlugin.Main", "PluginAttribute EntryPoint roundtrip");
            Assert(GetStringProperty(instance, "ExitPoint") == "ProbePlugin.OnUnload", "PluginAttribute ExitPoint roundtrip");
            Assert(GetStringProperty(instance, "Name") == "ProbePlugin", "PluginAttribute Name roundtrip");
        }

        // ----------------------------------------------------------------
        // Assertion and expectation helpers
        // ----------------------------------------------------------------

        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new InvalidOperationException(message);
        }

        private static Rage.Native.NativeCallException ExpectNative(
            Action action, NativeCallStatus expected, string message)
        {
            return ExpectNativeAny(action, new NativeCallStatus[] { expected }, false, message);
        }

        private static Rage.Native.NativeCallException ExpectNativeAny(
            Action action, NativeCallStatus[] allowed, bool expectNotStarted, string message)
        {
            try
            {
                action();
            }
            catch (Rage.Native.NativeCallException exception)
            {
                bool allowedStatus = false;
                foreach (NativeCallStatus status in allowed)
                {
                    if (exception.Status == status) allowedStatus = true;
                }
                Assert(allowedStatus, message + ": unexpected status " + exception.Status);
                if (expectNotStarted)
                {
                    Assert(!exception.MayHaveStarted, message + ": MayHaveStarted must be false");
                }
                return exception;
            }
            throw new InvalidOperationException(message + ": did not throw NativeCallException");
        }

        private static void ExpectPreService(
            Action action, NativeCallStatus[] allowed, Harness h, string message)
        {
            int serviceBefore = h.Native.Calls;
            int internBefore = h.Table.InternCalls;
            int readBefore = h.Table.ReadCalls;
            ExpectNativeAny(action, allowed, true, message);
            Assert(h.Native.Calls == serviceBefore, message + ": native service contacted");
            Assert(h.Table.InternCalls == internBefore, message + ": string Intern contacted");
            Assert(h.Table.ReadCalls == readBefore, message + ": string Read contacted");
        }

        private static void ExpectTamper(
            Harness h, Func<NativeCallV1, NativeCallV1> mutate, Action call, string message)
        {
            h.Native.Mutate = mutate;
            try
            {
                Rage.Native.NativeCallException ex = ExpectNative(call, NativeCallStatus.BadState, message);
                Assert(ex.MayHaveStarted, message + ": BadState must report MayHaveStarted");
            }
            finally
            {
                h.Native.Mutate = null;
            }
        }

        private static void ExpectGameUnbound(string message)
        {
            bool threw = false;
            try
            {
                GC.KeepAlive(Rage.Game.FrameCount);
            }
            catch (Rage.Native.NativeCallException exception)
            {
                threw = true;
                Assert(exception.Status == NativeCallStatus.Unsupported, message + ": Game status");
            }
            Assert(threw, message + ": Game.FrameCount did not throw");
        }

        private static void ExpectUnboundAfterCallback(string message)
        {
            ExpectNative(
                delegate { Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1); },
                NativeCallStatus.Unsupported, message + " native");
            ExpectGameUnbound(message + " Game");
        }

        private static void AssertFiberUnsupported(string where)
        {
            Assert(!Rage.GameFiber.CanSleepNow, where + ": CanSleepNow must be false");
            int invoked = 0;

            ExpectNativeAny(
                delegate
                {
                    Rage.GameFiber.StartNew(delegate { invoked++; });
                },
                new NativeCallStatus[] { NativeCallStatus.Unsupported }, false, where + " StartNew");
            Assert(invoked == 0, where + ": StartNew delegate invoked");

            ExpectNativeAny(
                delegate { Rage.GameFiber.Yield(); },
                new NativeCallStatus[] { NativeCallStatus.Unsupported }, false, where + " Yield");
            ExpectNativeAny(
                delegate { Rage.GameFiber.Sleep(1); },
                new NativeCallStatus[] { NativeCallStatus.Unsupported }, false, where + " Sleep");
            ExpectNativeAny(
                delegate { Rage.GameFiber.Sleep(0); },
                new NativeCallStatus[] { NativeCallStatus.Unsupported }, false, where + " Sleep(0)");
            ExpectNativeAny(
                delegate { Rage.GameFiber.Wait(1); },
                new NativeCallStatus[] { NativeCallStatus.Unsupported }, false, where + " Wait");
            ExpectNativeAny(
                delegate { Rage.GameFiber.Wait(0); },
                new NativeCallStatus[] { NativeCallStatus.Unsupported }, false, where + " Wait(0)");
        }

        private static uint FloatBits(float value)
        {
            return BitConverter.ToUInt32(BitConverter.GetBytes(value), 0);
        }

        private static float FloatFromBits(uint bits)
        {
            return BitConverter.ToSingle(BitConverter.GetBytes(bits), 0);
        }

        // ----------------------------------------------------------------
        // Catalog reflection helpers.  The fixture signature type must
        // carry no title addressing member at all.
        // ----------------------------------------------------------------

        private static void AssertNoOrdinaryMember(Type type, string[] names)
        {
            foreach (string name in names)
            {
                Assert(type.GetProperty(name) == null && type.GetField(name) == null,
                    type.FullName + " must have no " + name + " member");
            }
        }

        private static object GetMember(object target, string[] names, string description)
        {
            Type type = target.GetType();
            foreach (string name in names)
            {
                PropertyInfo property = type.GetProperty(name);
                if (property != null) return property.GetValue(target, null);
                FieldInfo field = type.GetField(name);
                if (field != null) return field.GetValue(target);
            }
            throw new InvalidOperationException(
                description + ": missing any of [" + String.Join(",", names) + "] on "
                + type.FullName + " members=" + MemberNames(type));
        }

        private static string MemberNames(Type type)
        {
            StringBuilder builder = new StringBuilder();
            foreach (PropertyInfo property in type.GetProperties()) builder.Append(property.Name).Append(';');
            foreach (FieldInfo field in type.GetFields()) builder.Append(field.Name).Append(';');
            return builder.ToString();
        }

        private static ulong GetUlongMember(object target, string[] names, string description)
        {
            object value = GetMember(target, names, description);
            Assert(value != null, description + " was null");
            if (value is ulong) return (ulong)value;
            if (value is uint) return (uint)value;
            if (value is int) return (uint)(int)value;
            if (value is long) return (ulong)(long)value;
            return Convert.ToUInt64(value);
        }

        private static string Fingerprint(object entry)
        {
            if (entry == null) return "<null>";
            StringBuilder builder = new StringBuilder();
            Type type = entry.GetType();
            foreach (PropertyInfo property in type.GetProperties())
            {
                if (property.GetIndexParameters().Length != 0) continue;
                object value = property.GetValue(entry, null);
                builder.Append(property.Name).Append('=').Append(value == null ? "<null>" : value.ToString()).Append(';');
            }
            foreach (FieldInfo field in type.GetFields())
            {
                object value = field.GetValue(entry);
                builder.Append(field.Name).Append('=').Append(value == null ? "<null>" : value.ToString()).Append(';');
            }
            return builder.ToString();
        }

        private static Type FindPluginAttributeType()
        {
            Type[] candidates = new Type[]
            {
                Type.GetType("Rage.Attributes.PluginAttribute, Sentinel.Rage"),
                Type.GetType("Rage.PluginAttribute, Sentinel.Rage"),
                Type.GetType("Rage.Attributes.PluginAttribute"),
                Type.GetType("Rage.PluginAttribute")
            };
            foreach (Type candidate in candidates)
            {
                if (candidate != null) return candidate;
            }

            foreach (Type type in typeof(Rage.Native.NativeFunction).Assembly.GetTypes())
            {
                if (type.Name == "PluginAttribute"
                    && (type.Namespace == "Rage" || type.Namespace == "Rage.Attributes"))
                {
                    return type;
                }
            }
            return null;
        }

        private static Type GetRequiredPropertyType(Type type, string name)
        {
            PropertyInfo property = type.GetProperty(name);
            Assert(property != null, "PluginAttribute property missing " + name);
            return property.PropertyType;
        }

        private static string GetStringProperty(object target, string name)
        {
            PropertyInfo property = target.GetType().GetProperty(name);
            Assert(property != null && property.CanRead, "PluginAttribute property unreadable " + name);
            return (string)property.GetValue(target, null);
        }

        private static void SetStringProperty(object target, string name, string value)
        {
            PropertyInfo property = target.GetType().GetProperty(name);
            Assert(property != null && property.CanWrite, "PluginAttribute property unwritable " + name);
            property.SetValue(target, value, null);
        }

        // ----------------------------------------------------------------
        // Fakes implementing the copied contract
        // ----------------------------------------------------------------

        private sealed class Harness
        {
            internal readonly FakeLog Log = new FakeLog();
            internal readonly FakeGame Game = new FakeGame();
            internal readonly FakeWorldService WorldSvc = new FakeWorldService();
            internal readonly FakeNativeService Native = new FakeNativeService();
            internal readonly FakeStringTable Table = new FakeStringTable();
            internal readonly FakeConsoleService ConsoleSvc = new FakeConsoleService();
            internal readonly Sentinel.PluginContext Context;
            internal readonly Sentinel.PluginContext ContextNoNative;
            internal readonly Sentinel.PluginContext ContextWithConsole;
            internal readonly PluginContextV1 ContractContext;
            internal readonly PluginContextV1 ContractContextWithConsole;

            internal Harness()
            {
                Context = new Sentinel.PluginContext(Log, Game, WorldSvc, Native);
                ContextNoNative = new Sentinel.PluginContext(Log, Game, WorldSvc, null);
                ContextWithConsole = new Sentinel.PluginContext(Log, Game, WorldSvc, Native, ConsoleSvc);
                ContractContext = new PluginContextV1(Log, Game, WorldSvc, Native);
                ContractContextWithConsole = new PluginContextV1(Log, Game, WorldSvc, Native, ConsoleSvc);
            }
        }

        private sealed class FakeLog : MarshalByRefObject, ILogSinkV1
        {
            internal readonly List<string> Messages = new List<string>();
            internal bool Throw;

            public void Write(string message)
            {
                Messages.Add(message);
                if (Throw) throw new InvalidOperationException("synthetic log fault");
            }

            public override object InitializeLifetimeService()
            {
                return null;
            }
        }

        private sealed class FakeConsoleService : MarshalByRefObject, IConsoleServiceV1
        {
            internal readonly List<string> Messages = new List<string>();
            internal readonly List<bool> OpenRequests = new List<bool>();
            internal bool IsOpenValue;
            internal int PrintCalls;
            internal int GetIsOpenCalls;
            internal int RequestOpenCalls;
            internal NativeCallStatus PrintStatus = NativeCallStatus.Ok;
            internal NativeCallStatus IsOpenStatus = NativeCallStatus.Ok;
            internal NativeCallStatus RequestOpenStatus = NativeCallStatus.Ok;
            internal bool ThrowOnPrint;
            internal bool ThrowOnGetIsOpen;
            internal bool ThrowOnRequestOpen;

            public NativeCallStatus Print(string message)
            {
                PrintCalls++;
                Messages.Add(message);
                if (ThrowOnPrint) throw new InvalidOperationException("synthetic console fault");
                return PrintStatus;
            }

            public NativeCallStatus GetIsOpen(out bool isOpen)
            {
                GetIsOpenCalls++;
                isOpen = IsOpenValue;
                if (ThrowOnGetIsOpen) throw new InvalidOperationException("synthetic console fault");
                return IsOpenStatus;
            }

            public NativeCallStatus RequestOpen(bool open)
            {
                RequestOpenCalls++;
                OpenRequests.Add(open);
                if (ThrowOnRequestOpen) throw new InvalidOperationException("synthetic console fault");
                return RequestOpenStatus;
            }

            public override object InitializeLifetimeService()
            {
                return null;
            }
        }

        private sealed class FakeGame : MarshalByRefObject, INativeReadOnlyV1
        {
            internal ulong FrameCountValue = 123456789UL;
            internal double FrameTimeValue = 0.0165;
            internal ulong TimeValue = 987654321UL;

            public ulong Time { get { return TimeValue; } }
            public ulong FrameCount { get { return FrameCountValue; } }
            public double FrameTime { get { return FrameTimeValue; } }

            public override object InitializeLifetimeService()
            {
                return null;
            }
        }

        private sealed class FakeWorldService : MarshalByRefObject, IWorldServiceV1
        {
            internal int ReadinessCalls;

            public ModelReadinessV1 GetModelReadiness(ulong modelKey)
            {
                ReadinessCalls++;
                return new ModelReadinessV1(modelKey, true, NativeCallStatus.Ok);
            }

            public WorldRequestV1 RequestModel(ulong modelKey, uint timeoutMilliseconds)
            {
                return Failure(modelKey);
            }

            public WorldRequestV1 SpawnPed(ulong modelKey, WorldPositionV1 position,
                float headingDegrees, uint timeoutMilliseconds)
            {
                return Failure(modelKey);
            }

            public WorldRequestV1 SpawnVehicle(ulong modelKey, WorldPositionV1 position,
                float headingDegrees, uint timeoutMilliseconds)
            {
                return Failure(modelKey);
            }

            public WorldRequestV1 Poll(ulong ownerGeneration, ulong requestId)
            {
                return Failure(0UL);
            }

            public WorldRequestV1 Cancel(ulong ownerGeneration, ulong requestId)
            {
                return Failure(0UL);
            }

            private static WorldRequestV1 Failure(ulong modelKey)
            {
                return new WorldRequestV1(0, 0, RequestStateV1.Failed,
                    NativeCallStatus.Unsupported, modelKey, 0, 0);
            }

            public override object InitializeLifetimeService()
            {
                return null;
            }
        }

        private sealed class FakeStringTable : MarshalByRefObject, INativeStringTableV1
        {
            private readonly Dictionary<ulong, string> _byId = new Dictionary<ulong, string>();
            private ulong _nextId = 0xF100000000000000UL;

            internal int InternCalls;
            internal int ReadCalls;
            internal ulong LastIssuedId;
            internal string LastInternValue;
            internal ulong LastReadId;
            internal NativeCallStatus NextInternStatus = NativeCallStatus.Ok;
            internal bool InternReturnsZeroId;
            internal bool ThrowOnIntern;
            internal bool ThrowOnRead;
            internal List<string> Events;

            public NativeCallStatus Intern(string value, out ulong stringId)
            {
                if (Events != null) Events.Add("intern");
                InternCalls++;
                LastInternValue = value;
                if (ThrowOnIntern)
                {
                    stringId = 0UL;
                    throw new InvalidOperationException("synthetic string table fault");
                }
                if (value == null)
                {
                    stringId = 0UL;
                    return NativeCallStatus.InvalidArgument;
                }
                if (NextInternStatus != NativeCallStatus.Ok)
                {
                    stringId = 0xF777777777777777UL;
                    return NextInternStatus;
                }
                if (InternReturnsZeroId)
                {
                    stringId = 0UL;
                    return NativeCallStatus.Ok;
                }
                unchecked
                {
                    _nextId++;
                }
                stringId = _nextId;
                LastIssuedId = stringId;
                _byId[stringId] = value;
                return NativeCallStatus.Ok;
            }

            public NativeCallStatus Read(ulong stringId, out string value)
            {
                if (Events != null) Events.Add("read");
                ReadCalls++;
                LastReadId = stringId;
                if (ThrowOnRead)
                {
                    value = null;
                    throw new InvalidOperationException("synthetic string table read fault");
                }
                string found;
                if (_byId.TryGetValue(stringId, out found))
                {
                    value = found;
                    return NativeCallStatus.Ok;
                }
                value = null;
                return NativeCallStatus.InvalidArgument;
            }

            public override object InitializeLifetimeService()
            {
                return null;
            }
        }

        private sealed class FakeNativeService : MarshalByRefObject, INativeCallServiceV1
        {
            internal int Calls;
            internal NativeCallV1 LastRequest { get; private set; }
            internal NativeCallV1 LastResponse;
            internal NativeCallStatus Status = NativeCallStatus.Ok;
            internal bool Throw;
            internal Func<NativeCallV1, NativeCallV1> Mutate;
            internal List<string> Events;

            public NativeCallV1 Call(NativeCallV1 request)
            {
                if (Events != null) Events.Add("service");
                Calls++;
                LastRequest = request;
                if (Throw) throw new InvalidOperationException("synthetic native service fault");

                NativeCallV1 response = request;
                response.Returns = new NativeReturnSlotsV1();
                response.Status = (int)Status;
                response.Flags = NativeCallV1.StartedFlag;

                if (Status == NativeCallStatus.Ok)
                {
                    // Explicitly isolated: only the six FixtureNativeCatalog
                    // FixtureId aliases echo (see IsFixtureId).  There is no
                    // case for any Sentinel model-operation NativeId and no
                    // route for any title candidate: such a call would fall
                    // through with zero returns if it ever reached here.
                    if (IsFixtureId(request.NativeId))
                    {
                        // Echo arguments into returns.  The string fixture
                        // echoes the issued string id; the facade resolves
                        // it through the string table (Read once).
                        uint count = request.ReturnCount < request.ArgumentCount
                            ? request.ReturnCount : request.ArgumentCount;
                        if (count > NativeCallV1.ReturnCapacity) count = NativeCallV1.ReturnCapacity;
                        for (uint index = 0; index < count; index++)
                        {
                            SetReturnSlot(ref response.Returns, (int)index, ArgumentAt(request.Arguments, (int)index));
                        }
                    }
                }

                LastResponse = Mutate == null ? response : Mutate(response);
                return LastResponse;
            }

            // Maps only the six FixtureNativeCatalog FixtureId aliases.
            // Deliberately no special case for any Sentinel
            // model-operation NativeId, and no title-candidate
            // offset/hash route: the sole source
            // of mappable route ids is FixtureNativeCatalog.GetEntries(),
            // whose FixtureId values the catalog test pins to
            // FixtureWireIds.  Any other NativeId falls through to false.
            private static bool IsFixtureId(ulong nativeId)
            {
                Rage.Native.FixtureNativeSignature[] entries =
                    Rage.Native.FixtureNativeCatalog.GetEntries();
                if (entries == null) return false;
                foreach (Rage.Native.FixtureNativeSignature entry in entries)
                {
                    if (entry != null && entry.FixtureId == nativeId) return true;
                }
                return false;
            }

            private static ulong ArgumentAt(NativeArgumentSlotsV1 slots, int index)
            {
                switch (index)
                {
                    case 0: return slots.Slot00;
                    case 1: return slots.Slot01;
                    case 2: return slots.Slot02;
                    case 3: return slots.Slot03;
                    case 4: return slots.Slot04;
                    case 5: return slots.Slot05;
                    case 6: return slots.Slot06;
                    case 7: return slots.Slot07;
                    case 8: return slots.Slot08;
                    case 9: return slots.Slot09;
                    case 10: return slots.Slot10;
                    case 11: return slots.Slot11;
                    case 12: return slots.Slot12;
                    case 13: return slots.Slot13;
                    case 14: return slots.Slot14;
                    case 15: return slots.Slot15;
                    case 16: return slots.Slot16;
                    case 17: return slots.Slot17;
                    case 18: return slots.Slot18;
                    case 19: return slots.Slot19;
                    case 20: return slots.Slot20;
                    case 21: return slots.Slot21;
                    case 22: return slots.Slot22;
                    case 23: return slots.Slot23;
                    case 24: return slots.Slot24;
                    case 25: return slots.Slot25;
                    case 26: return slots.Slot26;
                    case 27: return slots.Slot27;
                    case 28: return slots.Slot28;
                    case 29: return slots.Slot29;
                    case 30: return slots.Slot30;
                    default: return slots.Slot31;
                }
            }

            private static void SetReturnSlot(ref NativeReturnSlotsV1 slots, int index, ulong value)
            {
                switch (index)
                {
                    case 0: slots.Slot00 = value; break;
                    case 1: slots.Slot01 = value; break;
                    case 2: slots.Slot02 = value; break;
                    case 3: slots.Slot03 = value; break;
                    case 4: slots.Slot04 = value; break;
                    case 5: slots.Slot05 = value; break;
                    case 6: slots.Slot06 = value; break;
                    case 7: slots.Slot07 = value; break;
                }
            }

            public override object InitializeLifetimeService()
            {
                return null;
            }
        }

        private sealed class ProbePlugin : Rage.Plugin
        {
            internal bool LoadCallbackRan;
            internal bool SeenContextNotNull;
            internal uint LoadFrameCount;
            internal bool LoadNativeThrew;
            internal bool LoadNativeSucceeded;
            internal NativeCallStatus LoadNativeStatus = NativeCallStatus.Ok;
            internal bool LoadFiberThrew;
            internal NativeCallStatus LoadFiberStatus = NativeCallStatus.Ok;

            internal ulong TickIndex;
            internal uint TickFrameCount;
            internal bool TickNativeThrew;
            internal bool TickNativeSucceeded;
            internal NativeCallStatus TickNativeStatus = NativeCallStatus.Ok;

            internal bool UnloadCallbackRan;
            internal bool UnloadWasBound;

            private Sentinel.PluginContext _context;

            public override void OnLoad(Sentinel.PluginContext context)
            {
                LoadCallbackRan = true;
                _context = context;
                SeenContextNotNull = context != null;
                LoadFrameCount = Rage.Game.FrameCount;
                if (context != null && context.Log != null) context.Log.Write("probe-load");
                Rage.Game.LogTrivial("probe-load-game");

                try
                {
                    Rage.Native.NativeFunction.CallByName<int>("SentinelFixtureInt32", 1);
                    LoadNativeSucceeded = true;
                }
                catch (Rage.Native.NativeCallException exception)
                {
                    LoadNativeThrew = true;
                    LoadNativeStatus = exception.Status;
                }

                try
                {
                    Rage.GameFiber.Yield();
                }
                catch (Rage.Native.NativeCallException exception)
                {
                    LoadFiberThrew = true;
                    LoadFiberStatus = exception.Status;
                }
            }

            public override Sentinel.StepResult OnTick(Sentinel.Tick tick)
            {
                TickIndex = tick.Index;
                TickFrameCount = Rage.Game.FrameCount;
                if (_context != null && _context.Log != null) _context.Log.Write("probe-tick");

                try
                {
                    Rage.Native.NativeFunction.CallByName<bool>("SentinelFixtureBoolean", true);
                    TickNativeSucceeded = true;
                }
                catch (Rage.Native.NativeCallException exception)
                {
                    TickNativeThrew = true;
                    TickNativeStatus = exception.Status;
                }

                return Sentinel.StepResult.YieldNextTick(tick.Index);
            }

            public override void OnUnload()
            {
                UnloadCallbackRan = true;
                UnloadWasBound = Rage.Game.FrameCount == Rage.Game.FrameCount;
                if (_context != null && _context.Log != null) _context.Log.Write("probe-unload");
            }
        }
    }
}
