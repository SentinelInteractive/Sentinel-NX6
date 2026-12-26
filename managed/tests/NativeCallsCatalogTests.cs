using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using Sentinel;
using Sentinel.Managed.Contract;

namespace Sentinel.Tests
{
    public static class NativeCallsCatalogTests
    {
        private static int _assertions;

        public static int Main()
        {
            List<KeyValuePair<string, Action>> tests = new List<KeyValuePair<string, Action>>();
            tests.Add(Test("WireLayoutRemains360Bytes", WireLayoutRemains360Bytes));
            tests.Add(Test("CatalogCopiesExistingDisabledCandidates", CatalogCopiesExistingDisabledCandidates));
            tests.Add(Test("TypedRequestCopiesFullWidthModelAndBoolean", TypedRequestCopiesFullWidthModelAndBoolean));
            tests.Add(Test("TypedModelMethodsUseCatalogCounts", TypedModelMethodsUseCatalogCounts));
            tests.Add(Test("TypedValidationPrecedesServiceEntry", TypedValidationPrecedesServiceEntry));
            tests.Add(Test("CatalogScalarSchemasAreExplicitlySynthetic", CatalogScalarSchemasAreExplicitlySynthetic));
            tests.Add(Test("BooleanResultsRequireSuccessAndCanonicalBits", BooleanResultsRequireSuccessAndCanonicalBits));
            tests.Add(Test("CreatorSchemasCopyFinitePlacementAndReservedZeros", CreatorSchemasCopyFinitePlacementAndReservedZeros));
            tests.Add(Test("NonfinitePlacementRejectsBeforeServiceEntry", NonfinitePlacementRejectsBeforeServiceEntry));
            tests.Add(Test("HostEntityResultsAreNonzeroAndFacadeBound", HostEntityResultsAreNonzeroAndFacadeBound));
            tests.Add(Test("MalformedKnownResultsPreserveReturnCanaries", MalformedKnownResultsPreserveReturnCanaries));
            tests.Add(Test("MalformedResponsesRemainPossiblyStarted", MalformedResponsesRemainPossiblyStarted));
            tests.Add(Test("RawRecordCallKeepsItsExistingBoundary", RawRecordCallKeepsItsExistingBoundary));
            tests.Add(Test("RawCustomCountsRetainHostPayloadSemantics", RawCustomCountsRetainHostPayloadSemantics));
            tests.Add(Test("UnknownStatusesCannotPublishTypedPayloads", UnknownStatusesCannotPublishTypedPayloads));
            tests.Add(Test("SpawnBudgetStatusIsKnownAndDistinct", SpawnBudgetStatusIsKnownAndDistinct));
            tests.Add(Test("ServiceExceptionsPropagateWithoutRetry", ServiceExceptionsPropagateWithoutRetry));
            tests.Add(Test("TypedArgumentsAreCopiedBeforeServiceEntry", TypedArgumentsAreCopiedBeforeServiceEntry));
            tests.Add(Test("DefaultResultHasNoSuccessfulPayload", DefaultResultHasNoSuccessfulPayload));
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
            Console.WriteLine("NativeCallsCatalogTests tests=" + tests.Count
                + " passed=" + (tests.Count - failures) + " failed=" + failures
                + " assertions=" + _assertions);
            return failures == 0 ? 0 : 1;
        }

        private static KeyValuePair<string, Action> Test(string name, Action test)
        {
            return new KeyValuePair<string, Action>(name, test);
        }

        private static void WireLayoutRemains360Bytes()
        {
            Assert(Marshal.SizeOf(typeof(NativeCallV1)) == 360, "NativeCallV1 size");
            Assert(Marshal.SizeOf(typeof(NativeArgumentSlotsV1)) == 256, "argument slots size");
            Assert(Marshal.SizeOf(typeof(NativeReturnSlotsV1)) == 64, "return slots size");
            string[] fields = { "Size", "Version", "NativeId", "ArgumentCount", "ReturnCount",
                "TimeoutMilliseconds", "Flags", "Status", "Reserved", "Arguments", "Returns" };
            int[] offsets = { 0, 4, 8, 16, 20, 24, 28, 32, 36, 40, 296 };
            for (int index = 0; index < fields.Length; index++)
            {
                Assert(Marshal.OffsetOf(typeof(NativeCallV1), fields[index]).ToInt64() == offsets[index],
                    "offset " + fields[index]);
            }
        }

