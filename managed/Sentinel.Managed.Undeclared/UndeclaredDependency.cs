// Negative fixture, part 1 of 2: the deliberately undeclared dependency.
//
// Intended build (see README.md in this folder): compile this file on its
// own with csc (/langversion:5) into a separate assembly named
// UndeclaredDependency.dll, before compiling UndeclaredPlugin.cs against
// it. Do not add a .csproj for this folder and do not compile the two
// files in a single csc invocation: either would merge the marker into
// the plugin assembly and destroy the undeclared assembly reference
// this fixture exists to create.

namespace UndeclaredDependency
{
    /// <summary>
    /// Marker type carried by the undeclared dependency assembly.
    /// Value is backed by a non-constant field on purpose: a const would
    /// be inlined into referencing assemblies and could let the compiler
    /// drop the reference to this assembly, which is exactly the
    /// reference the negative fixture needs to preserve.
    /// </summary>
    public static class Marker
    {
        private static readonly string _value = "undeclared-dependency";

        public static string Value
        {
            get { return _value; }
        }
    }
}
