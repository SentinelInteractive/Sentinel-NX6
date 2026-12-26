using System;
using Sentinel.Managed.Contract;

namespace Sentinel
{
    /// <summary>
    /// Copied native calls through an optional host service. Slot values must
    /// match the selected operation's scalar schema; addresses and pointer
    /// tokens are never supported. Research metadata does not enable a call.
    /// Request validation runs before the missing-service check, so a valid
    /// request against a context without a native-call service (including
    /// the real bootstrap context) returns Unsupported with Started=0 and
    /// the caller's return slots preserved. Service implementations must
    /// return typed records for ordinary rejections and must not throw: a
    /// proxy/remoting (or any other service) exception propagates to the
    /// caller -- on the real load path, to the plugin tick exception
    /// boundary -- and a thrown Call is possibly started, so it never
    /// justifies an automatic retry.
    /// </summary>
    [Serializable]
    public sealed class NativeCalls
    {
        public const uint DefaultTimeoutMilliseconds = 5000;
        private readonly INativeCallServiceV1 _service;

        internal NativeCalls(INativeCallServiceV1 service)
        {
            _service = service;
        }

        public NativeCallResult RequestModel(ModelKey model, bool option,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            return Call(NativeId.RequestModel, timeoutMilliseconds,
                NativeArgument.FromModelKey(model), NativeArgument.FromBoolean(option));
        }

        public NativeCallResult HasModelLoaded(ModelKey model,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            return Call(NativeId.HasModelLoaded, timeoutMilliseconds, NativeArgument.FromModelKey(model));
        }

        public NativeCallResult ReleaseModel(ModelKey model,
            uint timeoutMilliseconds = DefaultTimeoutMilliseconds)
        {
            return Call(NativeId.ReleaseModel, timeoutMilliseconds, NativeArgument.FromModelKey(model));
        }

        public NativeCallResult Call(NativeId nativeId, params NativeArgument[] arguments)
        {
            return Call(nativeId, DefaultTimeoutMilliseconds, arguments);
        }

        /// <summary>
        /// Packs the catalog's copied synthetic scalar schema. Production
        /// admission remains the host's decision; catalog metadata enables
        /// no title call. Unqualified title task signatures are not inferred.
        /// </summary>
        public NativeCallResult Call(NativeId nativeId, uint timeoutMilliseconds,
            params NativeArgument[] arguments)
        {
            NativeCallSignature signature;
            NativeCallCatalog.TryGetSignature(nativeId, out signature);
            NativeCallV1 request = new NativeCallV1(nativeId,
                arguments == null ? 0 : (uint)arguments.Length,
                signature == null ? 0 : signature.ReturnCount, timeoutMilliseconds);
            NativeCallStatus status = ValidateRequest(request);
            if (status == NativeCallStatus.Ok && arguments == null) status = NativeCallStatus.InvalidArgument;
            if (status == NativeCallStatus.Ok && signature == null) status = NativeCallStatus.NotFound;
            if (status == NativeCallStatus.Ok && request.ArgumentCount != signature.ArgumentCount)
                status = NativeCallStatus.BadSignature;
            if (status == NativeCallStatus.Ok && !signature.SupportsTypedCall) status = NativeCallStatus.Unsupported;
            if (status == NativeCallStatus.Ok)
            {
                // Copy the producer array once before checking and packing it.
                // A service callback can reenter without retaining this array.
                NativeArgument[] copied = (NativeArgument[])arguments.Clone();
                for (uint index = 0; index < request.ArgumentCount; index++)
                {
                    NativeArgument argument = copied[(int)index];
                    ulong bits;
                    if (argument.Kind != signature.GetArgumentKind(index))
                    {
                        status = NativeCallStatus.BadSignature;
                        break;
                    }
                    if (!argument.TryGetValue(this, out bits))
                    {
                        status = NativeCallStatus.InvalidArgument;
                        break;
                    }
                    SetArgument(ref request.Arguments, index, bits);
                }
            }
            NativeCallV1 response = status == NativeCallStatus.Ok
                ? Call(request) : Failure(request, status, false);
            return new NativeCallResult(response,
                signature == null ? NativeValueKind.Unknown : signature.GetReturnKind(0), this);
        }

        public NativeCallV1 Call(NativeCallV1 request)
        {
            NativeCallStatus status = ValidateRequest(request);
            if (status != NativeCallStatus.Ok)
            {
                return Failure(request, status, false);
            }
            if (_service == null)
            {
                return Failure(request, NativeCallStatus.Unsupported, false);
            }

            NativeCallV1 response = _service.Call(request);
            if (!ValidResponse(request, response))
            {
                return Failure(request, NativeCallStatus.BadState, true);
            }
            return response;
        }

