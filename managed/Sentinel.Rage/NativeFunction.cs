using System;
using Sentinel.Managed.Contract;

namespace Rage.Native
{
    /// <summary>
    /// RAGE-style native-call facade over copied NativeCallV1 records.
    ///
    /// Error-status contract (all pre-service rejections carry
    /// MayHaveStarted=false and never contact the service or string
    /// table):
    ///   GetHashKey, every input     -> Unsupported (algorithm unproven)
    ///   Call, routable RVA (below)  -> forwarded to the bound service;
    ///       no context or absent service -> Unsupported, service
    ///       statuses (e.g. NotReady) propagate verbatim
    ///   Call, known metadata-only catalog offset -> Unsupported
    ///   Call, unknown offset        -> NotFound
    ///   CallHash/CallByHash, known proven hash -> Unsupported (no route)
    ///   CallHash/CallByHash, unknown hash (incl. cold-path immediates
    ///       and GET_FRAME_COUNT, whose catalog Hash stays null) -> NotFound
    ///   CallByName, null name       -> InvalidArgument
    ///   CallByName, unknown name    -> NotFound (exact ordinal match only)
    ///   CallByName, known fixture name outside EnterFixture scope
    ///                               -> Unsupported (fixture disabled)
    ///   CallByName, known fixture name in fixture scope without a
    ///       bound INativeCallServiceV1 -> Unsupported via the transport
    /// Calls that reach the transport propagate the service status
    /// verbatim, with MayHaveStarted taken from the response StartedFlag.
    ///
    /// Explicit RVA route (Call by offset only; no hash or name route
    /// exists, because no hash/name mapping is proven): exactly three
    /// exact-build RVAs are routable, each with exactly zero arguments
    /// and one raw sign-extended scalar return slot. The wire NativeId
    /// is the fixed tag 0x5256410000000000UL | (uint)rva, with Flags and
    /// Reserved kept 0, so generic NativeCallV1 validation is unchanged.
    /// Supported return types are long, ulong and object (object yields
    /// a boxed long); any other Type is BadSignature before the service.
    /// Not routable: every other catalog offset stays metadata-only.
    /// </summary>
    public static class NativeFunction
    {
        private const ulong RvaNativeIdTag = 0x5256410000000000UL;

        private static readonly ulong[] RoutableRvas = new ulong[]
        {
            0x03E85810UL, 0x03E857D0UL, 0x03E85700UL
        };
        /// <summary>
        /// Unsupported: local documentation records the name-hash signature
        /// but does not prove its exact algorithm, encoding or case rules.
        /// </summary>
        public static uint GetHashKey(string text)
        {
            throw LocalCompatibility.Unsupported("NativeFunction.GetHashKey",
                "The repository does not prove the exact name-hash algorithm, encoding and case rules against known pairs.");
        }

        public static object Call(ulong offset, params NativeArgument[] arguments)
        {
            return Call(offset, typeof(object), arguments);
        }

        public static object Call(ulong offset, Type returnType,
            params NativeArgument[] arguments)
        {
            return InvokeRvaOffset(offset, returnType, arguments);
        }

        public static T Call<T>(ulong offset, params NativeArgument[] arguments)
        {
            return (T)InvokeRvaOffset(offset, typeof(T), arguments);
        }

        public static object CallHash(ulong hash, params NativeArgument[] arguments)
        {
            return CallHash(hash, typeof(object), arguments);
        }

        public static object CallHash(ulong hash, Type returnType,
            params NativeArgument[] arguments)
        {
            throw TitleHashUnavailable(hash);
        }

        public static T CallHash<T>(ulong hash, params NativeArgument[] arguments)
        {
            throw TitleHashUnavailable(hash);
        }

        public static object CallByHash(ulong hash, params NativeArgument[] arguments)
        {
            return CallHash(hash, arguments);
        }

        public static object CallByHash(ulong hash, Type returnType,
            params NativeArgument[] arguments)
        {
            return CallHash(hash, returnType, arguments);
        }

        public static T CallByHash<T>(ulong hash, params NativeArgument[] arguments)
        {
            return CallHash<T>(hash, arguments);
        }

        public static object CallByName(string name, params NativeArgument[] arguments)
        {
            FixtureNativeSignature signature = ResolveFixtureName(name);
            return InvokeFixture(signature, signature.ReturnType, arguments);
        }

        public static object CallByName(string name, Type returnType,
            params NativeArgument[] arguments)
        {
            return InvokeFixture(ResolveFixtureName(name), returnType, arguments);
        }

        public static T CallByName<T>(string name, params NativeArgument[] arguments)
        {
            return (T)InvokeFixture(ResolveFixtureName(name), typeof(T), arguments);
        }