        private static void CatalogCopiesExistingDisabledCandidates()
        {
            NativeSignatureV1[] contract = NativeCatalogV1.GetCandidates();
            NativeCallSignature[] catalog = NativeCallCatalog.GetCandidates();
            Assert(catalog.Length == contract.Length && catalog.Length == 9, "candidate count");
            for (int index = 0; index < contract.Length; index++)
            {
                NativeCallSignature found;
                Assert(NativeCallCatalog.TryGetSignature(contract[index].NativeId, out found), "candidate lookup");
                Assert(found.NativeId == contract[index].NativeId, "candidate identity");
                Assert(found.ArgumentCount == contract[index].ArgumentCount
                    && found.ReturnCount == contract[index].ReturnCount, "contract counts");
                Assert(!found.ProductionEnabled, "production enabled");
                Assert(found.SyntheticOnly == contract[index].SyntheticOnly, "synthetic marker");
                Assert(!String.IsNullOrEmpty(found.Name) && !String.IsNullOrEmpty(found.Source), "known metadata source");
                Assert(catalog[index].NativeId == contract[index].NativeId, "candidate order");
            }
            catalog[0] = null;
            Assert(NativeCallCatalog.GetCandidates()[0] != null, "candidate array escaped");
            NativeCallSignature missing;
            Assert(!NativeCallCatalog.TryGetSignature((NativeId)10, out missing) && missing == null,
                "unknown ID received a name or signature");
            Assert(!NativeCallCatalog.TryGetSignature(NativeId.None, out missing), "None is not a candidate");
        }

        private static void TypedRequestCopiesFullWidthModelAndBoolean()
        {
            FakeService service = new FakeService();
            NativeCalls native = Context(service);
            ulong model = 0xFEDCBA9876543210UL;
            NativeCallResult result = native.Call(NativeId.RequestModel, 60000,
                NativeArgument.FromModelKey(new ModelKey(model)), NativeArgument.FromBoolean(true));
            Assert(result.Status == NativeCallStatus.Ok && result.Succeeded, "typed command failed");
            Assert(result.MayHaveStarted && service.Calls == 1, "typed command entry");
            Assert(service.Last.Size == 360 && service.Last.Version == 1, "typed header");
            Assert(service.Last.NativeId == (ulong)NativeId.RequestModel, "typed ID");
            Assert(service.Last.ArgumentCount == 2 && service.Last.ReturnCount == 0, "typed counts");
            Assert(service.Last.TimeoutMilliseconds == 60000, "typed timeout");
            Assert(service.Last.Arguments.Slot00 == model && service.Last.Arguments.Slot01 == 1,
                "typed copied scalar values");
            Assert(service.Last.Arguments.Slot02 == 0 && service.Last.Arguments.Slot31 == 0,
                "unused argument slots");
            Assert(service.Last.Flags == 0 && service.Last.Status == 0 && service.Last.Reserved == 0,
                "typed input control fields");
            Assert(service.Last.Returns.Equals(new NativeReturnSlotsV1()), "typed initial return data");
        }

        private static void TypedModelMethodsUseCatalogCounts()
        {
            FakeService service = new FakeService();
            NativeCalls native = Context(service);
            ModelKey model = new ModelKey(0x100000001UL);
            Assert(native.RequestModel(model, false, 1).Status == NativeCallStatus.Ok, "request convenience");
            Assert(service.Last.TimeoutMilliseconds == 1 && service.Last.Arguments.Slot01 == 0,
                "false Boolean or deadline changed");
            NativeCallResult loaded = native.HasModelLoaded(model);
            bool ready;
            Assert(loaded.TryGetBoolean(out ready) && ready, "readiness convenience");
            Assert(service.Last.ArgumentCount == 1 && service.Last.ReturnCount == 1, "readiness signature");
            Assert(service.Last.TimeoutMilliseconds == NativeCalls.DefaultTimeoutMilliseconds, "default timeout");
            Assert(native.ReleaseModel(model).Status == NativeCallStatus.Ok, "release convenience");
            Assert(service.Last.NativeId == (ulong)NativeId.ReleaseModel
                && service.Last.ArgumentCount == 1 && service.Last.ReturnCount == 0, "release signature");
            Assert(service.Calls == 3, "conveniences retried");
        }

