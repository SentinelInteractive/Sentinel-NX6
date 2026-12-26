using System;
using System.Runtime.InteropServices;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Default-domain resident bootstrap entry point.
    //
    // The native host loads this assembly into the default AppDomain and
    // calls Init through ExecuteInDefaultAppDomain with the hexadecimal
    // address of a BridgeV1 table it owns. Init publishes four stdcall
    // function pointers into that table and returns a status code.
    //
    // The delegates are stored in static fields and never cleared: on
    // .NET Framework there is no UnmanagedCallersOnly, so a collected
    // delegate would leave the native table pointing at freed code.
    // ExecuteInDefaultAppDomain has no usable error channel back to
    // native code beyond this return value, so nothing may escape.
    public static class Entry
    {
        private const int BridgeTableSize = 48;
        private const int BridgeSizeOffset = 0;
        private const int BridgeVersionOffset = 4;
        private const int BridgeLoadOffset = 8;
        private const int BridgeAdvanceOffset = 16;
        private const int BridgeUnloadOffset = 24;
        private const int BridgeInspectOffset = 32;
        private const int BridgeHostApiOffset = 40;

        private const ulong MinBridgeAddress = 0x10000UL;
        private const ulong MaxBridgeAddress = 0x00007FFFFFFFFFCFUL;

        private static readonly object InitGate = new object();
        private static int _initialized;
        private static ulong _bridgeAddress;

        private static BridgeLoadDelegate _loadDelegate;
        private static BridgeAdvanceDelegate _advanceDelegate;
        private static BridgeUnloadDelegate _unloadDelegate;
        private static BridgeInspectDelegate _inspectDelegate;

        public static int Init(string bridgeAddressHex)
        {
            try
            {
                ulong address;
                if (!TryParseAddress(bridgeAddressHex, out address))
                {
                    return Status.Rejected;
                }
                lock (InitGate)
                {
                    // Validate the managed ABI layout before any native
                    // read: 48 bytes total, Load at 8, Advance at 16,
                    // Unload at 24, Inspect at 32 and HostApi at 40.
                    if (Marshal.SizeOf(typeof(BridgeV1Native)) != BridgeTableSize ||
                        OffsetOf("Size") != BridgeSizeOffset ||
                        OffsetOf("Version") != BridgeVersionOffset ||
                        OffsetOf("Load") != BridgeLoadOffset ||
                        OffsetOf("Advance") != BridgeAdvanceOffset ||
                        OffsetOf("Unload") != BridgeUnloadOffset ||
                        OffsetOf("Inspect") != BridgeInspectOffset ||
                        OffsetOf("HostApi") != BridgeHostApiOffset)
                    {
                        return Status.Rejected;
                    }

                    bool alreadyInitialized = _initialized != 0;
                    if (alreadyInitialized && address != _bridgeAddress)
                    {
                        // First-init latch remains resident: the same
                        // table may be revalidated and re-published,
                        // a second table is refused without touching it.
                        return Status.Rejected;
                    }

                    IntPtr pointer = new IntPtr(unchecked((long)address));

                    // Precondition: the host address denotes a valid,
                    // writable allocation for the published table. A
                    // bad pointer can raise an AV/CSE that C# cannot
                    // reliably catch, so nothing here claims otherwise.
                    // Read only the Size/Version prefix first; the rest
                    // of the 48-byte table is not touched until it passes.
                    uint size = unchecked((uint)Marshal.ReadInt32(pointer, BridgeSizeOffset));
                    uint version = unchecked((uint)Marshal.ReadInt32(pointer, BridgeVersionOffset));
                    if (size != unchecked((uint)BridgeTableSize))
                    {
                        return Status.Rejected;
                    }
                    if (version != unchecked((uint)ContractInfo.Version))
                    {
                        return Status.Rejected;
                    }

                    // Only now may HostApi at offset 40 be accessed.
                    IntPtr hostApi = Marshal.ReadIntPtr(pointer, BridgeHostApiOffset);
                    if (hostApi == IntPtr.Zero)
                    {
                        return Status.Rejected;
                    }
                    string hostApiError;
                    if (!BootstrapHost.TryCaptureHostApi(hostApi, out hostApiError))
                    {
                        return Status.Rejected;
                    }

                    // Root the delegates once, before any pointer is
                    // published; re-publication reuses the same four
                    // static delegates and never replaces them.
                    if (_loadDelegate == null)
                    {
                        _loadDelegate = new BridgeLoadDelegate(BootstrapHost.LoadBoundary);
                    }
                    if (_advanceDelegate == null)
                    {
                        _advanceDelegate = new BridgeAdvanceDelegate(BootstrapHost.AdvanceBoundary);
                    }
                    if (_unloadDelegate == null)
                    {
                        _unloadDelegate = new BridgeUnloadDelegate(BootstrapHost.UnloadBoundary);
                    }
                    if (_inspectDelegate == null)
                    {
                        _inspectDelegate = new BridgeInspectDelegate(BootstrapHost.InspectBoundary);
                    }

                    // Precompute all four pointers before publishing any.
                    IntPtr loadPointer = Marshal.GetFunctionPointerForDelegate(_loadDelegate);
                    IntPtr advancePointer = Marshal.GetFunctionPointerForDelegate(_advanceDelegate);
                    IntPtr unloadPointer = Marshal.GetFunctionPointerForDelegate(_unloadDelegate);
                    IntPtr inspectPointer = Marshal.GetFunctionPointerForDelegate(_inspectDelegate);
                    if (loadPointer == IntPtr.Zero ||
                        advancePointer == IntPtr.Zero ||
                        unloadPointer == IntPtr.Zero ||
                        inspectPointer == IntPtr.Zero)
                    {
                        return Status.Fault;
                    }

                    try
                    {
                        Marshal.WriteIntPtr(pointer, BridgeLoadOffset, loadPointer);
                        Marshal.WriteIntPtr(pointer, BridgeAdvanceOffset, advancePointer);
                        Marshal.WriteIntPtr(pointer, BridgeUnloadOffset, unloadPointer);
                        Marshal.WriteIntPtr(pointer, BridgeInspectOffset, inspectPointer);

                        if (Marshal.ReadIntPtr(pointer, BridgeLoadOffset) != loadPointer ||
                            Marshal.ReadIntPtr(pointer, BridgeAdvanceOffset) != advancePointer ||
                            Marshal.ReadIntPtr(pointer, BridgeUnloadOffset) != unloadPointer ||
                            Marshal.ReadIntPtr(pointer, BridgeInspectOffset) != inspectPointer)
                        {
                            throw new InvalidOperationException("BridgeV1 published pointer verification failed.");
                        }
                    }
                    catch (Exception)
                    {
                        // Ordinary managed publication exceptions only:
                        // best effort zero all four published slots.
                        // This does not catch a bad-pointer AV/CSE.
                        TryZeroPublishedSlots(pointer);
                        return Status.Fault;
                    }

                    // Initialize the latch only after every check above
                    // has passed; on re-publication these keep the same
                    // resident address and delegate roots.
                    _bridgeAddress = address;
                    _initialized = 1;
                    return Status.Ok;
                }
            }
            catch (Exception)
            {
                return Status.Fault;
            }
        }

        private static void TryZeroPublishedSlots(IntPtr pointer)
        {
            // Each slot is attempted independently, best effort only.
            try { Marshal.WriteIntPtr(pointer, BridgeLoadOffset, IntPtr.Zero); }
            catch (Exception) { }
            try { Marshal.WriteIntPtr(pointer, BridgeAdvanceOffset, IntPtr.Zero); }
            catch (Exception) { }
            try { Marshal.WriteIntPtr(pointer, BridgeUnloadOffset, IntPtr.Zero); }
            catch (Exception) { }
            try { Marshal.WriteIntPtr(pointer, BridgeInspectOffset, IntPtr.Zero); }
            catch (Exception) { }
        }

        private static int OffsetOf(string fieldName)
        {
            return Marshal.OffsetOf(typeof(BridgeV1Native), fieldName).ToInt32();
        }

        internal static bool TryParseAddress(string hex, out ulong address)
        {
            address = 0;
            if (hex == null)
            {
                return false;
            }
            string digits = hex;
            if (digits.Length >= 2 && digits[0] == '0' && (digits[1] == 'x' || digits[1] == 'X'))
            {
                digits = digits.Substring(2);
            }
            // Strict: 1 to 16 ASCII hex digits and nothing else. This
            // rejects signs, whitespace, separators and non-ASCII
            // digits instead of relying on conversion leniency.
            if (digits.Length == 0 || digits.Length > 16)
            {
                return false;
            }
            ulong value = 0;
            for (int i = 0; i < digits.Length; i++)
            {
                char c = digits[i];
                uint digit;
                if (c >= '0' && c <= '9')
                {
                    digit = (uint)(c - '0');
                }
                else if (c >= 'a' && c <= 'f')
                {
                    digit = (uint)(c - 'a' + 10);
                }
                else if (c >= 'A' && c <= 'F')
                {
                    digit = (uint)(c - 'A' + 10);
                }
                else
                {
                    return false;
                }
                value = (value << 4) | digit;
            }
            // Windows x64 user space, 8-byte aligned, and the whole
            // 48-byte table fits below the user-space ceiling.
            if (value == 0 ||
                value < MinBridgeAddress ||
                value > MaxBridgeAddress ||
                (value & 7UL) != 0)
            {
                return false;
            }
            address = value;
            return true;
        }
    }
}
