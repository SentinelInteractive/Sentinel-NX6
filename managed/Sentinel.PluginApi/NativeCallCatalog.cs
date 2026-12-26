using System;
using Sentinel.Managed.Contract;

namespace Sentinel
{
    public enum NativeValueKind
    {
        Unknown,
        ModelKey,
        Boolean,
        Single,
        ReservedZero,
        HostEntityId
    }

    /// <summary>
    /// Copied scalar schemas for the existing synthetic host operations.
    /// These are not recovered title parameter types or an enabled-call list.
    /// </summary>
    [Serializable]
    public sealed class NativeCallSignature
    {
        private readonly NativeSignatureV1 _candidate;
        private readonly string _name;
        private readonly NativeValueKind[] _arguments;
        private readonly NativeValueKind _returnKind;
        private readonly bool _supportsTypedCall;

        internal NativeCallSignature(NativeSignatureV1 candidate)
        {
            _candidate = candidate;
            uint expectedReturns = 0;
            switch (candidate.NativeId)
            {
                case NativeId.RequestModel:
                    _name = "RequestModel";
                    _arguments = new[] { NativeValueKind.ModelKey, NativeValueKind.Boolean };
                    break;
                case NativeId.HasModelLoaded:
                    _name = "HasModelLoaded";
                    _arguments = new[] { NativeValueKind.ModelKey };
                    _returnKind = NativeValueKind.Boolean;
                    expectedReturns = 1;
                    break;
                case NativeId.ReleaseModel:
                    _name = "ReleaseModel";
                    _arguments = new[] { NativeValueKind.ModelKey };
                    break;
                case NativeId.CreatePedFromModelAsync:
                    _name = "CreatePedFromModelAsync";
                    _arguments = CreatorArguments(13);
                    _returnKind = NativeValueKind.HostEntityId;
                    expectedReturns = 1;
                    break;
                case NativeId.CreatePedAsync:
                    _name = "CreatePedAsync";
                    _arguments = CreatorArguments(14);
                    _returnKind = NativeValueKind.HostEntityId;
                    expectedReturns = 1;
                    break;
                case NativeId.CreateVehicleAsync:
                    _name = "CreateVehicleAsync";
                    _arguments = CreatorArguments(14);
                    _returnKind = NativeValueKind.HostEntityId;
                    expectedReturns = 1;
                    break;
                case NativeId.CreateObjectAsync:
                    _name = "CreateObjectAsync";
                    _arguments = CreatorArguments(11);
                    _returnKind = NativeValueKind.HostEntityId;
                    expectedReturns = 1;
                    break;
                case NativeId.SetEntityPosition:
                    _name = "SetEntityPosition";
                    _arguments = new[] { NativeValueKind.HostEntityId, NativeValueKind.Single,
                        NativeValueKind.Single, NativeValueKind.Single, NativeValueKind.Single };
                    break;
                case NativeId.DeleteEntity:
                    _name = "DeleteEntity";
                    _arguments = new[] { NativeValueKind.HostEntityId };
                    break;
            }
            _supportsTypedCall = _arguments != null
                && candidate.ArgumentCount == (uint)_arguments.Length
                && candidate.ReturnCount == expectedReturns;
        }

        public NativeId NativeId { get { return _candidate.NativeId; } }
        public string Name { get { return _name; } }
        public uint ArgumentCount { get { return _candidate.ArgumentCount; } }
        public uint ReturnCount { get { return _candidate.ReturnCount; } }
        public bool ProductionEnabled { get { return false; } }
        public bool SyntheticOnly { get { return _candidate.SyntheticOnly; } }
        public bool SupportsTypedCall { get { return _supportsTypedCall; } }
        public bool ScalarSchemaIsSynthetic { get { return true; } }
        public string Source
        {
            get
            {
                return "managed/ABI.md; managed/Sentinel.Managed.Contract/NativeCatalogV1.cs; "
                    + "managed/Sentinel.Managed.Bootstrap/NativeCallValidation.cs";
            }
        }

        public NativeValueKind GetArgumentKind(uint index)
        {
            return _supportsTypedCall && index < ArgumentCount
                ? _arguments[(int)index] : NativeValueKind.Unknown;
        }

        public NativeValueKind GetReturnKind(uint index)
        {
            return _supportsTypedCall && index < ReturnCount
                ? _returnKind : NativeValueKind.Unknown;
        }

        internal bool ValidReturns(NativeCallV1 response)
        {
            return ReturnCount == 0 || NativeScalarRules.Valid(_returnKind, response.Returns.Slot00);
        }

        private static NativeValueKind[] CreatorArguments(int count)
        {
            NativeValueKind[] arguments = new NativeValueKind[count];
            arguments[0] = NativeValueKind.ModelKey;
            for (int index = 1; index < 5; index++) arguments[index] = NativeValueKind.Single;
            for (int index = 5; index < count; index++) arguments[index] = NativeValueKind.ReservedZero;
            return arguments;
        }
    }

    public static class NativeCallCatalog
    {
        private static readonly NativeCallSignature[] Candidates = CreateCandidates();

        public static NativeCallSignature[] GetCandidates()
        {
            return (NativeCallSignature[])Candidates.Clone();
        }

        public static bool TryGetSignature(NativeId nativeId, out NativeCallSignature signature)
        {
            foreach (NativeCallSignature candidate in Candidates)
            {
                if (candidate.NativeId == nativeId)
                {
                    signature = candidate;
                    return true;
                }
            }
            signature = null;
            return false;
        }

        private static NativeCallSignature[] CreateCandidates()
        {
            NativeSignatureV1[] candidates = NativeCatalogV1.GetCandidates();
            NativeCallSignature[] result = new NativeCallSignature[candidates.Length];
            for (int index = 0; index < result.Length; index++)
                result[index] = new NativeCallSignature(candidates[index]);
            return result;
        }
    }

    internal static class NativeScalarRules
    {
        internal static bool Valid(NativeValueKind kind, ulong bits)
        {
            switch (kind)
            {
                case NativeValueKind.ModelKey:
                case NativeValueKind.HostEntityId:
                    return bits != 0;
                case NativeValueKind.Boolean:
                    return bits <= 1;
                case NativeValueKind.Single:
                    if ((bits >> 32) != 0) return false;
                    float value = BitConverter.ToSingle(BitConverter.GetBytes((uint)bits), 0);
                    return !float.IsNaN(value) && !float.IsInfinity(value);
                case NativeValueKind.ReservedZero:
                    return bits == 0;
                default:
                    return false;
            }
        }
    }
}
