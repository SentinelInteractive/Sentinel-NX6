namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Optional console host service supplied to a plugin through
    /// PluginContextV1.ConsoleService. Host implementations must derive
    /// from MarshalByRefObject so they cross the AppDomain boundary by
    /// reference, not by value.
    ///
    /// Print queues one bounded output line through the host console; it
    /// does not by itself open the console. GetIsOpen reads the host's real
    /// published open state; a queued RequestOpen does not change it until
    /// the host UI thread applies the request. RequestOpen queues an
    /// open/close request for that UI thread and returns Ok only when the
    /// request was accepted; acceptance is not proof that the console
    /// already opened or closed.
    ///
    /// Ordinary rejections return a NativeCallStatus instead of throwing.
    /// A null service reference (no host console tail) means Unsupported;
    /// implementations must never fabricate a state to fill that gap.
    /// </summary>
    public interface IConsoleServiceV1
    {
        NativeCallStatus Print(string message);

        NativeCallStatus GetIsOpen(out bool isOpen);

        NativeCallStatus RequestOpen(bool open);
    }
}
