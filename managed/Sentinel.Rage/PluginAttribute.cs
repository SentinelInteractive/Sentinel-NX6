using System;

namespace Rage.Attributes
{
    /// <summary>
    /// Assembly-level plugin metadata. This type carries data only: it
    /// performs no entry-point discovery and implies no runtime loading
    /// behavior. Setter validation is intentionally absent; omitted
    /// values and explicitly assigned values are left undistinguished.
    /// </summary>
    [AttributeUsage(AttributeTargets.Assembly, AllowMultiple = true, Inherited = false)]
    public sealed class PluginAttribute : Attribute
    {
        public PluginAttribute(string name)
        {
            Name = name;
        }

        public string Name { get; set; }

        public string Description { get; set; }

        public string Author { get; set; }

        public string EntryPoint { get; set; }

        public string ExitPoint { get; set; }

        public string DefaultPedType { get; set; }

        public string DefaultVehicleType { get; set; }

        public string DefaultObjectType { get; set; }

        public string SupportUrl { get; set; }

        public bool PrefersSingleInstance { get; set; }

        public bool ShouldTickInPauseMenu { get; set; }

        public string AssemblyProbingPaths { get; set; }
    }
}
