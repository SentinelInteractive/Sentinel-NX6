using System;

namespace Sentinel
{
    /// <summary>
    /// A synthetic host registry value returned by this NativeCalls facade.
    /// It is not an EntityRef, title reference, task, pointer or lifetime hold.
    /// The bound host must revalidate ownership and lifetime on every use.
    /// </summary>
    [Serializable]
    public struct NativeEntityId
    {
        private readonly NativeCalls _issuer;
        private readonly ulong _value;

        internal NativeEntityId(NativeCalls issuer, ulong value)
        {
            _issuer = issuer;
            _value = value;
        }

        public bool IsValid { get { return _issuer != null && _value != 0; } }

        internal bool TryGetValue(NativeCalls issuer, out ulong value)
        {
            value = _value;
            return IsValid && Object.ReferenceEquals(_issuer, issuer);
        }
    }

    /// <summary>One copied value whose kind must match the selected scalar schema.</summary>
    [Serializable]
    public struct NativeArgument
    {
        private readonly NativeValueKind _kind;
        private readonly ulong _bits;
        private readonly NativeEntityId _entity;

        private NativeArgument(NativeValueKind kind, ulong bits, NativeEntityId entity)
        {
            _kind = kind;
            _bits = bits;
            _entity = entity;
        }

        public NativeValueKind Kind { get { return _kind; } }

        public static NativeArgument FromModelKey(ModelKey model)
        {
            return new NativeArgument(NativeValueKind.ModelKey, model.Value, new NativeEntityId());
        }

        public static NativeArgument FromBoolean(bool value)
        {
            return new NativeArgument(NativeValueKind.Boolean, value ? 1UL : 0UL, new NativeEntityId());
        }

        public static NativeArgument FromSingle(float value)
        {
            return new NativeArgument(NativeValueKind.Single,
                BitConverter.ToUInt32(BitConverter.GetBytes(value), 0), new NativeEntityId());
        }

        public static NativeArgument FromEntityId(NativeEntityId entity)
        {
            return new NativeArgument(NativeValueKind.HostEntityId, 0, entity);
        }

        public static NativeArgument ReservedZero
        {
            get { return new NativeArgument(NativeValueKind.ReservedZero, 0, new NativeEntityId()); }
        }

        internal bool TryGetValue(NativeCalls issuer, out ulong bits)
        {
            bits = _bits;
            if (_kind == NativeValueKind.HostEntityId) return _entity.TryGetValue(issuer, out bits);
            return NativeScalarRules.Valid(_kind, bits);
        }
    }
}
