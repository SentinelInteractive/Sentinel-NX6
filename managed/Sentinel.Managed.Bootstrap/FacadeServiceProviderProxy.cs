using System;
using System.Collections.Generic;
using Sentinel.Managed.Contract;

namespace Sentinel.Managed.Bootstrap
{
    /// <summary>
    /// Opt-in wrapper for a host frame source. Installing this wrapper as the
    /// context's read-only source exposes only the supplied service interfaces.
    /// The current loader does not install it automatically.
    /// </summary>
    public sealed class FacadeServiceProviderProxy : MarshalByRefObject,
        IFacadeServiceProviderV1, INativeReadOnlyV1
    {
        private readonly INativeReadOnlyV1 _frames;
        private readonly Dictionary<string, object> _services =
            new Dictionary<string, object>(StringComparer.Ordinal);

        public FacadeServiceProviderProxy(INativeReadOnlyV1 frames, params object[] services)
        {
            if (frames == null) throw new ArgumentNullException("frames");
            if (!(frames is MarshalByRefObject))
                throw new ArgumentException("The frame source must marshal by reference.", "frames");
            if (services == null) throw new ArgumentNullException("services");
            if (services.Length > 16) throw new ArgumentOutOfRangeException("services");
            _frames = frames;
            foreach (object service in services)
            {
                if (!(service is MarshalByRefObject))
                    throw new ArgumentException("Every service must marshal by reference.", "services");
                int registered = 0;
                foreach (Type contract in service.GetType().GetInterfaces())
                {
                    if (contract.Assembly != typeof(IFacadeServiceProviderV1).Assembly
                        || contract == typeof(IFacadeServiceProviderV1)) continue;
                    if (_services.ContainsKey(contract.FullName))
                        throw new ArgumentException("A service interface was registered twice.", "services");
                    _services.Add(contract.FullName, service);
                    registered++;
                }
                if (registered == 0)
                    throw new ArgumentException("Every service must implement a shared contract interface.", "services");
            }
        }

        public object GetService(string interfaceName)
        {
            object service;
            return interfaceName != null && _services.TryGetValue(interfaceName, out service)
                ? service : null;
        }

        public ulong Time { get { return _frames.Time; } }
        public ulong FrameCount { get { return _frames.FrameCount; } }
        public double FrameTime { get { return _frames.FrameTime; } }
        public override object InitializeLifetimeService() { return null; }
    }
}