        private static FixtureNativeSignature ResolveFixtureName(string name)
        {
            if (name == null)
            {
                throw new NativeCallException(NativeCallStatus.InvalidArgument,
                    "NativeFunction.CallByName", false);
            }
            FixtureNativeSignature signature;
            if (!FixtureNativeCatalog.TryGetByName(name, out signature))
            {
                // Exact ordinal resolution first, scope second: an unknown
                // name is NotFound in every scope, a known title name is
                // Unsupported (metadata only, never routed), and only a
                // known fixture name reaches the scope gate below.
                NativeCallSignature title;
                if (NativeCatalog.TryGetByName(name, out title))
                {
                    throw LocalCompatibility.Unsupported("NativeFunction.CallByName",
                        "The title name is catalog metadata only; no proven name-to-handler route is installed.");
                }
                throw new NativeCallException(NativeCallStatus.NotFound,
                    "NativeFunction.CallByName", false);
            }
            if (!LocalCompatibility.FixtureNativeEnabled)
            {
                throw LocalCompatibility.Unsupported("NativeFunction.CallByName",
                    "Synthetic fixture names require an active LocalCompatibility.EnterFixture scope.");
            }
            return signature;
        }

        private static bool IsRoutableRva(ulong offset)
        {
            for (int index = 0; index < RoutableRvas.Length; index++)
            {
                if (RoutableRvas[index] == offset) return true;
            }
            return false;
        }

        private static object InvokeRvaOffset(ulong offset, Type returnType,
            NativeArgument[] arguments)
        {
            const string operation = "NativeFunction.Call";
            if (!IsRoutableRva(offset))
            {
                throw TitleOffsetUnavailable(offset);
            }
            if (arguments == null || arguments.Length != 0)
            {
                NativeCallStatus countStatus = arguments != null
                    && arguments.Length > 32
                    ? NativeCallStatus.Bounds : NativeCallStatus.BadSignature;
                throw new NativeCallException(countStatus, operation, false);
            }
            if (returnType == null
                || (returnType != typeof(object) && returnType != typeof(long)
                    && returnType != typeof(ulong)))
            {
                throw new NativeCallException(NativeCallStatus.BadSignature,
                    operation, false);
            }

            Sentinel.PluginContext context =
                NativeCallServiceAdapter.RequireContext(operation);

            NativeCallV1 request = new NativeCallV1();
            request.Size = NativeCallV1.ByteSize;
            request.Version = NativeCallV1.RecordVersion;
            request.NativeId = RvaNativeIdTag | (offset & 0xFFFFFFFFUL);
            request.ArgumentCount = 0;
            request.ReturnCount = 1;
            request.TimeoutMilliseconds = Sentinel.NativeCalls.DefaultTimeoutMilliseconds;
            // Flags, Status and Reserved stay 0; all argument slots stay 0.

            NativeCallV1 response = NativeCallServiceAdapter.Call(context,
                request, operation);
            bool started = (response.Flags & NativeCallV1.StartedFlag) != 0;
            NativeCallStatus status = (NativeCallStatus)response.Status;
            if (status != NativeCallStatus.Ok)
            {
                throw new NativeCallException(status, operation, started);
            }
            long raw = unchecked((long)response.Returns.Slot00);
            if (returnType == typeof(ulong))
            {
                return unchecked((ulong)raw);
            }
            return raw;
        }

        private static NativeCallException TitleOffsetUnavailable(ulong offset)
        {
            NativeCallSignature entry;
            if (!NativeCatalog.TryGetByOffset(offset, out entry))
            {
                return new NativeCallException(NativeCallStatus.NotFound,
                    "NativeFunction.Call", false);
            }
            // Known exact-build candidate that is not one of the three
            // routable RVAs: metadata only, never forwarded (its catalog
            // row carries no NativeId route; RouteAvailable stays false).
            return LocalCompatibility.Unsupported("NativeFunction.Call",
                "The known catalog offset is metadata only and is not one of the three qualified RVA routes.");
        }

        private static NativeCallException TitleHashUnavailable(ulong hash)
        {
            NativeCallSignature entry;
            if (NativeCatalog.TryGetByHash(hash, out entry))
            {
                // A proven hash would still have no route (above). No
                // catalog row has a proven Hash today, so this branch is
                // unreachable until a row gains one.
                return LocalCompatibility.Unsupported("NativeFunction.CallHash",
                    "The catalog hash has no installed handler route.");
            }
            return new NativeCallException(NativeCallStatus.NotFound,
                "NativeFunction.CallHash", false);
        }

