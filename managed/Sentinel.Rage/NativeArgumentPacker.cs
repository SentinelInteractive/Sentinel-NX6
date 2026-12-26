using System;
using Sentinel.Managed.Contract;

namespace Rage.Native
{
    public static class NativeArgumentPacker
    {
        public const uint Capacity = NativeCallV1.ArgumentCapacity;

        public static NativeCallStatus Pack(NativeArgument[] arguments,
            INativeStringTableV1 stringTable, out NativeArgumentSlotsV1 slots,
            out uint slotCount)
        {
            slots = new NativeArgumentSlotsV1();
            slotCount = 0;
            if (arguments == null)
            {
                return NativeCallStatus.InvalidArgument;
            }

            ulong required = 0;
            for (int index = 0; index < arguments.Length; index++)
            {
                NativeArgument argument = arguments[index];
                if (!Valid(argument))
                {
                    return NativeCallStatus.InvalidArgument;
                }
                required += argument.Kind == NativeArgumentKind.Vector3 ? 3UL : 1UL;
                if (required > Capacity)
                {
                    return NativeCallStatus.Bounds;
                }
            }
            if (HasString(arguments) && stringTable == null)
            {
                return NativeCallStatus.Unsupported;
            }

            uint outputIndex = 0;
            for (int index = 0; index < arguments.Length; index++)
            {
                NativeArgument argument = arguments[index];
                ulong bits;
                switch (argument.Kind)
                {
                    case NativeArgumentKind.Int32:
                        bits = unchecked((ulong)argument.Int32Value);
                        SetSlot(ref slots, outputIndex++, bits);
                        break;
                    case NativeArgumentKind.UInt32:
                        bits = argument.UInt64Value;
                        SetSlot(ref slots, outputIndex++, bits);
                        break;
                    case NativeArgumentKind.Single:
                        bits = BitConverter.ToUInt32(BitConverter.GetBytes(argument.SingleValue), 0);
                        SetSlot(ref slots, outputIndex++, bits);
                        break;
                    case NativeArgumentKind.Boolean:
                        SetSlot(ref slots, outputIndex++, argument.BooleanValue ? 1UL : 0UL);
                        break;
                    case NativeArgumentKind.Vector3:
                        Vector3 vector = argument.Vector3Value;
                        SetSlot(ref slots, outputIndex++, SingleBits(vector.X));
                        SetSlot(ref slots, outputIndex++, SingleBits(vector.Y));
                        SetSlot(ref slots, outputIndex++, SingleBits(vector.Z));
                        break;
                    case NativeArgumentKind.String:
                        ulong stringId;
                        NativeCallStatus status = stringTable.Intern(argument.StringValue,
                            out stringId);
                        if (!NativeCallStatusInfo.IsKnown(status))
                        {
                            return NativeCallStatus.BadState;
                        }
                        if (status != NativeCallStatus.Ok)
                        {
                            return status;
                        }
                        if (stringId == 0)
                        {
                            return NativeCallStatus.InvalidArgument;
                        }
                        SetSlot(ref slots, outputIndex++, stringId);
                        break;
                    case NativeArgumentKind.ModelKey:
                        if (argument.UInt64Value == 0)
                        {
                            return NativeCallStatus.InvalidArgument;
                        }
                        SetSlot(ref slots, outputIndex++, argument.UInt64Value);
                        break;
                    default:
                        return NativeCallStatus.InvalidArgument;
                }
            }
            slotCount = outputIndex;
            return NativeCallStatus.Ok;
        }

        private static bool Valid(NativeArgument argument)
        {
            switch (argument.Kind)
            {
                case NativeArgumentKind.Int32:
                case NativeArgumentKind.UInt32:
                case NativeArgumentKind.Boolean:
                    return true;
                case NativeArgumentKind.Single:
                    return Finite(argument.SingleValue);
                case NativeArgumentKind.Vector3:
                    Vector3 vector = argument.Vector3Value;
                    return Finite(vector.X) && Finite(vector.Y) && Finite(vector.Z);
                case NativeArgumentKind.String:
                    return argument.StringValue != null;
                case NativeArgumentKind.ModelKey:
                    return argument.UInt64Value != 0;
                default:
                    return false;
            }
        }

        private static bool HasString(NativeArgument[] arguments)
        {
            for (int index = 0; index < arguments.Length; index++)
            {
                if (arguments[index].Kind == NativeArgumentKind.String)
                {
                    return true;
                }
            }
            return false;
        }

        private static bool Finite(float value)
        {
            return !float.IsNaN(value) && !float.IsInfinity(value);
        }

        private static ulong SingleBits(float value)
        {
            return BitConverter.ToUInt32(BitConverter.GetBytes(value), 0);
        }

        private static void SetSlot(ref NativeArgumentSlotsV1 slots,
            uint index, ulong value)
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
