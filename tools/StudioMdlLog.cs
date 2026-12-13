// SPDX-License-Identifier: AGPL-3.0-or-later
using System;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Threading.Tasks;

namespace Garryscape
{
    public static class StudioMdlLog
    {
        public static int Run(string executable, string directory, string logPath, string[] args)
        {
            var start = new ProcessStartInfo(executable)
            {
                WorkingDirectory = directory,
                UseShellExecute = false,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                CreateNoWindow = true
            };
            foreach (var arg in args)
            {
                start.ArgumentList.Add(arg);
            }
            using var log = new StreamWriter(logPath);
            using var process = Process.Start(start)
                ?? throw new InvalidOperationException("Could not start StudioMDL.");
            var output = CopyOutput(process.StandardOutput, log);
            var errors = CopyOutput(process.StandardError, log);
            process.WaitForExit();
            Task.WhenAll(output, errors).GetAwaiter().GetResult();
            return process.ExitCode;
        }

        private static async Task CopyOutput(StreamReader stream, StreamWriter log)
        {
            var buffer = new char[4096];
            var unfinished = new StringBuilder();
            int count;
            while ((count = await stream.ReadAsync(buffer, 0, buffer.Length).ConfigureAwait(false)) != 0)
            {
                var newline = Array.LastIndexOf(buffer, '\n', count - 1);
                unfinished.Append(buffer, 0, newline + 1);
                if (newline >= 0)
                {
                    WriteChunk(log, unfinished.ToString());
                    unfinished.Clear();
                }
                unfinished.Append(buffer, newline + 1, count - newline - 1);
            }
            if (unfinished.Length != 0)
            {
                WriteChunk(log, unfinished.ToString());
            }
        }

        private static void WriteChunk(StreamWriter log, string chunk)
        {
            lock (log)
            {
                log.Write(chunk);
                log.Flush();
                Console.Out.Write(chunk);
            }
        }
    }
}