        private static void TypedValidationPrecedesServiceEntry()
        {
            FakeService service = new FakeService();
            NativeCalls native = Context(service);
            NativeArgument model = NativeArgument.FromModelKey(new ModelKey(1));
            Assert(native.Call(NativeId.None, model).Status == NativeCallStatus.InvalidArgument, "zero ID");
            Assert(native.Call((NativeId)10, model).Status == NativeCallStatus.NotFound, "unknown ID");
            Assert(native.Call(NativeId.RequestModel, model).Status == NativeCallStatus.BadSignature, "short signature");
            Assert(native.Call(NativeId.HasModelLoaded, model, model).Status == NativeCallStatus.BadSignature, "long signature");
            Assert(native.Call(NativeId.HasModelLoaded, NativeArgument.FromBoolean(true)).Status
                == NativeCallStatus.BadSignature, "wrong scalar kind");
            Assert(native.Call(NativeId.HasModelLoaded, new NativeArgument()).Status
                == NativeCallStatus.BadSignature, "default argument kind");
            Assert(native.HasModelLoaded(new ModelKey(0)).Status == NativeCallStatus.InvalidArgument, "zero model");
            Assert(native.Call(NativeId.HasModelLoaded, (NativeArgument[])null).Status
                == NativeCallStatus.InvalidArgument, "null arguments");
            Assert(native.Call((NativeId)999, (NativeArgument[])null).Status
                == NativeCallStatus.InvalidArgument, "null argument validation precedence");
            Assert(native.Call(NativeId.HasModelLoaded, new NativeArgument[33]).Status
                == NativeCallStatus.Bounds, "argument capacity");
            Assert(native.Call(NativeId.HasModelLoaded, 0, model).Status
                == NativeCallStatus.InvalidArgument, "zero timeout");
            Assert(native.Call(NativeId.HasModelLoaded, 60001, model).Status
                == NativeCallStatus.InvalidArgument, "timeout bound");
            Assert(service.Calls == 0, "local validation contacted service");
            NativeCalls absent = Context(null);
            NativeCallResult unsupported = absent.HasModelLoaded(new ModelKey(1));
            bool ready;
            Assert(unsupported.Status == NativeCallStatus.Unsupported && !unsupported.MayHaveStarted
                && !unsupported.TryGetBoolean(out ready) && !ready, "absent service result");
            Assert(absent.HasModelLoaded(new ModelKey(0)).Status == NativeCallStatus.InvalidArgument,
                "missing-service check preceded validation");
        }

        private static void CatalogScalarSchemasAreExplicitlySynthetic()
        {
            FakeService service = new FakeService();
            NativeCalls native = Context(service);
            foreach (NativeCallSignature signature in NativeCallCatalog.GetCandidates())
            {
                Assert(signature.SupportsTypedCall && signature.ScalarSchemaIsSynthetic
                    && !signature.ProductionEnabled, "fixture schema presented as a title capability");
                Assert(signature.GetArgumentKind(signature.ArgumentCount) == NativeValueKind.Unknown
                    && signature.GetReturnKind(signature.ReturnCount) == NativeValueKind.Unknown,
                    "undeclared slot received a guessed type");
                if (IsCreator(signature.NativeId))
                {
                    Assert(signature.GetArgumentKind(0) == NativeValueKind.ModelKey
                        && signature.GetArgumentKind(1) == NativeValueKind.Single
                        && signature.GetArgumentKind(4) == NativeValueKind.Single
                        && signature.GetArgumentKind(5) == NativeValueKind.ReservedZero,
                        "creator fixture schema");
                    Assert(signature.GetReturnKind(0) == NativeValueKind.HostEntityId,
                        "creator fixture return schema");
                }
            }
            Assert(native.Call((NativeId)999, NativeArgument.FromModelKey(new ModelKey(1))).Status
                == NativeCallStatus.NotFound && service.Calls == 0, "unnamed typed operation was admitted");
        }

