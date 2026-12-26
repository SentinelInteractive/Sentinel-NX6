using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Security.Cryptography;
using System.Text;

namespace Sentinel.Managed.Bootstrap
{
    internal sealed class ParsedRequest
    {
        internal string PluginPath;
        internal string EntryType;
        internal string PluginSha256Hex;
        internal string ContractSha256Hex;
        internal string TitleIdentity;
        internal string Mode;
    }

    // Parses and validates the six-line UTF-8 Load request:
    //   1 absolute plugin path
    //   2 exact entry type full name
    //   3 SHA256 of plugin file, hex
    //   4 SHA256 of contract assembly file, hex
    //   5 synthetic title identity "sentinel-synthetic-v1"
    //   6 mode: happy | throw-tick | block-tick | cleanup-throw | malformed-log
    // Every check here runs in the default domain, before any plugin
    // code is loaded or executed.
    internal static class RequestParser
    {
        internal const string ExpectedTitleIdentity = "sentinel-synthetic-v1";

        private static readonly HashSet<string> KnownModes = new HashSet<string>(StringComparer.Ordinal)
        {
            "happy",
            "throw-tick",
            "block-tick",
            "cleanup-throw",
            "malformed-log"
        };

        internal static bool TryParse(string text, out ParsedRequest request, out string error)
        {
            request = null;
            error = null;
            if (text == null)
            {
                error = "request is null";
                return false;
            }
            // Drop a UTF-8 byte order mark if the decoder kept it.
            if (text.Length > 0 && text[0] == '﻿')
            {
                text = text.Substring(1);
            }
            string[] rawLines = text.Split('\n');
            List<string> lines = new List<string>();
            for (int i = 0; i < rawLines.Length; i++)
            {
                lines.Add(rawLines[i].TrimEnd('\r').Trim());
            }
            while (lines.Count > 0 && lines[lines.Count - 1].Length == 0)
            {
                lines.RemoveAt(lines.Count - 1);
            }
            if (lines.Count != 6)
            {
                error = "request must contain exactly 6 lines, found " + lines.Count;
                return false;
            }
            for (int i = 0; i < lines.Count; i++)
            {
                if (lines[i].Length == 0)
                {
                    error = "request line " + (i + 1) + " is empty";
                    return false;
                }
            }

            ParsedRequest parsed = new ParsedRequest();
            parsed.PluginPath = lines[0];
            parsed.EntryType = lines[1];
            parsed.PluginSha256Hex = lines[2];
            parsed.ContractSha256Hex = lines[3];
            parsed.TitleIdentity = lines[4];
            parsed.Mode = lines[5];

            if (parsed.PluginPath.Length > 4096)
            {
                error = "plugin path too long";
                return false;
            }
            if (!Path.IsPathRooted(parsed.PluginPath))
            {
                error = "plugin path is not absolute";
                return false;
            }
            if (parsed.EntryType.Length > 1024)
            {
                error = "entry type name too long";
                return false;
            }
            if (!IsHex64(parsed.PluginSha256Hex))
            {
                error = "plugin SHA256 is not 64 hex characters";
                return false;
            }
            if (!IsHex64(parsed.ContractSha256Hex))
            {
                error = "contract SHA256 is not 64 hex characters";
                return false;
            }
            parsed.PluginSha256Hex = parsed.PluginSha256Hex.ToLowerInvariant();
            parsed.ContractSha256Hex = parsed.ContractSha256Hex.ToLowerInvariant();

            if (!string.Equals(parsed.TitleIdentity, ExpectedTitleIdentity, StringComparison.Ordinal) &&
                !IsHex64(parsed.TitleIdentity))
            {
                error = "title identity must be the synthetic identity or a 64-character hash";
                return false;
            }
            if (!KnownModes.Contains(parsed.Mode))
            {
                error = "unknown mode: " + parsed.Mode;
                return false;
            }
            request = parsed;
            return true;
        }

        internal static bool MatchesTitleIdentity(ParsedRequest request, byte[] hostTitleHash)
        {
            if (request == null || hostTitleHash == null || hostTitleHash.Length != 32)
            {
                return false;
            }
            if (string.Equals(request.TitleIdentity, ExpectedTitleIdentity, StringComparison.Ordinal))
            {
                for (int i = 0; i < hostTitleHash.Length; i++)
                {
                    if (hostTitleHash[i] != 0x53)
                    {
                        return false;
                    }
                }
                return true;
            }

            StringBuilder hash = new StringBuilder(hostTitleHash.Length * 2);
            for (int i = 0; i < hostTitleHash.Length; i++)
            {
                hash.Append(hostTitleHash[i].ToString("x2", CultureInfo.InvariantCulture));
            }
            return string.Equals(request.TitleIdentity, hash.ToString(), StringComparison.OrdinalIgnoreCase);
        }

        private static bool IsHex64(string value)
        {
            if (value == null || value.Length != 64)
            {
                return false;
            }
            for (int i = 0; i < value.Length; i++)
            {
                char c = value[i];
                bool hex = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
                if (!hex)
                {
                    return false;
                }
            }
            return true;
        }
    }

    internal static class FileHash
    {
        internal static string Sha256Hex(string path)
        {
            using (SHA256 sha = SHA256.Create())
            {
                using (FileStream stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read))
                {
                    byte[] hash = sha.ComputeHash(stream);
                    StringBuilder builder = new StringBuilder(hash.Length * 2);
                    for (int i = 0; i < hash.Length; i++)
                    {
                        builder.Append(hash[i].ToString("x2", CultureInfo.InvariantCulture));
                    }
                    return builder.ToString();
                }
            }
        }

        internal static bool Matches(string path, string expectedLowerHex)
        {
            try
            {
                string actual = Sha256Hex(path);
                return string.Equals(actual, expectedLowerHex, StringComparison.Ordinal);
            }
            catch (Exception)
            {
                return false;
            }
        }
    }
}
