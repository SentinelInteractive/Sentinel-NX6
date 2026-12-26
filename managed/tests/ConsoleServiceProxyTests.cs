// Compilation: this file + Sentinel.Managed.Bootstrap\*.cs sources, Contract DLL (x64 exe, C#5).
// Focused regressions for the HostApiV3 console tail: prefix gating in
// HostConsoleCallbacks.TryCapture (old 128/168-byte hosts never have tail
// bytes read), the default-domain ConsoleServiceProxy status validation,
// and the child wrapper's stale/unload admission with a null inner
// service reporting Unsupported. Native callbacks are in-process C#
// thunks over a hand-built 208-byte table; only the capture/forwarding
// logic under test is real production code.
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    public static class ConsoleServiceProxyTests
    {
        private static int _assertions;

        // Rooted fake-callback delegates. They must outlive every table
        // built from their function pointers.
        private static ConsolePrintV1Delegate _printDelegate;
        private static ConsoleIsOpenV1Delegate _isOpenDelegate;
        private static ConsoleRequestOpenV1Delegate _requestOpenDelegate;

        private static int _printCalls;
        private static byte[] _lastPrintBytes;
        private static int _nextPrintStatus;
        private static bool _throwOnPrint;
        private static byte _isOpenByte;
        private static int _nextIsOpenStatus;
        private static int _nextRequestOpenStatus;
        private static byte _lastRequestOpenByte;
        private static bool _throwOnRequestOpen;

        public static int Main()
        {
            List<KeyValuePair<string, Action>> tests = new List<KeyValuePair<string, Action>>();
            tests.Add(T("PrefixGatingRejectsOldHosts", PrefixGatingRejectsOldHosts));
            tests.Add(T("CaptureForwardsBoundedPrintAndState", CaptureForwardsBoundedPrintAndState));
            tests.Add(T("ProxyValidatesStatusesAndFaults", ProxyValidatesStatusesAndFaults));
            tests.Add(T("ChildWrapperUnsupportedAndAdmission", ChildWrapperUnsupportedAndAdmission));

            int failures = 0;
            foreach (KeyValuePair<string, Action> test in tests)
            {
                try
                {
                    test.Value();
                    Console.WriteLine("PASS " + test.Key);
                }
                catch (Exception ex)
                {
                    failures++;
                    Console.WriteLine("FAIL " + test.Key + ": " + ex.GetType().FullName + ": " + ex.Message);
                    Console.Error.WriteLine(ex.ToString());
                }
            }
            Console.WriteLine("ConsoleServiceProxyTests tests=" + tests.Count
                + " passed=" + (tests.Count - failures) + " failed=" + failures
                + " assertions=" + _assertions);
            return failures == 0 ? 0 : 1;
        }

        private static KeyValuePair<string, Action> T(string name, Action test)
        {
            return new KeyValuePair<string, Action>(name, test);
        }

        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new InvalidOperationException(message);
        }

        // ----------------------------------------------------------------
        // Fake native console callbacks (stdcall thunks over statics)
        // ----------------------------------------------------------------

        private static int FakePrint(IntPtr context, IntPtr data, ulong length)
        {
            _printCalls++;
            byte[] bytes = new byte[(int)length];
            if (length > 0)
            {
                Marshal.Copy(data, bytes, 0, bytes.Length);
            }
            _lastPrintBytes = bytes;
            if (_throwOnPrint)
            {
                throw new InvalidOperationException("synthetic console callback fault");
            }
            return _nextPrintStatus;
        }

        private static int FakeIsOpen(IntPtr context, out byte isOpen)
        {
            isOpen = _isOpenByte;
            return _nextIsOpenStatus;
        }

        private static int FakeRequestOpen(IntPtr context, byte open)
        {
            _lastRequestOpenByte = open;
            if (_throwOnRequestOpen)
            {
                throw new InvalidOperationException("synthetic console callback fault");
            }
            return _nextRequestOpenStatus;
        }

        private static void EnsureDelegates()
        {
            if (_printDelegate == null) _printDelegate = FakePrint;
            if (_isOpenDelegate == null) _isOpenDelegate = FakeIsOpen;
            if (_requestOpenDelegate == null) _requestOpenDelegate = FakeRequestOpen;
        }

        // Builds a zeroed 208-byte HostApiV3-shaped table with a complete
        // console tail and a null console context (stateless host). The
        // native tail at 128..168 stays zeroed: console capture must not
        // depend on it.
        private static IntPtr BuildTable()
        {
            EnsureDelegates();
            IntPtr table = Marshal.AllocHGlobal(208);
            Marshal.Copy(new byte[208], 0, table, 208);
            Marshal.WriteInt32(table, 0, 1);      // v1 version
            Marshal.WriteInt32(table, 4, 208);    // v1 prefix_size
            Marshal.WriteInt32(table, 168, 1);    // console_version
            Marshal.WriteInt32(table, 172, 208);  // console_size
            Marshal.WriteIntPtr(table, 176, IntPtr.Zero);
            Marshal.WriteIntPtr(table, 184, Marshal.GetFunctionPointerForDelegate(_printDelegate));
            Marshal.WriteIntPtr(table, 192, Marshal.GetFunctionPointerForDelegate(_isOpenDelegate));
            Marshal.WriteIntPtr(table, 200, Marshal.GetFunctionPointerForDelegate(_requestOpenDelegate));
            return table;
        }

        private static void ResetFakes()
        {
            _printCalls = 0;
            _lastPrintBytes = null;
            _nextPrintStatus = (int)NativeCallStatus.Ok;
            _throwOnPrint = false;
            _isOpenByte = 0;
            _nextIsOpenStatus = (int)NativeCallStatus.Ok;
            _nextRequestOpenStatus = (int)NativeCallStatus.Ok;
            _lastRequestOpenByte = 0;
            _throwOnRequestOpen = false;
        }

        // ----------------------------------------------------------------
        // Tests
        // ----------------------------------------------------------------

        private static void PrefixGatingRejectsOldHosts()
        {
            ResetFakes();
            IntPtr table = BuildTable();
            try
            {
                HostConsoleCallbacks callbacks;
                Assert(!HostConsoleCallbacks.TryCapture(table, 128, out callbacks) && callbacks == null,
                    "128-byte V1 host must be rejected at the prefix gate");
                Assert(!HostConsoleCallbacks.TryCapture(table, 168, out callbacks) && callbacks == null,
                    "168-byte V2 host must be rejected at the prefix gate");
                Assert(!HostConsoleCallbacks.TryCapture(IntPtr.Zero, 208, out callbacks) && callbacks == null,
                    "null host must be rejected");

                Marshal.WriteInt32(table, 168, 2);
                Assert(!HostConsoleCallbacks.TryCapture(table, 208, out callbacks) && callbacks == null,
                    "console_version 2 must be rejected");
                Marshal.WriteInt32(table, 168, 1);

                Marshal.WriteInt32(table, 172, 168);
                Assert(!HostConsoleCallbacks.TryCapture(table, 208, out callbacks) && callbacks == null,
                    "console_size below 208 must be rejected");
                Marshal.WriteInt32(table, 172, 208);

                Marshal.WriteIntPtr(table, 192, IntPtr.Zero);
                Assert(!HostConsoleCallbacks.TryCapture(table, 208, out callbacks) && callbacks == null,
                    "a missing callback must be rejected");
            }
            finally
            {
                Marshal.FreeHGlobal(table);
            }
            Assert(_printCalls == 0, "rejected captures must not call any callback");
        }

        private static void CaptureForwardsBoundedPrintAndState()
        {
            ResetFakes();
            IntPtr table = BuildTable();
            try
            {
                HostConsoleCallbacks callbacks;
                Assert(HostConsoleCallbacks.TryCapture(table, 208, out callbacks) && callbacks != null,
                    "complete V3 console tail with null ctx must capture");

                Assert(callbacks.Print("héllo") == (int)NativeCallStatus.Ok, "print status");
                Assert(_printCalls == 1 && Encoding.UTF8.GetString(_lastPrintBytes) == "héllo",
                    "print did not forward exact UTF-8 bytes");

                // Null forwards as one empty line (the log sink's rule).
                Assert(callbacks.Print(null) == (int)NativeCallStatus.Ok && _lastPrintBytes.Length == 0,
                    "null print must forward zero bytes");

                // Unpaired surrogate anywhere: rejected locally, no call.
                int before = _printCalls;
                Assert(callbacks.Print("bad\uD800tail") == (int)NativeCallStatus.InvalidArgument
                    && _printCalls == before,
                    "malformed print must be InvalidArgument without a callback");

                // Oversized well-formed text forwards only its bounded prefix.
                Assert(callbacks.Print(new string('x', 5000)) == (int)NativeCallStatus.Ok
                    && _lastPrintBytes.Length == 4096,
                    "oversized print must truncate to the 4096-byte bound");

                _isOpenByte = 1;
                bool isOpen;
                Assert(callbacks.GetIsOpen(out isOpen) == (int)NativeCallStatus.Ok && isOpen,
                    "is-open byte 1 must read true");
                _isOpenByte = 0;
                Assert(callbacks.GetIsOpen(out isOpen) == (int)NativeCallStatus.Ok && !isOpen,
                    "is-open byte 0 must read false");

                Assert(callbacks.RequestOpen(true) == (int)NativeCallStatus.Ok && _lastRequestOpenByte == 1,
                    "request-open true must forward byte 1");
                Assert(callbacks.RequestOpen(false) == (int)NativeCallStatus.Ok && _lastRequestOpenByte == 0,
                    "request-open false must forward byte 0");
            }
            finally
            {
                Marshal.FreeHGlobal(table);
            }
        }

        private static void ProxyValidatesStatusesAndFaults()
        {
            ResetFakes();
            IntPtr table = BuildTable();
            try
            {
                HostConsoleCallbacks callbacks;
                Assert(HostConsoleCallbacks.TryCapture(table, 208, out callbacks),
                    "capture for proxy test");
                ConsoleServiceProxy proxy = new ConsoleServiceProxy(callbacks);

                _nextPrintStatus = 999;
                Assert(proxy.Print("x") == NativeCallStatus.BadState,
                    "unknown print status must become BadState");
                _nextPrintStatus = (int)NativeCallStatus.Ok;

                _throwOnPrint = true;
                Assert(proxy.Print("x") == NativeCallStatus.Fault,
                    "throwing print callback must become Fault");
                _throwOnPrint = false;

                _isOpenByte = 2;
                bool isOpen;
                Assert(proxy.GetIsOpen(out isOpen) == NativeCallStatus.BadState && !isOpen,
                    "is-open byte 2 must become BadState with no payload");
                _isOpenByte = 1;
                _nextIsOpenStatus = 999;
                Assert(proxy.GetIsOpen(out isOpen) == NativeCallStatus.BadState && !isOpen,
                    "unknown is-open status must become BadState");
                _nextIsOpenStatus = (int)NativeCallStatus.Ok;

                _nextRequestOpenStatus = 999;
                Assert(proxy.RequestOpen(true) == NativeCallStatus.BadState,
                    "unknown request-open status must become BadState");
                _nextRequestOpenStatus = (int)NativeCallStatus.Ok;
                _throwOnRequestOpen = true;
                Assert(proxy.RequestOpen(true) == NativeCallStatus.Fault,
                    "throwing request-open callback must become Fault");
                _throwOnRequestOpen = false;
            }
            finally
            {
                Marshal.FreeHGlobal(table);
            }
        }

        private static void ChildWrapperUnsupportedAndAdmission()
        {
            ResetFakes();
            // Null inner service (no host tail): every operation is
            // Unsupported, and GetIsOpen carries no payload.
            ChildLoader loader = new ChildLoader();
            ChildConsoleServiceProxy wrapper = new ChildConsoleServiceProxy(loader, null);
            bool isOpen;
            Assert(wrapper.Print("x") == NativeCallStatus.Unsupported, "null service print");
            Assert(wrapper.GetIsOpen(out isOpen) == NativeCallStatus.Unsupported && !isOpen,
                "null service is-open");
            Assert(wrapper.RequestOpen(true) == NativeCallStatus.Unsupported, "null service request-open");

            // Passthrough against a real proxy over captured callbacks.
            IntPtr table = BuildTable();
            try
            {
                HostConsoleCallbacks callbacks;
                Assert(HostConsoleCallbacks.TryCapture(table, 208, out callbacks), "capture for child test");
                ChildLoader loader2 = new ChildLoader();
                ChildConsoleServiceProxy live =
                    new ChildConsoleServiceProxy(loader2, new ConsoleServiceProxy(callbacks));
                Assert(live.Print("via child") == NativeCallStatus.Ok, "child print passthrough");
                _isOpenByte = 1;
                Assert(live.GetIsOpen(out isOpen) == NativeCallStatus.Ok && isOpen,
                    "child is-open passthrough");

                // Unload admission: after cleanup completes, the wrapper
                // refuses new calls as BadState without contacting the
                // inner service (stale generation).
                ulong attempts;
                string error;
                Assert(loader2.TryCleanup(1000, out attempts, out error) == Status.Ok,
                    "uninitialized loader cleanup: " + error);
                int printCallsBefore = _printCalls;
                Assert(live.Print("too late") == NativeCallStatus.BadState
                    && _printCalls == printCallsBefore,
                    "post-cleanup print must be BadState without a callback");
                Assert(live.RequestOpen(true) == NativeCallStatus.BadState,
                    "post-cleanup request-open must be BadState");
            }
            finally
            {
                Marshal.FreeHGlobal(table);
            }
        }
    }
}