        private static object InvokeFixture(FixtureNativeSignature signature,
            Type returnType, NativeArgument[] arguments)
        {
            string operation = "NativeFunction." + signature.Name;
            if (returnType == null || returnType != signature.ReturnType)
            {
                throw new NativeCallException(NativeCallStatus.BadSignature,
                    operation, false);
            }
            if (arguments == null || arguments.Length != signature.ArgumentCount)
            {
                NativeCallStatus countStatus = arguments != null
                    && arguments.Length > 32
                    ? NativeCallStatus.Bounds : NativeCallStatus.BadSignature;
                throw new NativeCallException(countStatus, operation, false);
            }
            for (int index = 0; index < arguments.Length; index++)
            {
                if (arguments[index].Kind != signature.GetArgumentKind((uint)index))
                {
                    throw new NativeCallException(NativeCallStatus.BadSignature,
                        operation, false);
                }
            }

            Sentinel.PluginContext context =
                NativeCallServiceAdapter.RequireContext(operation);

            // Held in a local for the whole synchronous operation (Pack,
            // transport call, return Read below). Strings cross only as
            // opaque table IDs in copied slots; the caller-held
            // EnterFixture scope roots this host-owned table until then.
            INativeStringTableV1 stringTable = null;
            if (ContainsString(arguments) || signature.ReturnType == typeof(string))
            {
                stringTable = NativeCallServiceAdapter.RequireStringTable(operation);
            }

            NativeArgumentSlotsV1 packed;
            uint slotCount;
            NativeCallStatus packStatus = NativeArgumentPacker.Pack(arguments,
                stringTable, out packed, out slotCount);
            if (packStatus != NativeCallStatus.Ok)
            {
                throw new NativeCallException(packStatus, operation, false);
            }
            if (slotCount > NativeCallV1.ArgumentCapacity)
            {
                throw new NativeCallException(NativeCallStatus.Bounds, operation, false);
            }

            NativeCallV1 request = new NativeCallV1();
            request.Size = NativeCallV1.ByteSize;
            request.Version = NativeCallV1.RecordVersion;
            request.NativeId = signature.FixtureId;
            request.ArgumentCount = slotCount;
            request.ReturnCount = signature.ReturnType == typeof(void)
                ? 0U : ReturnSlotCount(signature.ReturnType);
            request.TimeoutMilliseconds = Sentinel.NativeCalls.DefaultTimeoutMilliseconds;
            request.Arguments = packed;

            // Existing NativeCallV1 transport via the bound context:
            // validated once, never retried, service exceptions propagate.
            NativeCallV1 response = NativeCallServiceAdapter.Call(context,
                request, operation);
            bool started = (response.Flags & NativeCallV1.StartedFlag) != 0;
            NativeCallStatus status = (NativeCallStatus)response.Status;
            if (status != NativeCallStatus.Ok)
            {
                throw new NativeCallException(status, operation, started);
            }
            if (signature.ReturnType == typeof(void))
            {
                return null;
            }
            if (signature.ReturnType == typeof(string))
            {
                ulong stringId = response.Returns.Slot00;
                if (stringId == 0)
                {
                    throw new NativeCallException(NativeCallStatus.BadState,
                        operation, started);
                }
                string value;
                NativeCallStatus readStatus = stringTable.Read(stringId, out value);
                if (!NativeCallStatusInfo.IsKnown(readStatus)
                    || readStatus != NativeCallStatus.Ok || value == null)
                {
                    throw new NativeCallException(NativeCallStatus.BadState,
                        operation, started);
                }
                return value;
            }
            return ReadReturn(signature.ReturnType, response.Returns, operation, started);
        }

        private static object ReadReturn(Type returnType, NativeReturnSlotsV1 slots,
            string operation, bool started)
        {
            ulong bits = slots.Slot00;
            if (returnType == typeof(int))
            {
                int value = unchecked((int)bits);
                if (unchecked((ulong)(long)value) != bits)
                    throw new NativeCallException(NativeCallStatus.BadState, operation, started);
                return value;
            }
            if (returnType == typeof(uint))
            {
                if (bits > uint.MaxValue)
                    throw new NativeCallException(NativeCallStatus.BadState, operation, started);
                return (uint)bits;
            }
            if (returnType == typeof(bool))
            {
                if (bits > 1)
                    throw new NativeCallException(NativeCallStatus.BadState, operation, started);
                return bits == 1;
            }
            if (returnType == typeof(float))
                return ReadSingle(bits, operation, started);
            if (returnType == typeof(Vector3))
            {
                return new Vector3(ReadSingle(slots.Slot00, operation, started),
                    ReadSingle(slots.Slot01, operation, started),
                    ReadSingle(slots.Slot02, operation, started));
            }
            throw new NativeCallException(NativeCallStatus.BadSignature, operation, false);
        }

        private static float ReadSingle(ulong bits, string operation, bool started)
        {
            if ((bits >> 32) != 0)
                throw new NativeCallException(NativeCallStatus.BadState, operation, started);
            float value = BitConverter.ToSingle(BitConverter.GetBytes((uint)bits), 0);
            if (float.IsNaN(value) || float.IsInfinity(value))
                throw new NativeCallException(NativeCallStatus.BadState, operation, started);
            return value;
        }

        private static uint ReturnSlotCount(Type returnType)
        {
            return returnType == typeof(Vector3) ? 3U : 1U;
        }

        private static bool ContainsString(NativeArgument[] arguments)
        {
            for (int index = 0; index < arguments.Length; index++)
                if (arguments[index].Kind == NativeArgumentKind.String) return true;
            return false;
        }
    }
}
