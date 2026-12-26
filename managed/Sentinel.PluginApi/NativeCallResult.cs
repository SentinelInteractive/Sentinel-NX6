using System;
using Sentinel.Managed.Contract;

namespace Sentinel
{
    /// <summary>
    /// A copied synchronous result. Read payloads only through a successful
    /// TryGet method. A possibly-started failure or exception cannot justify
    /// an automatic retry; storage and cleanup remain host-owned.
    /// </summary>
    [Serializable]
    public struct NativeCallResult
    {
        private readonly bool _hasResponse;
        private readonly NativeCallV1 _response;
        private readonly NativeValueKind _returnKind;
        private readonly NativeCalls _issuer;

        internal NativeCallResult(NativeCallV1 response, NativeValueKind returnKind, NativeCalls issuer)
        {
            _hasResponse = true;
            _response = response;
            _returnKind = returnKind;
            _issuer = issuer;
        }

        public NativeCallStatus Status
        {
            get { return _hasResponse ? (NativeCallStatus)_response.Status : NativeCallStatus.BadState; }
        }
        public bool Succeeded { get { return _hasResponse && Status == NativeCallStatus.Ok; } }
        public bool MayHaveStarted
        {
            get { return _hasResponse && (_response.Flags & NativeCallV1.StartedFlag) != 0; }
        }

        public bool TryGetBoolean(out bool value)
        {
            value = false;
            if (!Succeeded || _returnKind != NativeValueKind.Boolean
                || !NativeScalarRules.Valid(_returnKind, _response.Returns.Slot00)) return false;
            value = _response.Returns.Slot00 == 1;
            return true;
        }

        public bool TryGetEntityId(out NativeEntityId entity)
        {
            entity = new NativeEntityId();
            if (!Succeeded || _returnKind != NativeValueKind.HostEntityId || _issuer == null
                || !NativeScalarRules.Valid(_returnKind, _response.Returns.Slot00)) return false;
            entity = new NativeEntityId(_issuer, _response.Returns.Slot00);
            return true;
        }
    }
}