        private static void BooleanResultsRequireSuccessAndCanonicalBits()
        {
            FakeService service = new FakeService();
            NativeCalls native = Context(service);
            bool value;
            service.ReturnValue = 0;
            Assert(native.HasModelLoaded(new ModelKey(1)).TryGetBoolean(out value) && !value, "false result");
            service.ReturnValue = 1;
            Assert(native.HasModelLoaded(new ModelKey(1)).TryGetBoolean(out value) && value, "true result");
            service.ReturnValue = 2;
            NativeCallResult invalid = native.HasModelLoaded(new ModelKey(1));
            Assert(invalid.Status == NativeCallStatus.BadState && invalid.MayHaveStarted, "noncanonical Boolean");
            Assert(!invalid.TryGetBoolean(out value) && !value, "malformed result published");
            service.ReturnValue = 0x100000001UL;
            Assert(native.HasModelLoaded(new ModelKey(1)).Status == NativeCallStatus.BadState, "Boolean upper bits");
            service.Status = NativeCallStatus.Fault;
            NativeCallResult failed = native.HasModelLoaded(new ModelKey(1));
            Assert(failed.Status == NativeCallStatus.Fault && failed.MayHaveStarted
                && !failed.TryGetBoolean(out value), "failed result published");
            service.Status = NativeCallStatus.Ok;
            Assert(!native.ReleaseModel(new ModelKey(1)).TryGetBoolean(out value), "void result decoded as Boolean");
            Assert(service.Calls == 6, "Boolean decoding made extra calls");
        }

        private static void MalformedResponsesRemainPossiblyStarted()
        {
            FakeService service = new FakeService();
            NativeCalls native = Context(service);
            service.Mutate = delegate(NativeCallV1 response)
            {
                response.Arguments.Slot00++;
                return response;
            };
            NativeCallResult result = native.HasModelLoaded(new ModelKey(1));
            bool value;
            Assert(result.Status == NativeCallStatus.BadState && result.MayHaveStarted
                && !result.TryGetBoolean(out value), "malformed typed response");
            Assert(service.Calls == 1, "malformed response retried");
        }

        private static void CreatorSchemasCopyFinitePlacementAndReservedZeros()
        {
            FakeService service = new FakeService();
            NativeCalls native = Context(service);
            foreach (NativeCallSignature signature in NativeCallCatalog.GetCandidates())
            {
                if (!IsCreator(signature.NativeId)) continue;
                NativeArgument[] arguments = CreatorArguments(signature.NativeId, -0.0f);
                NativeCallResult result = native.Call(signature.NativeId, arguments);
                NativeEntityId entity;
                Assert(result.Succeeded && result.TryGetEntityId(out entity) && entity.IsValid,
                    "fixture creator scalar result");
                Assert(service.Last.ArgumentCount == signature.ArgumentCount
                    && service.Last.ReturnCount == signature.ReturnCount, "fixture creator counts");
                Assert(service.Last.Arguments.Slot00 == 0xFEDCBA9876543210UL, "creator model truncated");
                Assert(service.Last.Arguments.Slot01 == 0x80000000UL, "negative-zero f32 bits lost");
                Assert(service.Last.Arguments.Slot02 == BitConverter.ToUInt32(BitConverter.GetBytes(-12.5f), 0)
                    && service.Last.Arguments.Slot03 == BitConverter.ToUInt32(BitConverter.GetBytes(float.MaxValue), 0)
                    && service.Last.Arguments.Slot04 == BitConverter.ToUInt32(BitConverter.GetBytes(90.0f), 0),
                    "finite f32 slots not canonical");
                Assert(service.Last.Arguments.Slot05 == 0 && service.Last.Arguments.Slot10 == 0
                    && service.Last.Arguments.Slot13 == 0 && service.Last.Arguments.Slot31 == 0,
                    "reserved or trailing slots nonzero");
            }
            Assert(service.Calls == 4, "creator helper duplicated an operation");
        }

