using System;

namespace Sentinel
{
    /// <summary>
    /// Assembly-level plugin identity, for example
    /// [assembly: SentinelPlugin("Example", Version = "0.1.0")].
    /// Entry resolution in the synthetic host uses the exact entry
    /// type from the load request, not this attribute.
    /// </summary>
    [AttributeUsage(AttributeTargets.Assembly, AllowMultiple = false, Inherited = false)]
    public sealed class SentinelPluginAttribute : Attribute
    {
        private readonly string _name;

        public SentinelPluginAttribute(string name)
        {
            if (string.IsNullOrEmpty(name))
            {
                throw new ArgumentException("Plugin name must not be null or empty.", "name");
            }
            _name = name;
        }

        public string Name
        {
            get { return _name; }
        }

        public string Version { get; set; }
    }
}
