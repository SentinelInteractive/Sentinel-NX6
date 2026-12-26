using System;
using Sentinel.Managed.Bootstrap;
using Sentinel.Managed.Contract;
using Rage;
using Rage.Native;

namespace Sentinel.Tests
{
    public static class FacadeServiceBindingTests
    {
        private static int _assertions;
        private static void Assert(bool condition, string message)
        {
            _assertions++;
            if (!condition) throw new Exception(message);
        }

        private static void Refused(Action call, NativeCallStatus status, string reason)
        {
            try { call(); throw new Exception("Expected refusal"); }
            catch (NativeCallException error)
            {
                Assert(error.Status == status, "precise status");
                Assert(error.Operation == "probe", "operation preserved");
                Assert((string)error.Data["Reason"] == reason, "precise reason");
                Assert(!error.MayHaveStarted, "pre-service refusal");
            }
        }

        public static int Main()
        {
            try
            {
                FrameSource frames = new FrameSource();
                LogSource log = new LogSource();
                FacadeServiceProviderProxy provider = new FacadeServiceProviderProxy(frames, log);
                Sentinel.PluginContext context = new Sentinel.PluginContext(log, frames);
                Action require = delegate { LocalCompatibility.RequireService<ILogSinkV1>("probe", "absent"); };
                Refused(require, NativeCallStatus.Unsupported, "absent");
                using (LocalCompatibility.Enter(context, provider))
                {
                    Assert(object.ReferenceEquals(LocalCompatibility.RequireService<ILogSinkV1>("probe", "absent"), log), "explicit provider");
                    using (LocalCompatibility.Enter(context))
                        Refused(require, NativeCallStatus.Unsupported, "absent");
                    Assert(object.ReferenceEquals(LocalCompatibility.RequireService<ILogSinkV1>("probe", "absent"), log), "outer restored");
                }
                using (LocalCompatibility.Enter(new Sentinel.PluginContext(log, provider)))
                    Assert(object.ReferenceEquals(LocalCompatibility.RequireService<ILogSinkV1>("probe", "absent"), log), "context frame provider");
                Assert(provider.FrameCount == 7 && provider.Time == 8 && provider.FrameTime == 0.5, "frame forwarding");
                Assert(provider.GetService(null) == null && provider.GetService("unknown") == null, "unknown interface absent");
                using (LocalCompatibility.Enter(context, new BrokenProvider()))
                {
                    try { require(); throw new Exception("Expected incompatible refusal"); }
                    catch (NativeCallException error)
                    {
                        Assert(error.Status == NativeCallStatus.BadState, "incompatible provider status");
                        Assert(!string.IsNullOrEmpty(error.Data["Reason"] as string), "incompatible provider reason");
                    }
                }
                Refused(delegate { LocalCompatibility.CheckStatus(NativeCallStatus.NotReady, "probe", "host not ready"); }, NativeCallStatus.NotReady, "host not ready");
                try
                {
                    LocalCompatibility.CheckStatus((NativeCallStatus)999, "probe", null);
                    throw new Exception("Expected malformed status refusal");
                }
                catch (NativeCallException error)
                {
                    Assert(error.Status == NativeCallStatus.BadState, "unknown status rejected");
                    Assert(error.Operation == "probe", "unknown status operation");
                    Assert((string)error.Data["Reason"] == "The host returned an unknown NativeCallStatus.", "unknown status reason");
                    Assert(error.MayHaveStarted, "malformed response cannot prove no effect");
                }
                LocalCompatibility.CheckStatus(NativeCallStatus.Ok, "probe", null);
                Assert(true, "Ok accepted");
                bool duplicate = false;
                try { new FacadeServiceProviderProxy(frames, log, log); }
                catch (ArgumentException) { duplicate = true; }
                Assert(duplicate, "duplicate services rejected");
                bool copied = false;
                try { new FacadeServiceProviderProxy(frames, new object()); }
                catch (ArgumentException) { copied = true; }
                Assert(copied, "copied services rejected");
                bool unregistered = false;
                try { new FacadeServiceProviderProxy(frames, new EmptyService()); }
                catch (ArgumentException) { unregistered = true; }
                Assert(unregistered, "unregistered service rejected");
                using (LocalCompatibility.Enter(new Sentinel.PluginContext(log, new CopiedFrameProvider())))
                    Refused(require, NativeCallStatus.BadState, "The host service provider does not marshal by reference.");
                using (LocalCompatibility.Enter(context, new ThrowingProvider()))
                    Refused(require, NativeCallStatus.Fault, "The host service provider failed during service discovery.");
                AppDomain domain = AppDomain.CreateDomain("FacadeServiceBindingTests-child");
                try
                {
                    CrossDomainProbe probe = (CrossDomainProbe)domain.CreateInstanceFromAndUnwrap(
                        typeof(CrossDomainProbe).Assembly.Location, typeof(CrossDomainProbe).FullName);
                    Assert(probe.Observe(provider), "provider and discovered service cross an AppDomain by reference");
                    Assert(log.Writes == 1, "cross-domain call reached host service");
                }
                finally { AppDomain.Unload(domain); }
                System.Console.WriteLine("FacadeServiceBindingTests tests=1 passed=1 failed=0 assertions=" + _assertions);
                return 0;
            }
            catch (Exception error) { System.Console.Error.WriteLine(error); return 1; }
        }

        private sealed class FrameSource : MarshalByRefObject, INativeReadOnlyV1
        {
            public ulong FrameCount { get { return 7; } }
            public ulong Time { get { return 8; } }
            public double FrameTime { get { return 0.5; } }
        }
        private sealed class LogSource : MarshalByRefObject, ILogSinkV1
        {
            internal int Writes;
            public void Write(string message) { Writes++; }
            public override object InitializeLifetimeService() { return null; }
        }
        private sealed class BrokenProvider : MarshalByRefObject, IFacadeServiceProviderV1
        {
            public object GetService(string name) { return new object(); }
        }
        private sealed class EmptyService : MarshalByRefObject { }
        private sealed class ThrowingProvider : MarshalByRefObject, IFacadeServiceProviderV1
        {
            public object GetService(string name) { throw new InvalidOperationException("provider fault"); }
        }
        public sealed class CrossDomainProbe : MarshalByRefObject
        {
            public bool Observe(IFacadeServiceProviderV1 provider)
            {
                object raw = provider.GetService(typeof(ILogSinkV1).FullName);
                ILogSinkV1 log = raw as ILogSinkV1;
                if (!(provider is MarshalByRefObject) || !(raw is MarshalByRefObject) || log == null)
                    return false;
                log.Write("cross-domain");
                using (LocalCompatibility.Enter(new Sentinel.PluginContext(null, null), provider))
                    return LocalCompatibility.RequireService<ILogSinkV1>("probe", "absent") != null;
            }
            public override object InitializeLifetimeService() { return null; }
        }
        private sealed class CopiedFrameProvider : INativeReadOnlyV1, IFacadeServiceProviderV1
        {
            public ulong Time { get { return 0; } }
            public ulong FrameCount { get { return 0; } }
            public double FrameTime { get { return 0; } }
            public object GetService(string name) { return null; }
        }
    }
}
