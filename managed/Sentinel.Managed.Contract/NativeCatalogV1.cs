using System;

namespace Sentinel.Managed.Contract
{
    /// <summary>Sentinel operation IDs, not addresses or title name hashes.</summary>
    public enum NativeId : ulong
    {
        None = 0,
        RequestModel = 1,
        HasModelLoaded = 2,
        CreatePedFromModelAsync = 3,
        CreatePedAsync = 4,
        CreateVehicleAsync = 5,
        ReleaseModel = 6,
        CreateObjectAsync = 7,
        // Synthetic host-registry operations, not title pointer signatures.
        SetEntityPosition = 8,
        DeleteEntity = 9
    }

    [Serializable]
    public struct NativeSignatureV1
    {
        private readonly NativeId _nativeId;
        private readonly uint _argumentCount;
        private readonly uint _returnCount;

        internal NativeSignatureV1(NativeId nativeId, uint argumentCount, uint returnCount)
        {
            _nativeId = nativeId;
            _argumentCount = argumentCount;
            _returnCount = returnCount;
        }

        public NativeId NativeId { get { return _nativeId; } }
        public uint ArgumentCount { get { return _argumentCount; } }
        public uint ReturnCount { get { return _returnCount; } }
        public bool ProductionEnabled { get { return false; } }
        public bool SyntheticOnly
        {
            get { return _nativeId == NativeId.SetEntityPosition || _nativeId == NativeId.DeleteEntity; }
        }
    }

    public static class NativeCatalogV1
    {
        public const string ExactBuild = "1.0.2.1";
        public const string OriginalExecutableSha256 =
            "e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993";

        /// <summary>Returns copied research metadata, never an enabled-call list.</summary>
        public static NativeSignatureV1[] GetCandidates()
        {
            return new NativeSignatureV1[]
            {
                new NativeSignatureV1(NativeId.RequestModel, 2, 0),
                new NativeSignatureV1(NativeId.HasModelLoaded, 1, 1),
                new NativeSignatureV1(NativeId.CreatePedFromModelAsync, 13, 1),
                new NativeSignatureV1(NativeId.CreatePedAsync, 14, 1),
                new NativeSignatureV1(NativeId.CreateVehicleAsync, 14, 1),
                new NativeSignatureV1(NativeId.ReleaseModel, 1, 0),
                new NativeSignatureV1(NativeId.CreateObjectAsync, 11, 1),
                new NativeSignatureV1(NativeId.SetEntityPosition, 5, 0),
                new NativeSignatureV1(NativeId.DeleteEntity, 1, 0)
            };
        }
    }
}
