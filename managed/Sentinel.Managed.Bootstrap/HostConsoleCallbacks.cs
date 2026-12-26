using System;
using System.Runtime.InteropServices;
using System.Text;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Exact HostApiV3 console-tail ABI (offsets 168..208):
    // extern "system" function pointers returning stable host status i32
    // values (numerically the NativeCallStatus values).
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    internal delegate int ConsolePrintV1Delegate(IntPtr context, IntPtr utf8Data, ulong length);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    internal delegate int ConsoleIsOpenV1Delegate(IntPtr context, out byte isOpen);

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    internal delegate int ConsoleRequestOpenV1Delegate(IntPtr context, byte open);

    // Prefix-gated capture of the HostApiV3 console tail (offsets
    // 168..208) and the bounded-UTF8/status forwarding adapter.
    //
    // This mirrors HostNativeCallbacks for the native tail: capture is
    // gated on the advertised prefix before any tail byte is read, the
    // three managed delegates are rooted for this instance's lifetime,
    // and a host thunk created from a different delegate type with the
    // same signature remains callable via DynamicInvoke. It differs in
    // one respect: the console context may be null, because the console
    // service is a process-global host queue rather than per-owner work.
    //
    // Print applies the same scalar-aligned 4096-byte UTF-8 bound as the
    // log sink (LogSinkProxy). Null is an empty line. Any unpaired
    // surrogate anywhere in the message is rejected locally with
    // InvalidArgument and never reaches native code; a longer
    // well-formed message forwards only its bounded prefix, exactly like
    // the log leg. Stable host status values are returned verbatim for
    // the caller (ConsoleServiceProxy) to validate; an Ok IsOpen byte
    // other than 0/1 is normalized here to BadState with isOpen=false.
    //
    // Exceptions from the three forwards are intentionally NOT caught
    // here. ConsoleServiceProxy contains them as Fault. TryCapture is
    // the exception: it contains every ordinary exception and returns
    // false instead.
    internal sealed class HostConsoleCallbacks
    {
        internal const uint RequiredPrefixSize = 208;
        private const uint ConsoleExtensionVersion = 1;
        private const int ConsoleVersionOffset = 168;
        private const int ConsoleSizeOffset = 172;
        private const int ConsoleContextOffset = 176;
        private const int ConsolePrintOffset = 184;
        private const int ConsoleIsOpenOffset = 192;
        private const int ConsoleRequestOpenOffset = 200;

        private static readonly Encoding StrictUtf8 = new UTF8Encoding(false, true);

        private readonly IntPtr _consoleContext;
        private readonly IntPtr _printFunctionPointer;
        private readonly IntPtr _isOpenFunctionPointer;
        private readonly IntPtr _requestOpenFunctionPointer;
        // Base Delegate roots for the HostNativeCallbacks reason: a host
        // thunk of another delegate type with the same signature must
        // still be rootable and callable via DynamicInvoke.
        private readonly Delegate _printRoot;
        private readonly Delegate _isOpenRoot;
        private readonly Delegate _requestOpenRoot;

        private HostConsoleCallbacks(IntPtr consoleContext, IntPtr printFunctionPointer,
            IntPtr isOpenFunctionPointer, IntPtr requestOpenFunctionPointer,
            Delegate printRoot, Delegate isOpenRoot, Delegate requestOpenRoot)
        {
            _consoleContext = consoleContext;
            _printFunctionPointer = printFunctionPointer;
            _isOpenFunctionPointer = isOpenFunctionPointer;
            _requestOpenFunctionPointer = requestOpenFunctionPointer;
            _printRoot = printRoot;
            _isOpenRoot = isOpenRoot;
            _requestOpenRoot = requestOpenRoot;
        }

        // Captures the console tail only when the advertised prefix
        // proves at least 208 readable bytes. The gate runs before any
        // read of console-tail bytes, so a 128-byte HostApiV1 or a
        // 168-byte HostApiV2 host is rejected without touching offsets
        // 168..208. The native tail is neither required nor read here:
        // the console service is independent of the native callbacks.
        // On any failure this returns false with callbacks null and no
        // exception escaping.
        internal static bool TryCapture(IntPtr hostApi, uint advertisedPrefix, out HostConsoleCallbacks callbacks)
        {
            callbacks = null;
            try
            {
                if (advertisedPrefix < RequiredPrefixSize)
                {
                    return false;
                }
                if (hostApi == IntPtr.Zero)
                {
                    return false;
                }
                uint consoleVersion = unchecked((uint)Marshal.ReadInt32(hostApi, ConsoleVersionOffset));
                if (consoleVersion != ConsoleExtensionVersion)
                {
                    return false;
                }
                uint consoleSize = unchecked((uint)Marshal.ReadInt32(hostApi, ConsoleSizeOffset));
                if (consoleSize < RequiredPrefixSize)
                {
                    return false;
                }
                // Null is permitted: stateless process-global hosts have
                // no context object to hand us.
                IntPtr consoleContext = Marshal.ReadIntPtr(hostApi, ConsoleContextOffset);
                IntPtr printFunctionPointer = Marshal.ReadIntPtr(hostApi, ConsolePrintOffset);
                if (printFunctionPointer == IntPtr.Zero)
                {
                    return false;
                }
                IntPtr isOpenFunctionPointer = Marshal.ReadIntPtr(hostApi, ConsoleIsOpenOffset);
                if (isOpenFunctionPointer == IntPtr.Zero)
                {
                    return false;
                }
                IntPtr requestOpenFunctionPointer = Marshal.ReadIntPtr(hostApi, ConsoleRequestOpenOffset);
                if (requestOpenFunctionPointer == IntPtr.Zero)
                {
                    return false;
                }
                Delegate printRoot = Marshal.GetDelegateForFunctionPointer(
                    printFunctionPointer, typeof(ConsolePrintV1Delegate));
                Delegate isOpenRoot = Marshal.GetDelegateForFunctionPointer(
                    isOpenFunctionPointer, typeof(ConsoleIsOpenV1Delegate));
                Delegate requestOpenRoot = Marshal.GetDelegateForFunctionPointer(
                    requestOpenFunctionPointer, typeof(ConsoleRequestOpenV1Delegate));
                if (printRoot == null || isOpenRoot == null || requestOpenRoot == null)
                {
                    return false;
                }
                callbacks = new HostConsoleCallbacks(consoleContext, printFunctionPointer,
                    isOpenFunctionPointer, requestOpenFunctionPointer,
                    printRoot, isOpenRoot, requestOpenRoot);
                return true;
            }
            catch (Exception)
            {
                callbacks = null;
                return false;
            }
        }

        // Forwards one bounded line. Returns the raw host status, or
        // InvalidArgument for a locally rejected malformed message.
        // Exceptions propagate to ConsoleServiceProxy.
        internal int Print(string message)
        {
            string text = message == null ? string.Empty : message;
            int prefixCharCount;
            if (!LogSinkProxy.TryComputeBoundedUtf8Prefix(text, out prefixCharCount))
            {
                return (int)NativeCallStatus.InvalidArgument;
            }
            byte[] bytes;
            if (prefixCharCount == 0)
            {
                bytes = StrictUtf8.GetBytes(string.Empty);
            }
            else
            {
                char[] prefix = new char[prefixCharCount];
                text.CopyTo(0, prefix, 0, prefixCharCount);
                bytes = StrictUtf8.GetBytes(prefix);
            }
            if (bytes == null || bytes.Length > LogSinkProxy.MaxNativeLogBytes)
            {
                return (int)NativeCallStatus.InvalidArgument;
            }
            IntPtr buffer = IntPtr.Zero;
            try
            {
                buffer = Marshal.AllocHGlobal(bytes.Length + 1);
                if (bytes.Length > 0)
                {
                    Marshal.Copy(bytes, 0, buffer, bytes.Length);
                }
                Marshal.WriteByte(buffer, bytes.Length, 0);
                ConsolePrintV1Delegate typed = _printRoot as ConsolePrintV1Delegate;
                if (typed != null)
                {
                    return typed(_consoleContext, buffer, (ulong)bytes.Length);
                }
                object result = _printRoot.DynamicInvoke(
                    _consoleContext, buffer, (ulong)bytes.Length);
                return (int)result;
            }
            finally
            {
                if (buffer != IntPtr.Zero)
                {
                    Marshal.FreeHGlobal(buffer);
                }
            }
        }

        // On a non-Ok status isOpen is false and carries no meaning. An
        // Ok status with a byte other than 0/1 is malformed host output
        // and is normalized to BadState. Exceptions propagate.
        internal int GetIsOpen(out bool isOpen)
        {
            isOpen = false;
            byte raw = 0;
            int status;
            ConsoleIsOpenV1Delegate typed = _isOpenRoot as ConsoleIsOpenV1Delegate;
            if (typed != null)
            {
                status = typed(_consoleContext, out raw);
            }
            else
            {
                object[] args = new object[] { _consoleContext, raw };
                object result = _isOpenRoot.DynamicInvoke(args);
                raw = (byte)args[1];
                status = (int)result;
            }
            if (status == (int)NativeCallStatus.Ok)
            {
                if (raw > 1)
                {
                    return (int)NativeCallStatus.BadState;
                }
                isOpen = raw == 1;
            }
            return status;
        }

        // Forwards the queued-request call. Exceptions propagate.
        internal int RequestOpen(bool open)
        {
            byte value = open ? (byte)1 : (byte)0;
            ConsoleRequestOpenV1Delegate typed = _requestOpenRoot as ConsoleRequestOpenV1Delegate;
            if (typed != null)
            {
                return typed(_consoleContext, value);
            }
            object result = _requestOpenRoot.DynamicInvoke(_consoleContext, value);
            return (int)result;
        }
    }
}
