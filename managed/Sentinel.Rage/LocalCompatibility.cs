using System;
using System.Collections.Generic;
using System.Threading;
using Rage.Native;
using Sentinel.Managed.Contract;

namespace Rage
{
    /// <summary>
    /// Binds static facade calls to a local Sentinel PluginContext for the
    /// duration of a synchronous callback. Ordinary bindings use the
    /// host-supplied native-call service on that context when one is
    /// present (no service means native calls report Unsupported).
    /// EnterFixture is additionally required for the isolated synthetic
    /// fixture names and their host-owned string table.
    /// </summary>
    public static class LocalCompatibility
    {
        [ThreadStatic]
        private static Stack<Binding> _bindings;

        public static IDisposable Enter(Sentinel.PluginContext context)
        {
            return Push(context, null, false, null);
        }

        public static IDisposable Enter(Sentinel.PluginContext context,
            IFacadeServiceProviderV1 services)
        {
            if (services == null) throw new ArgumentNullException("services");
            if (!(services is MarshalByRefObject))
                throw new ArgumentException("Facade services must be host-owned and marshal by reference.", "services");
            return Push(context, null, false, services);
        }

        public static IDisposable EnterFixture(Sentinel.PluginContext context,
            INativeStringTableV1 stringTable)
        {
            if (stringTable == null)
            {
                throw new ArgumentNullException("stringTable");
            }
            if (!(stringTable is MarshalByRefObject))
            {
                throw new ArgumentException(
                    "String storage must be host-owned and marshal by reference.",
                    "stringTable");
            }
            return Push(context, stringTable, true, null);
        }

        internal static Sentinel.PluginContext RequireContext()
        {
            Binding binding = Current();
            if (binding != null && binding.Context != null)
            {
                return binding.Context;
            }
            Sentinel.PluginContext managedContext = Sentinel.ManagedRuntimeContext.CurrentContext;
            if (managedContext == null)
            {
                throw Unsupported("LocalCompatibility.Context",
                    "No managed callback context is bound on the current thread.");
            }
            return managedContext;
        }

        internal static INativeStringTableV1 RequireFixtureStringTable(string operation)
        {
            Binding binding = Current();
            if (binding == null || !binding.FixtureNativeEnabled
                || binding.StringTable == null)
            {
                throw Unsupported(operation);
            }
            return binding.StringTable;
        }

        internal static bool FixtureNativeEnabled
        {
            get
            {
                Binding binding = Current();
                return binding != null && binding.FixtureNativeEnabled;
            }
        }

        internal static NativeCallException Unsupported(string operation)
        {
            return Failure(NativeCallStatus.Unsupported, operation,
                "No host service or proven local implementation is available for " + operation + ".");
        }

        internal static NativeCallException Unsupported(string operation, string reason)
        {
            return Failure(NativeCallStatus.Unsupported, operation, reason);
        }

        internal static NativeCallException Failure(NativeCallStatus status,
            string operation, string reason, bool mayHaveStarted = false)
        {
            NativeCallException error = new NativeCallException(status, operation, mayHaveStarted);
            error.Data["Reason"] = string.IsNullOrEmpty(reason)
                ? "The host refused the operation without supplying a reason." : reason;
            return error;
        }

        internal static void CheckStatus(NativeCallStatus status, string operation, string reason)
        {
            if (!NativeCallStatusInfo.IsKnown(status))
                throw Failure(NativeCallStatus.BadState, operation,
                    "The host returned an unknown NativeCallStatus.", true);
            if (status != NativeCallStatus.Ok) throw Failure(status, operation, reason);
        }

        internal static T RequireService<T>(string operation, string absentReason) where T : class
        {
            Binding binding = Current();
            IFacadeServiceProviderV1 provider = binding == null ? null : binding.Services;
            if (provider == null)
            {
                Sentinel.PluginContext context = binding == null
                    ? Sentinel.ManagedRuntimeContext.CurrentContext : binding.Context;
                provider = context == null ? null : context.Game as IFacadeServiceProviderV1;
            }
            if (provider == null) throw Unsupported(operation, absentReason);
            if (!(provider is MarshalByRefObject))
                throw Failure(NativeCallStatus.BadState, operation,
                    "The host service provider does not marshal by reference.");
            object service;
            try { service = provider.GetService(typeof(T).FullName); }
            catch (Exception)
            {
                throw Failure(NativeCallStatus.Fault, operation,
                    "The host service provider failed during service discovery.");
            }
            if (service == null) throw Unsupported(operation, absentReason);
            T typed = service as T;
            if (typed == null || !(service is MarshalByRefObject))
                throw Failure(NativeCallStatus.BadState, operation,
                    "The host supplied an incompatible service or a service that does not marshal by reference.");
            return typed;
        }

        private static IDisposable Push(Sentinel.PluginContext context,
            INativeStringTableV1 stringTable, bool fixtureNativeEnabled,
            IFacadeServiceProviderV1 services)
        {
            if (context == null)
            {
                throw new ArgumentNullException("context");
            }
            if (_bindings == null)
            {
                _bindings = new Stack<Binding>();
            }
            Binding binding = new Binding(Thread.CurrentThread.ManagedThreadId,
                context, stringTable, fixtureNativeEnabled, services);
            _bindings.Push(binding);
            return new Scope(binding);
        }

        private static Binding Current()
        {
            return _bindings == null || _bindings.Count == 0 ? null : _bindings.Peek();
        }

        private sealed class Binding
        {
            internal readonly int ThreadId;
            internal readonly Sentinel.PluginContext Context;
            internal readonly INativeStringTableV1 StringTable;
            internal readonly bool FixtureNativeEnabled;
            internal readonly IFacadeServiceProviderV1 Services;

            internal Binding(int threadId, Sentinel.PluginContext context,
                INativeStringTableV1 stringTable, bool fixtureNativeEnabled,
                IFacadeServiceProviderV1 services)
            {
                ThreadId = threadId;
                Context = context;
                StringTable = stringTable;
                FixtureNativeEnabled = fixtureNativeEnabled;
                Services = services;
            }
        }

        private sealed class Scope : IDisposable
        {
            private readonly Binding _binding;
            private bool _disposed;

            internal Scope(Binding binding)
            {
                _binding = binding;
            }

            public void Dispose()
            {
                if (_disposed)
                {
                    return;
                }
                if (Thread.CurrentThread.ManagedThreadId != _binding.ThreadId
                    || Current() != _binding)
                {
                    throw new InvalidOperationException(
                        "Facade scopes must be disposed on their creating thread in LIFO order.");
                }
                _bindings.Pop();
                _disposed = true;
            }
        }
    }
}
