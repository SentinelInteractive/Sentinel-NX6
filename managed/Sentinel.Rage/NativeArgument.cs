namespace Rage.Native
{
    public enum NativeArgumentKind
    {
        Unknown,
        Int32,
        UInt32,
        Single,
        Boolean,
        Vector3,
        String,
        ModelKey
    }

    /// <summary>Owned managed scalar input for the local copied-call facade.</summary>
    public struct NativeArgument
    {
        private readonly NativeArgumentKind _kind;
        private readonly long _int32;
        private readonly ulong _uint64;
        private readonly float _single;
        private readonly bool _boolean;
        private readonly Vector3 _vector3;
        private readonly string _string;

        private NativeArgument(NativeArgumentKind kind, long int32, ulong uint64,
            float single, bool boolean, Vector3 vector3, string text)
        {
            _kind = kind;
            _int32 = int32;
            _uint64 = uint64;
            _single = single;
            _boolean = boolean;
            _vector3 = vector3;
            _string = text;
        }

        public NativeArgumentKind Kind { get { return _kind; } }

        internal long Int32Value { get { return _int32; } }
        internal ulong UInt64Value { get { return _uint64; } }
        internal float SingleValue { get { return _single; } }
        internal bool BooleanValue { get { return _boolean; } }
        internal Vector3 Vector3Value { get { return _vector3; } }
        internal string StringValue { get { return _string; } }

        public static implicit operator NativeArgument(int value)
        {
            return new NativeArgument(NativeArgumentKind.Int32, value, 0, 0, false,
                default(Vector3), null);
        }

        public static implicit operator NativeArgument(uint value)
        {
            return new NativeArgument(NativeArgumentKind.UInt32, 0, value, 0, false,
                default(Vector3), null);
        }

        public static implicit operator NativeArgument(float value)
        {
            return new NativeArgument(NativeArgumentKind.Single, 0, 0, value, false,
                default(Vector3), null);
        }

        public static implicit operator NativeArgument(bool value)
        {
            return new NativeArgument(NativeArgumentKind.Boolean, 0, 0, 0, value,
                default(Vector3), null);
        }

        public static implicit operator NativeArgument(Vector3 value)
        {
            return new NativeArgument(NativeArgumentKind.Vector3, 0, 0, 0, false,
                value, null);
        }

        public static implicit operator NativeArgument(string value)
        {
            return new NativeArgument(NativeArgumentKind.String, 0, 0, 0, false,
                default(Vector3), value);
        }

        public static implicit operator NativeArgument(Sentinel.ModelKey value)
        {
            return new NativeArgument(NativeArgumentKind.ModelKey, 0, value.Value, 0,
                false, default(Vector3), null);
        }
    }
}
