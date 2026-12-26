using System;

namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Serializable context passed to IManagedProgramV1.OnLoad. The log
    /// and native read-only services, plus optional world/native-call services,
    /// are host proxies; this record only carries their references across the
    /// AppDomain boundary.
    /// Host implementations of those services must derive from
    /// MarshalByRefObject so the references marshal by ref (a live
    /// proxy in the host AppDomain) instead of by value. A plain
    /// serializable implementation would be copied into the plugin
    /// AppDomain and would not reach the host services.
    /// Log/Game are aliases mirroring the PluginApi naming.
    /// </summary>
    [Serializable]
    public class PluginContextV1
    {
        private ILogSinkV1 _logSink;
        private INativeReadOnlyV1 _nativeReadOnly;
        private IWorldServiceV1 _worldService;
        private INativeCallServiceV1 _nativeCallService;
        private IConsoleServiceV1 _consoleService;

        public PluginContextV1()
        {
        }

        public PluginContextV1(ILogSinkV1 logSink, INativeReadOnlyV1 nativeReadOnly)
            : this(logSink, nativeReadOnly, null)
        {
        }

        public PluginContextV1(ILogSinkV1 logSink, INativeReadOnlyV1 nativeReadOnly,
            IWorldServiceV1 worldService)
            : this(logSink, nativeReadOnly, worldService, null)
        {
        }

        public PluginContextV1(ILogSinkV1 logSink, INativeReadOnlyV1 nativeReadOnly,
            IWorldServiceV1 worldService, INativeCallServiceV1 nativeCallService)
            : this(logSink, nativeReadOnly, worldService, nativeCallService, null)
        {
        }

        public PluginContextV1(ILogSinkV1 logSink, INativeReadOnlyV1 nativeReadOnly,
            IWorldServiceV1 worldService, INativeCallServiceV1 nativeCallService,
            IConsoleServiceV1 consoleService)
        {
            _logSink = logSink;
            _nativeReadOnly = nativeReadOnly;
            _worldService = worldService;
            _nativeCallService = nativeCallService;
            _consoleService = consoleService;
        }

        public ILogSinkV1 LogSink
        {
            get { return _logSink; }
            set { _logSink = value; }
        }

        public INativeReadOnlyV1 NativeReadOnly
        {
            get { return _nativeReadOnly; }
            set { _nativeReadOnly = value; }
        }

        /// <summary>Optional world extension; null means unsupported.</summary>
        public IWorldServiceV1 WorldService
        {
            get { return _worldService; }
            set { _worldService = value; }
        }

        /// <summary>Optional copied native-call extension; null means unsupported.</summary>
        public INativeCallServiceV1 NativeCallService
        {
            get { return _nativeCallService; }
            set { _nativeCallService = value; }
        }

        /// <summary>Optional console extension; null means unsupported.</summary>
        public IConsoleServiceV1 ConsoleService
        {
            get { return _consoleService; }
            set { _consoleService = value; }
        }

        /// <summary>Alias for LogSink, matching PluginApi.PluginContext.Log.</summary>
        public ILogSinkV1 Log
        {
            get { return _logSink; }
            set { _logSink = value; }
        }

        /// <summary>Alias for NativeReadOnly, matching PluginApi.PluginContext.Game.</summary>
        public INativeReadOnlyV1 Game
        {
            get { return _nativeReadOnly; }
            set { _nativeReadOnly = value; }
        }

        public int ContractVersion
        {
            get { return ContractInfo.Version; }
        }
    }
}
