namespace Sentinel.Managed.Contract
{
    /// <summary>
    /// Optional generation-bound native service. Implementations derive from
    /// MarshalByRefObject; the complete request and response marshal by value.
    /// Each receipt revalidates the v1 header, scalar schema, exact signature,
    /// session/build, owner and execution phase before title access. No caller
    /// pointer, script context, native task object or address token is accepted.
    /// Call has a finite request deadline and never retries. Timeout/failure can
    /// leave admitted work active; the host retains storage and cleanup duties.
    /// Ordinary rejections return typed status records. The V1 interface and
    /// NativeCallV1.RecordVersion negotiate independently of ContractInfo.Version.
    /// </summary>
    public interface INativeCallServiceV1
    {
        NativeCallV1 Call(NativeCallV1 request);
    }
}