        private static NativeCallStatus ValidateRequest(NativeCallV1 request)
        {
            if (request.Version != NativeCallV1.RecordVersion)
            {
                return NativeCallStatus.BadVersion;
            }
            if (request.Size != NativeCallV1.ByteSize)
            {
                return NativeCallStatus.InvalidArgument;
            }
            if (request.ArgumentCount > NativeCallV1.ArgumentCapacity
                || request.ReturnCount > NativeCallV1.ReturnCapacity)
            {
                return NativeCallStatus.Bounds;
            }
            if (request.NativeId == 0 || request.Flags != 0 || request.Status != 0
                || request.Reserved != 0 || request.TimeoutMilliseconds == 0
                || request.TimeoutMilliseconds > NativeCallV1.MaximumTimeoutMilliseconds)
            {
                return NativeCallStatus.InvalidArgument;
            }

            for (uint index = request.ArgumentCount; index < NativeCallV1.ArgumentCapacity; index++)
            {
                if (ArgumentAt(request.Arguments, index) != 0)
                {
                    return NativeCallStatus.InvalidArgument;
                }
            }
            return NativeCallStatus.Ok;
        }

        private static bool ValidResponse(NativeCallV1 request, NativeCallV1 response)
        {
            bool valid = response.Size == request.Size && response.Version == request.Version
                && response.NativeId == request.NativeId
                && response.ArgumentCount == request.ArgumentCount
                && response.ReturnCount == request.ReturnCount
                && response.TimeoutMilliseconds == request.TimeoutMilliseconds
                && response.Reserved == 0
                && (response.Flags & ~NativeCallV1.StartedFlag) == 0
                && NativeCallStatusInfo.IsKnown((NativeCallStatus)response.Status)
                && response.Arguments.Equals(request.Arguments);
            if (!valid)
            {
                return false;
            }
            if (response.Status != (int)NativeCallStatus.Ok)
            {
                return response.Returns.Equals(request.Returns);
            }
            bool unusedReturnsZero = (response.ReturnCount >= 1 || response.Returns.Slot00 == 0)
                && (response.ReturnCount >= 2 || response.Returns.Slot01 == 0)
                && (response.ReturnCount >= 3 || response.Returns.Slot02 == 0)
                && (response.ReturnCount >= 4 || response.Returns.Slot03 == 0)
                && (response.ReturnCount >= 5 || response.Returns.Slot04 == 0)
                && (response.ReturnCount >= 6 || response.Returns.Slot05 == 0)
                && (response.ReturnCount >= 7 || response.Returns.Slot06 == 0)
                && (response.ReturnCount >= 8 || response.Returns.Slot07 == 0);
            if (!unusedReturnsZero) return false;
            NativeCallSignature signature;
            return !NativeCallCatalog.TryGetSignature((NativeId)request.NativeId, out signature)
                || !signature.SupportsTypedCall
                || request.ArgumentCount != signature.ArgumentCount
                || request.ReturnCount != signature.ReturnCount
                || signature.ValidReturns(response);
        }

        private static NativeCallV1 Failure(NativeCallV1 request,
            NativeCallStatus status, bool mayHaveStarted)
        {
            NativeCallV1 response = request;
            response.Status = (int)status;
            response.Flags = mayHaveStarted ? NativeCallV1.StartedFlag : 0;
            return response;
        }

        private static ulong ArgumentAt(NativeArgumentSlotsV1 slots, uint index)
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

        private static void SetArgument(ref NativeArgumentSlotsV1 slots, uint index, ulong value)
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
                case 8: slots.Slot08 = value; break;
                case 9: slots.Slot09 = value; break;
                case 10: slots.Slot10 = value; break;
                case 11: slots.Slot11 = value; break;
                case 12: slots.Slot12 = value; break;
                case 13: slots.Slot13 = value; break;
                case 14: slots.Slot14 = value; break;
                case 15: slots.Slot15 = value; break;
                case 16: slots.Slot16 = value; break;
                case 17: slots.Slot17 = value; break;
                case 18: slots.Slot18 = value; break;
                case 19: slots.Slot19 = value; break;
                case 20: slots.Slot20 = value; break;
                case 21: slots.Slot21 = value; break;
                case 22: slots.Slot22 = value; break;
                case 23: slots.Slot23 = value; break;
                case 24: slots.Slot24 = value; break;
                case 25: slots.Slot25 = value; break;
                case 26: slots.Slot26 = value; break;
                case 27: slots.Slot27 = value; break;
                case 28: slots.Slot28 = value; break;
                case 29: slots.Slot29 = value; break;
                case 30: slots.Slot30 = value; break;
                case 31: slots.Slot31 = value; break;
            }
        }
    }
}