        private static void NonfinitePlacementRejectsBeforeServiceEntry()
        {
            FakeService service = new FakeService();
            NativeCalls native = Context(service);
            foreach (float invalid in new[] { float.NaN, float.PositiveInfinity, float.NegativeInfinity })
            {
                NativeCallResult result = native.Call(NativeId.CreateObjectAsync,
                    CreatorArguments(NativeId.CreateObjectAsync, invalid));
                Assert(result.Status == NativeCallStatus.InvalidArgument && !result.MayHaveStarted,
                    "nonfinite f32 reached service");
            }
            NativeArgument[] arguments = CreatorArguments(NativeId.CreateObjectAsync, 1);
            arguments[5] = NativeArgument.FromBoolean(false);
            Assert(native.Call(NativeId.CreateObjectAsync, arguments).Status == NativeCallStatus.BadSignature,
                "reserved zero accepted the wrong value kind");
            Assert(service.Calls == 0, "invalid placement called service");
        }

        private static void HostEntityResultsAreNonzeroAndFacadeBound()
        {
            FakeService service = new FakeService();
            NativeCalls native = Context(service);
            service.ReturnValue = 0;
            NativeCallResult invalid = native.Call(NativeId.CreateObjectAsync,
                CreatorArguments(NativeId.CreateObjectAsync, 1));
            NativeEntityId entity;
            Assert(invalid.Status == NativeCallStatus.BadState && invalid.MayHaveStarted
                && !invalid.TryGetEntityId(out entity) && !entity.IsValid, "zero registry result published");
            service.ReturnValue = 0xFEDCBA9876543210UL;
            NativeCallResult created = native.Call(NativeId.CreateObjectAsync,
                CreatorArguments(NativeId.CreateObjectAsync, 1));
            Assert(created.TryGetEntityId(out entity) && entity.IsValid, "nonzero fixture identity missing");
            Assert(native.Call(NativeId.SetEntityPosition, NativeArgument.FromEntityId(entity),
                NativeArgument.FromSingle(1), NativeArgument.FromSingle(2), NativeArgument.FromSingle(3),
                NativeArgument.FromSingle(4)).Succeeded, "typed placement rejected fixture identity");
            Assert(service.Last.Arguments.Slot00 == service.ReturnValue, "registry value truncated or replaced");
            Assert(native.Call(NativeId.DeleteEntity, NativeArgument.FromEntityId(entity)).Succeeded,
                "typed delete rejected fixture identity");
            Assert(native.Call(NativeId.DeleteEntity, NativeArgument.FromEntityId(new NativeEntityId())).Status
                == NativeCallStatus.InvalidArgument, "empty registry identity accepted");
            int calls = service.Calls;
            Assert(Context(service).Call(NativeId.DeleteEntity, NativeArgument.FromEntityId(entity)).Status
                == NativeCallStatus.InvalidArgument && service.Calls == calls,
                "foreign facade identity reached service");
            service.Status = NativeCallStatus.NotReady;
            NativeCallResult pending = native.Call(NativeId.CreateObjectAsync,
                CreatorArguments(NativeId.CreateObjectAsync, 1));
            Assert(!pending.TryGetEntityId(out entity) && !entity.IsValid,
                "pending task was promoted to an entity identity");
        }

        private static void MalformedKnownResultsPreserveReturnCanaries()
        {
            FakeService service = new FakeService();
            NativeCalls native = Context(service);
            NativeCallV1 input = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 5000);
            input.Arguments.Slot00 = 1;
            input.Returns.Slot00 = 0xC0FFEE00C0FFEE00UL;
            input.Returns.Slot07 = 0xA5A5A5A5A5A5A5A5UL;
            foreach (ulong invalid in new[] { 2UL, 0x100000001UL })
            {
                service.ReturnValue = invalid;
                NativeCallV1 response = native.Call(input);
                Assert(response.Status == (int)NativeCallStatus.BadState && response.Flags == NativeCallV1.StartedFlag,
                    "malformed Boolean did not fail conservatively");
                Assert(response.Returns.Equals(input.Returns) && response.Arguments.Equals(input.Arguments),
                    "malformed Boolean changed canaries or arguments");
            }
            input.NativeId = (ulong)NativeId.CreatePedFromModelAsync;
            input.ArgumentCount = 13;
            service.ReturnValue = 0;
            NativeCallV1 zeroEntity = native.Call(input);
            Assert(zeroEntity.Status == (int)NativeCallStatus.BadState
                && zeroEntity.Flags == NativeCallV1.StartedFlag && zeroEntity.Returns.Equals(input.Returns),
                "zero host identity changed return canaries");
        }

