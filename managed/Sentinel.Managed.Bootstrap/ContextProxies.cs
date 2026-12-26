using System;
using System.Runtime.InteropServices;
using System.Text;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    // Log sink handed to the plugin through PluginContextV1.
    //
    // Created by the child-domain loader from the HostApiV1 log pointer
    // and context captured at Init (offsets 8 and 16). The whole message
    // is first scanned as UTF-16 scalars: any unpaired surrogate
    // anywhere (including beyond the truncation point) makes the
    // message malformed, and it is dropped locally without ever reaching
    // native code. For a well-formed message, only the longest
    // scalar-aligned prefix whose UTF-8 length fits in 4096 bytes is
    // encoded, so the byte array handed to native code is at most 4096
    // bytes regardless of message length and no split surrogate pair or
    // multi-byte sequence is emitted. Null is treated as an empty write.
    //
    // Admission pairs around every write after a successful begin:
    // the loader records the bounded local log and increments its
    // active native-log count before any native call, and the
    // matching decrement runs in a finally. Cleanup can therefore
    // close regular admission and drain callbacks already admitted,
    // while a refused begin drops the write without touching native
    // code and without ending a log that was never begun. Every
    // exit after admission — malformed, empty, missing native sink,
    // allocation or callback failure — passes through that finally.
    //
    // Ordinary managed exceptions from encoding, unmanaged allocation,
    // copy, the (typed or DynamicInvoke) call, or the final free are
    // contained inside Write so they never escape into the plugin. That
    // containment does not extend to an invalid native function pointer
    // or an access violation in native code, which cannot be caught as
    // an ordinary managed exception; a valid host pointer remains a
    // precondition of the rooted delegate created in the constructor.
    //
    // The sink is MarshalByRefObject (infinite lease) and holds its
    // NativeLogDelegate in an instance field, rooting the delegate for
    // exactly the lifetime of the generation. The same function
    // pointer is additionally rooted in the default domain by
    // BootstrapHost.
    internal sealed class LogSinkProxy : MarshalByRefObject, ILogSinkV1
    {
        // Internal (not private) so HostConsoleCallbacks reuses the exact
        // same bounded-encoding contract for console output lines.
        internal const int MaxNativeLogBytes = 4096;

        internal static readonly Encoding StrictUtf8 = new UTF8Encoding(false, true);

        private readonly ChildLoader _owner;
        private readonly IntPtr _nativeContext;
        // Base Delegate type for the reason documented on
        // BootstrapHost.RootedNativeLog: a host thunk created from a
        // different delegate type with the same signature must still
        // be callable (via DynamicInvoke) rather than discarded.
        private readonly Delegate _nativeLog;

        internal LogSinkProxy(ChildLoader owner, IntPtr nativeLogFunction, IntPtr nativeLogContext)
        {
            _owner = owner;
            _nativeContext = nativeLogContext;
            if (nativeLogFunction != IntPtr.Zero)
            {
                try
                {
                    _nativeLog = Marshal.GetDelegateForFunctionPointer(
                        nativeLogFunction, typeof(NativeLogDelegate));
                }
                catch (Exception)
                {
                    _nativeLog = null;
                }
            }
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        public void Write(string message)
        {
            try
            {
                if (_owner == null || !_owner.TryBeginLog(message))
                {
                    return;
                }

                try
                {
                    if (_nativeLog == null)
                    {
                        return;
                    }

                    string text = message == null ? string.Empty : message;
                    int prefixCharCount;
                    if (!TryComputeBoundedUtf8Prefix(text, out prefixCharCount))
                    {
                        // Unpaired surrogate somewhere in the message:
                        // contained locally, nothing crosses to native code.
                        return;
                    }

                    // Encode only the bounded prefix, never the full
                    // message, so no message-size byte array is allocated.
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
                    if (bytes == null || bytes.Length > MaxNativeLogBytes)
                    {
                        return;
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
                        NativeLogDelegate typed = _nativeLog as NativeLogDelegate;
                        if (typed != null)
                        {
                            typed(_nativeContext, buffer, (ulong)bytes.Length);
                        }
                        else
                        {
                            _nativeLog.DynamicInvoke(_nativeContext, buffer, (ulong)bytes.Length);
                        }
                    }
                    catch (Exception)
                    {
                        // Ordinary managed exceptions (including wrapper
                        // exceptions from DynamicInvoke) are contained. An
                        // invalid native pointer/access violation is not
                        // claimed catchable here; see the class comment.
                    }
                    finally
                    {
                        if (buffer != IntPtr.Zero)
                        {
                            try
                            {
                                Marshal.FreeHGlobal(buffer);
                            }
                            catch (Exception)
                            {
                                // The final free is inside the same ordinary
                                // Exception containment as allocate/copy/call.
                            }
                        }
                    }
                }
                finally
                {
                    _owner.EndLog();
                }
            }
            catch (Exception)
            {
                // Nothing ordinary managed escapes Write into the plugin.
            }
        }

        // Validates every UTF-16 scalar in the message and finds the
        // longest prefix that fits MaxNativeLogBytes when encoded as
        // UTF-8. Returns false if any unpaired surrogate occurs anywhere
        // in the string, even beyond the fitting prefix. On success,
        // prefixCharCount counts whole scalars only: a surrogate pair
        // contributes 2 chars / 4 bytes and is never split.
        internal static bool TryComputeBoundedUtf8Prefix(string text, out int prefixCharCount)
        {
            prefixCharCount = 0;
            int prefixBytes = 0;
            bool prefixFull = false;
            int i = 0;
            while (i < text.Length)
            {
                char c = text[i];
                int scalarBytes;
                int scalarChars;
                if (char.IsHighSurrogate(c))
                {
                    if (i + 1 >= text.Length || !char.IsLowSurrogate(text[i + 1]))
                    {
                        return false;
                    }
                    scalarBytes = 4;
                    scalarChars = 2;
                }
                else if (char.IsLowSurrogate(c))
                {
                    return false;
                }
                else if (c < '\u0080')
                {
                    scalarBytes = 1;
                    scalarChars = 1;
                }
                else if (c < '\u0800')
                {
                    scalarBytes = 2;
                    scalarChars = 1;
                }
                else
                {
                    scalarBytes = 3;
                    scalarChars = 1;
                }

                if (!prefixFull)
                {
                    if (prefixBytes + scalarBytes <= MaxNativeLogBytes)
                    {
                        prefixBytes += scalarBytes;
                        prefixCharCount += scalarChars;
                    }
                    else
                    {
                        prefixFull = true;
                    }
                }
                i += scalarChars;
            }
            return true;
        }
    }

    // Synthetic read-only native values handed to the plugin through
    // PluginContextV1. In this synthetic generation the values are
    // derived deterministically from loader tick counters:
    //   Time       = tick attempts so far
    //   FrameCount = tick attempts so far
    //   FrameTime  = DeltaSeconds of the most recent tick
    // The production provider will be replaced behind the same
    // interface when D3 wires the real native getters (an eventual
    // HostApi-backed provider is compatible with this shape).
    internal sealed class NativeReadOnlyProxy : MarshalByRefObject, INativeReadOnlyV1
    {
        private readonly ChildLoader _owner;

        internal NativeReadOnlyProxy(ChildLoader owner)
        {
            _owner = owner;
        }

        public override object InitializeLifetimeService()
        {
            return null;
        }

        public ulong Time
        {
            get { return _owner == null ? 0 : _owner.GetTickAttempts(); }
        }

        public ulong FrameCount
        {
            get { return _owner == null ? 0 : _owner.GetTickAttempts(); }
        }

        public double FrameTime
        {
            get { return _owner == null ? 0.0 : _owner.GetLastDeltaSeconds(); }
        }
    }
}
