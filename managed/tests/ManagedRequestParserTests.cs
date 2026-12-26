// Compile with RequestParser.cs as a standalone net48 test executable.
using System;
using Sentinel.Managed.Bootstrap;

internal static class ManagedRequestParserTests
{
    private static int Main()
    {
        ParsedRequest request;
        string error;
        string pluginHash = new string('1', 64);
        string contractHash = new string('2', 64);
        byte[] hostHash = new byte[32];
        for (int i = 0; i < hostHash.Length; i++) hostHash[i] = 0x11;

        string requestText = String.Join("\n", new[] {
            @"C:\plugins\Example.dll",
            "Example.Plugin",
            pluginHash,
            contractHash,
            new string('1', 64),
            "happy"
        });
        if (!RequestParser.TryParse(requestText, out request, out error))
        {
            Console.Error.WriteLine("FAIL: hash-bound title identity was rejected: " + error);
            return 1;
        }
        if (!RequestParser.MatchesTitleIdentity(request, hostHash))
        {
            Console.Error.WriteLine("FAIL: request identity did not match HostApi title hash");
            return 1;
        }
        hostHash[0] = 0x12;
        if (RequestParser.MatchesTitleIdentity(request, hostHash))
        {
            Console.Error.WriteLine("FAIL: mismatched HostApi title hash was accepted");
            return 1;
        }

        string syntheticText = requestText.Replace(
            "\n" + new string('1', 64) + "\nhappy",
            "\nsentinel-synthetic-v1\nhappy");
        if (!RequestParser.TryParse(syntheticText, out request, out error) ||
            !RequestParser.MatchesTitleIdentity(request, SyntheticHash()))
        {
            Console.Error.WriteLine("FAIL: existing synthetic identity was not preserved");
            return 1;
        }

        Console.WriteLine("PASS: title identity is bound to HostApi hash");
        return 0;
    }

    private static byte[] SyntheticHash()
    {
        byte[] hash = new byte[32];
        for (int i = 0; i < hash.Length; i++) hash[i] = 0x53;
        return hash;
    }
}