        private static void RawRecordCallKeepsItsExistingBoundary()
        {
            FakeService service = new FakeService();
            NativeCalls native = Context(service);
            NativeCallV1 input = new NativeCallV1((NativeId)999, 1, 1, 5000);
            input.Arguments.Slot00 = 0xF123456789ABCDEFUL;
            input.Returns.Slot00 = 0xA5A5A5A5A5A5A5A5UL;
            input.Returns.Slot07 = 0x5A5A5A5A5A5A5A5AUL;
            service.Status = NativeCallStatus.NotFound;
            NativeCallV1 result = native.Call(input);
            Assert(service.Calls == 1 && service.Last.NativeId == 999, "raw unknown-ID forwarding changed");
            Assert(result.Status == (int)NativeCallStatus.NotFound && result.Returns.Equals(input.Returns),
                "raw failure canaries changed");
            service.Mutate = delegate(NativeCallV1 response)
            {
                response.Returns.Slot07++;
                return response;
            };
            result = native.Call(input);
            Assert(result.Status == (int)NativeCallStatus.BadState && result.Flags == NativeCallV1.StartedFlag
                && result.Returns.Equals(input.Returns) && result.Arguments.Equals(input.Arguments),
                "raw malformed response no longer conservative");
            Assert(input.Status == 0 && input.Flags == 0, "by-value caller input mutated");
            NativeCallV1 absent = Context(null).Call(input);
            Assert(absent.Status == (int)NativeCallStatus.Unsupported && absent.Flags == 0
                && absent.Returns.Equals(input.Returns), "absent raw service changed canaries");
            input.Version++;
            NativeCallV1 badVersion = Context(null).Call(input);
            Assert(badVersion.Status == (int)NativeCallStatus.BadVersion && badVersion.Flags == 0
                && badVersion.Returns.Equals(input.Returns), "raw validation did not precede absent service");
        }

        private static void RawCustomCountsRetainHostPayloadSemantics()
        {
            FakeService service = new FakeService();
            service.ReturnValue = 0xFEDCBA9876543210UL;
            NativeCallV1 request = new NativeCallV1(NativeId.HasModelLoaded, 2, 2, 5000);
            request.Arguments.Slot00 = 1;
            request.Arguments.Slot01 = 2;
            NativeCallV1 response = Context(service).Call(request);
            Assert(service.Calls == 1 && response.Status == (int)NativeCallStatus.Ok,
                "raw custom-count fixture rejected before host decision");
            Assert(response.Returns.Slot00 == service.ReturnValue && response.ReturnCount == 2,
                "raw custom payload given a guessed Boolean interpretation");
        }

        private static void UnknownStatusesCannotPublishTypedPayloads()
        {
            FakeService service = new FakeService();
            NativeCalls native = Context(service);
            foreach (int status in new[] { -8, -9, 99 })
            {
                service.Status = (NativeCallStatus)status;
                NativeCallResult result = native.HasModelLoaded(new ModelKey(1));
                bool value;
                NativeEntityId entity;
                Assert(result.Status == NativeCallStatus.BadState && result.MayHaveStarted
                    && !result.TryGetBoolean(out value) && !result.TryGetEntityId(out entity),
                    "unknown status published a typed result");
            }
            Assert(service.Calls == 3, "unknown status triggered retry");
        }

        private static void SpawnBudgetStatusIsKnownAndDistinct()
        {
            Assert((int)NativeCallStatus.SpawnBudgetExceeded == -20
                && NativeCallStatusInfo.IsKnown(NativeCallStatus.SpawnBudgetExceeded),
                "spawn budget refusal must retain its distinct wire status");
            Assert((int)NativeCallStatus.StalledHit == -21
                && NativeCallStatusInfo.IsKnown(NativeCallStatus.StalledHit),
                "stalled-hit refusal must retain its distinct wire status");
            Assert(!NativeCallStatusInfo.IsKnown((NativeCallStatus)(-22)),
                "unknown status accepted after the new status");
        }

