namespace Sentinel
{
    /// <summary>Outcome kind carried by a StepResult.</summary>
    public enum StepResultKind
    {
        YieldNextTick = 0,
        Completed = 1,
        Fault = 2
    }
}
