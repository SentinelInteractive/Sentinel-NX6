using System;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Scalar validation for copied NativeCallV1 records. Passing here does
    // not enable a title call: the backend still owns build, capability,
    // ownership and full response-schema decisions.
    internal static class NativeCallValidation
    {
        internal static NativeCallStatus ValidateRequest(NativeCallV1 request)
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

            NativeId nativeId = (NativeId)request.NativeId;
            if (!IsKnownNativeId(nativeId))
            {
                return NativeCallStatus.NotFound;
            }

            for (uint index = request.ArgumentCount; index < NativeCallV1.ArgumentCapacity; index++)
            {
                if (ArgumentAt(request.Arguments, index) != 0)
                {
                    return NativeCallStatus.InvalidArgument;
                }
            }

            uint signatureArguments = ArgumentCount(nativeId);
            if (request.ArgumentCount != signatureArguments
                || request.ReturnCount != ReturnCount(nativeId))
            {
                return NativeCallStatus.BadSignature;
            }

            if (ArgumentAt(request.Arguments, 0) == 0)
            {
                return NativeCallStatus.InvalidArgument;
            }

            switch (nativeId)
            {
                case NativeId.RequestModel:
                    if (ArgumentAt(request.Arguments, 1) > 1)
                    {
                        return NativeCallStatus.InvalidArgument;
                    }
                    break;
                case NativeId.CreatePedFromModelAsync:
                case NativeId.CreatePedAsync:
                case NativeId.CreateVehicleAsync:
                case NativeId.CreateObjectAsync:
                    if (!IsFiniteFloatSlot(ArgumentAt(request.Arguments, 1))
                        || !IsFiniteFloatSlot(ArgumentAt(request.Arguments, 2))
                        || !IsFiniteFloatSlot(ArgumentAt(request.Arguments, 3))
                        || !IsFiniteFloatSlot(ArgumentAt(request.Arguments, 4)))
                    {
                        return NativeCallStatus.InvalidArgument;
                    }
                    for (uint index = 5; index < signatureArguments; index++)
                    {
                        if (ArgumentAt(request.Arguments, index) != 0)
                        {
                            return NativeCallStatus.InvalidArgument;
                        }
                    }
                    break;
                case NativeId.SetEntityPosition:
                    if (!IsFiniteFloatSlot(ArgumentAt(request.Arguments, 1))
                        || !IsFiniteFloatSlot(ArgumentAt(request.Arguments, 2))
                        || !IsFiniteFloatSlot(ArgumentAt(request.Arguments, 3))
                        || !IsFiniteFloatSlot(ArgumentAt(request.Arguments, 4)))
                    {
                        return NativeCallStatus.InvalidArgument;
                    }
                    break;
            }

            return NativeCallStatus.Ok;
        }

        internal static bool ValidResponse(NativeCallV1 input, NativeCallV1 response,
            int callbackStatus)
        {
            bool valid = response.Size == input.Size && response.Version == input.Version
                && response.NativeId == input.NativeId
                && response.ArgumentCount == input.ArgumentCount
                && response.ReturnCount == input.ReturnCount
                && response.TimeoutMilliseconds == input.TimeoutMilliseconds
                && response.Reserved == input.Reserved && response.Reserved == 0
                && (response.Flags & ~NativeCallV1.StartedFlag) == 0
                && NativeCallStatusInfo.IsKnown((NativeCallStatus)response.Status)
                && response.Status == callbackStatus
                && response.Arguments.Equals(input.Arguments);
            if (!valid)
            {
                return false;
            }
            if (response.Status != (int)NativeCallStatus.Ok)
            {
                return response.Returns.Equals(input.Returns);
            }
            for (uint index = response.ReturnCount; index < NativeCallV1.ReturnCapacity; index++)
            {
                if (ReturnAt(response.Returns, index) != 0)
                {
                    return false;
                }
            }
            return true;
        }

        internal static NativeCallV1 Failure(NativeCallV1 input, NativeCallStatus status,
            bool mayHaveStarted)
        {
            NativeCallV1 response = input;
            response.Status = (int)status;
            response.Flags = mayHaveStarted ? NativeCallV1.StartedFlag : 0;
            return response;
        }

        internal static ulong ArgumentAt(NativeArgumentSlotsV1 slots, uint index)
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

        internal static uint ArgumentCount(NativeId nativeId)
        {
            switch (nativeId)
            {
                case NativeId.RequestModel: return 2;
                case NativeId.HasModelLoaded: return 1;
                case NativeId.CreatePedFromModelAsync: return 13;
                case NativeId.CreatePedAsync: return 14;
                case NativeId.CreateVehicleAsync: return 14;
                case NativeId.ReleaseModel: return 1;
                case NativeId.CreateObjectAsync: return 11;
                case NativeId.SetEntityPosition: return 5;
                case NativeId.DeleteEntity: return 1;
                default: return 0;
            }
        }

        internal static uint ReturnCount(NativeId nativeId)
        {
            switch (nativeId)
            {
                case NativeId.RequestModel: return 0;
                case NativeId.HasModelLoaded: return 1;
                case NativeId.CreatePedFromModelAsync: return 1;
                case NativeId.CreatePedAsync: return 1;
                case NativeId.CreateVehicleAsync: return 1;
                case NativeId.ReleaseModel: return 0;
                case NativeId.CreateObjectAsync: return 1;
                case NativeId.SetEntityPosition: return 0;
                case NativeId.DeleteEntity: return 0;
                default: return 0;
            }
        }

        internal static ulong FloatBits(float value)
        {
            return BitConverter.ToUInt32(BitConverter.GetBytes(value), 0);
        }

        private static bool IsKnownNativeId(NativeId nativeId)
        {
            switch (nativeId)
            {
                case NativeId.RequestModel:
                case NativeId.HasModelLoaded:
                case NativeId.CreatePedFromModelAsync:
                case NativeId.CreatePedAsync:
                case NativeId.CreateVehicleAsync:
                case NativeId.ReleaseModel:
                case NativeId.CreateObjectAsync:
                case NativeId.SetEntityPosition:
                case NativeId.DeleteEntity:
                    return true;
                default:
                    return false;
            }
        }

        private static bool IsFiniteFloatSlot(ulong slot)
        {
            if ((slot >> 32) != 0)
            {
                return false;
            }
            float value = BitConverter.ToSingle(BitConverter.GetBytes((uint)slot), 0);
            return !float.IsNaN(value) && !float.IsInfinity(value);
        }

        private static ulong ReturnAt(NativeReturnSlotsV1 slots, uint index)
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
                default: return slots.Slot07;
            }
        }
    }
}