        private static void ServiceExceptionsPropagateWithoutRetry()
        {
            FakeService service = new FakeService();
            service.Throw = true;
            bool thrown = false;
            try { Context(service).HasModelLoaded(new ModelKey(1)); }
            catch (InvalidOperationException) { thrown = true; }
            Assert(thrown && service.Calls == 1, "service exception swallowed or retried");
        }

        private static void TypedArgumentsAreCopiedBeforeServiceEntry()
        {
            FakeService service = new FakeService();
            NativeArgument[] arguments = { NativeArgument.FromModelKey(new ModelKey(0x100000002UL)) };
            service.Mutate = delegate(NativeCallV1 response)
            {
                arguments[0] = NativeArgument.FromModelKey(new ModelKey(3));
                return response;
            };
            NativeCallResult result = Context(service).Call(NativeId.HasModelLoaded, arguments);
            Assert(result.Status == NativeCallStatus.Ok && service.Last.Arguments.Slot00 == 0x100000002UL,
                "service retained producer argument array");
        }

        private static void DefaultResultHasNoSuccessfulPayload()
        {
            NativeCallResult result = new NativeCallResult();
            bool value;
            Assert(result.Status == NativeCallStatus.BadState && !result.Succeeded && !result.MayHaveStarted,
                "default result appears successful");
            Assert(!result.TryGetBoolean(out value) && !value, "default result exposes a payload");
            NativeEntityId entity;
            Assert(!result.TryGetEntityId(out entity) && !entity.IsValid, "default result exposes an identity");
            FakeService service = new FakeService();
            Assert(!Context(service).ReleaseModel(new ModelKey(1)).TryGetEntityId(out entity)
                && !entity.IsValid, "void result exposes an identity");
        }

        private static NativeCalls Context(INativeCallServiceV1 service)
        {
            return new PluginContext(null, null, null, service).Native;
        }

        private static bool IsCreator(NativeId nativeId)
        {
            return nativeId == NativeId.CreatePedFromModelAsync || nativeId == NativeId.CreatePedAsync
                || nativeId == NativeId.CreateVehicleAsync || nativeId == NativeId.CreateObjectAsync;
        }

        private static NativeArgument[] CreatorArguments(NativeId nativeId, float x)
        {
            NativeCallSignature signature;
            if (!NativeCallCatalog.TryGetSignature(nativeId, out signature))
                throw new InvalidOperationException("missing creator fixture signature");
            NativeArgument[] arguments = new NativeArgument[(int)signature.ArgumentCount];
            arguments[0] = NativeArgument.FromModelKey(new ModelKey(0xFEDCBA9876543210UL));
            arguments[1] = NativeArgument.FromSingle(x);
            arguments[2] = NativeArgument.FromSingle(-12.5f);
            arguments[3] = NativeArgument.FromSingle(float.MaxValue);
            arguments[4] = NativeArgument.FromSingle(90);
            for (int index = 5; index < arguments.Length; index++) arguments[index] = NativeArgument.ReservedZero;
            return arguments;
        }

        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new InvalidOperationException(message);
        }

        private sealed class FakeService : INativeCallServiceV1
        {
            internal int Calls;
            internal NativeCallV1 Last;
            internal NativeCallStatus Status;
            internal ulong ReturnValue = 1;
            internal bool Throw;
            internal Func<NativeCallV1, NativeCallV1> Mutate;

            public NativeCallV1 Call(NativeCallV1 request)
            {
                Calls++;
                Last = request;
                if (Throw) throw new InvalidOperationException("synthetic native service fault");
                NativeCallV1 response = request;
                response.Status = (int)Status;
                response.Flags = NativeCallV1.StartedFlag;
                if (Status == NativeCallStatus.Ok)
                {
                    response.Returns = new NativeReturnSlotsV1();
                    if (request.ReturnCount != 0) response.Returns.Slot00 = ReturnValue;
                }
                return Mutate == null ? response : Mutate(response);
            }
        }
    }
}
